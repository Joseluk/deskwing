//! Clipboard changes through XFIXES and active-window changes through the properties that
//! the window manager publishes on the root window. A Wayland session has its own ways.

use std::io::Write;

use x11rb::connection::Connection;
use x11rb::protocol::Event as XEvent;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    Window as XWindow, WindowClass,
};

use super::{ClipboardContent, Event, Handler, Options};
use crate::listener::{Ready, Stop};
use crate::windows::platform::Desktop;
#[cfg(feature = "wayland")]
use crate::x11::is_wayland;
use crate::x11::{OrOther, pump};
use crate::{Error, Result};

/// Adds what the format called `name` means.
pub(super) fn add_format(content: &mut ClipboardContent, name: &str) {
    content.text |=
        matches!(name, "UTF8_STRING" | "STRING" | "TEXT") || name.starts_with("text/plain");
    content.image |= name.starts_with("image/");
    content.files |= matches!(name, "text/uri-list" | "x-special/gnome-copied-files");
}

/// What the clipboard part of the listener needs.
struct Clipboard {
    /// An invisible window that receives the answers about the clipboard.
    requestor: XWindow,
    selection: Atom,
    targets: Atom,
    /// The property of `requestor` where the owner of the clipboard writes its formats.
    property: Atom,
}

impl Clipboard {
    fn open(desktop: &Desktop) -> Result<Self> {
        let conn = &desktop.conn;
        conn.xfixes_query_version(5, 0)
            .or_other()?
            .reply()
            .map_err(|_| Error::Unsupported("the X server lacks the XFIXES extension"))?;

        let atom = |name: &str| -> Result<Atom> {
            Ok(conn
                .intern_atom(false, name.as_bytes())
                .or_other()?
                .reply()
                .or_other()?
                .atom)
        };
        let clipboard = Self {
            requestor: conn.generate_id().or_other()?,
            selection: atom("CLIPBOARD")?,
            targets: atom("TARGETS")?,
            property: atom("DESKWING_TARGETS")?,
        };

        // An input-only window has no depth or visual of its own, and is never shown.
        conn.create_window(
            0,
            clipboard.requestor,
            desktop.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )
        .or_other()?
        .check()
        .or_other()?;
        conn.xfixes_select_selection_input(
            clipboard.requestor,
            clipboard.selection,
            SelectionEventMask::SET_SELECTION_OWNER,
        )
        .or_other()?
        .check()
        .or_other()?;
        Ok(clipboard)
    }

    /// Reads the formats that the owner wrote, and tells what kinds of data they are.
    fn content(&self, desktop: &Desktop) -> ClipboardContent {
        let conn = &desktop.conn;
        let formats: Vec<Atom> = conn
            .get_property(true, self.requestor, self.property, AtomEnum::ATOM, 0, 1024)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().map(Iterator::collect))
            .unwrap_or_default();

        let cookies: Vec<_> = formats
            .iter()
            .filter_map(|&format| conn.get_atom_name(format).ok())
            .collect();
        let mut content = ClipboardContent::default();
        for cookie in cookies {
            let Ok(reply) = cookie.reply() else { continue };
            add_format(&mut content, &String::from_utf8_lossy(&reply.name));
        }
        content
    }
}

/// What the active-window part of the listener remembers.
#[derive(Default)]
struct Active {
    /// The window in front, whose title changes are being listened for.
    watched: Option<XWindow>,
    /// The identifier and title last reported, to report each change once.
    last: Option<(u64, String)>,
}

impl Active {
    fn listen_to(desktop: &Desktop, window: XWindow, mask: EventMask) {
        let aux = ChangeWindowAttributesAux::new().event_mask(mask);
        // The window may be gone already. The error would arrive as an event and is ignored.
        let _ = desktop.conn.change_window_attributes(window, &aux);
    }

    /// Looks at the window in front and returns it if it, or its title, is new.
    fn refresh(&mut self, desktop: &Desktop) -> Option<crate::windows::Window> {
        let front = desktop.active_id();
        if front != self.watched {
            if let Some(previous) = self.watched {
                Self::listen_to(desktop, previous, EventMask::NO_EVENT);
            }
            if let Some(front) = front {
                Self::listen_to(desktop, front, EventMask::PROPERTY_CHANGE);
            }
            self.watched = front;
        }

        let window = desktop.describe(front?);
        let current = (window.id, window.title.clone());
        if self.last.as_ref() == Some(&current) {
            return None;
        }
        self.last = Some(current);
        Some(window)
    }
}

pub fn run(options: Options, handler: Handler, ready: Ready) {
    #[cfg(feature = "wayland")]
    if is_wayland() {
        return super::wayland::run(options, handler, ready);
    }
    run_on(Desktop::connect(), options, handler, ready);
}

/// Listens to the X server that `desktop` is connected to.
pub(super) fn run_on(
    desktop: Result<Desktop>,
    options: Options,
    mut handler: Handler,
    ready: Ready,
) {
    let listening = (|| -> Result<_> {
        let desktop = desktop?;
        let clipboard = if options.clipboard {
            Some(Clipboard::open(&desktop)?)
        } else {
            None
        };

        let mut active = Active::default();
        if options.active_window {
            let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
            desktop
                .conn
                .change_window_attributes(desktop.root, &aux)
                .or_other()?
                .check()
                .or_other()?;
            // Start from the window that is in front now, so that only changes are reported.
            active.refresh(&desktop);
        }

        let (wake, waker) = std::io::pipe().map_err(|source| Error::Os {
            context: "create the pipe that stops the listener",
            source,
        })?;
        Ok((desktop, clipboard, active, wake, waker))
    })();

    let (desktop, clipboard, mut active, wake, mut waker) = match listening {
        Ok(parts) => parts,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };

    let stop: Stop = Box::new(move || {
        let _ = waker.write_all(&[1]);
    });
    if ready.send(Ok(stop)).is_err() {
        return;
    }

    let _ = pump(&desktop.conn, &wake, |event| {
        match (event, &clipboard) {
            (XEvent::XfixesSelectionNotify(event), Some(clipboard))
                if event.selection == clipboard.selection =>
            {
                if event.owner == 0 {
                    // Nobody owns the clipboard any more: it is empty.
                    handler(Event::Clipboard(ClipboardContent::default()));
                } else {
                    // Ask the new owner which formats it offers. It answers with an event.
                    desktop
                        .conn
                        .convert_selection(
                            clipboard.requestor,
                            clipboard.selection,
                            clipboard.targets,
                            clipboard.property,
                            event.timestamp,
                        )
                        .or_other()?;
                }
            }
            (XEvent::SelectionNotify(event), Some(clipboard))
                if event.requestor == clipboard.requestor =>
            {
                let content = if event.property == 0 {
                    ClipboardContent::default()
                } else {
                    clipboard.content(&desktop)
                };
                handler(Event::Clipboard(content));
            }
            (XEvent::PropertyNotify(event), _) if options.active_window => {
                let switched =
                    event.window == desktop.root && event.atom == desktop.active_window_atom();
                let renamed =
                    Some(event.window) == active.watched && desktop.is_title_atom(event.atom);
                if (switched || renamed)
                    && let Some(window) = active.refresh(&desktop)
                {
                    handler(Event::ActiveWindow(window));
                }
            }
            _ => {}
        }
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_what_the_formats_mean() {
        let content = |names: &[&str]| {
            let mut content = ClipboardContent::default();
            names.iter().for_each(|name| add_format(&mut content, name));
            (content.text, content.image, content.files)
        };
        assert_eq!(
            content(&["TARGETS", "text/plain;charset=utf-8"]),
            (true, false, false)
        );
        assert_eq!(
            content(&["image/png", "SAVE_TARGETS"]),
            (false, true, false)
        );
        assert_eq!(
            content(&["text/uri-list", "UTF8_STRING"]),
            (true, false, true)
        );
        assert_eq!(content(&["TARGETS"]), (false, false, false));
    }
}
