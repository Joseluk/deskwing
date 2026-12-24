//! Changes on the desktop, reported when they happen: the clipboard and the active window.
//!
//! The usual way to notice these is to ask again every so often. This module asks the system
//! to say when they change, so a program that listens does no work while nothing happens.
//!
//! ```no_run
//! use deskwing::events::{self, Event, Options};
//!
//! # fn main() -> deskwing::Result<()> {
//! let listener = events::listen(Options::default(), |event| match event {
//!     Event::Clipboard(content) if content.image => println!("an image was copied"),
//!     Event::Clipboard(_) => println!("something was copied"),
//!     Event::ActiveWindow(window) => println!("now in front: {}", window.title),
//!     _ => {}
//! })?;
//! std::thread::sleep(std::time::Duration::from_secs(30));
//! listener.stop();
//! # Ok(())
//! # }
//! ```
//!
//! # Platform notes
//!
//! - **Windows** delivers both kinds of event with no polling.
//! - **macOS** has no notification for the clipboard, so its change counter is read a few
//!   times per second, which is how every macOS application does it. The active window is
//!   checked at the same pace.
//! - **Linux**, in an X11 session, needs the XFIXES extension for the clipboard.
//! - **Linux**, in a Wayland session, needs a compositor with a protocol for clipboard managers,
//!   as Sway, KDE Plasma and others have, or XWayland, which GNOME has. For the active window, see
//!   [`crate::windows`]. On GNOME, its title is checked four times per second.

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::windows::Window;
use crate::{Listener, Result};

#[cfg(windows)]
#[path = "win.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(all(target_os = "linux", feature = "wayland"))]
mod wayland;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod platform {
    use super::{Handler, Options};
    use crate::Error;
    use crate::listener::Ready;

    pub fn run(_: Options, _: Handler, ready: Ready) {
        let _ = ready.send(Err(Error::Unsupported(
            "desktop events on this operating system",
        )));
    }
}

/// What a platform calls with each event. It stays on the listener thread.
pub(crate) type Handler = Box<dyn FnMut(Event)>;

/// Something that changed on the desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The content of the clipboard changed.
    Clipboard(ClipboardContent),
    /// Another window came to the front, or the window in front changed its title.
    ActiveWindow(Window),
}

/// What kinds of data the clipboard holds. It says nothing about the data itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClipboardContent {
    /// There is text.
    pub text: bool,
    /// There is an image, such as a screenshot.
    pub image: bool,
    /// There are files, copied in a file manager.
    pub files: bool,
}

/// Which events to listen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Report [`Event::Clipboard`].
    pub clipboard: bool,
    /// Report [`Event::ActiveWindow`].
    pub active_window: bool,
}

impl Default for Options {
    /// Listens for every kind of event.
    fn default() -> Self {
        Self {
            clipboard: true,
            active_window: true,
        }
    }
}

/// Calls `callback` for each event that `options` asks for.
///
/// The callback runs on the listener thread and should return quickly. Listening ends when
/// the returned [`Listener`] is stopped or dropped.
pub fn listen<F>(options: Options, mut callback: F) -> Result<Listener>
where
    F: FnMut(Event) + Send + 'static,
{
    Listener::spawn("deskwing-events", move |ready| {
        let handler = Box::new(move |event: Event| {
            // A panic must not cross the system's callback, which would abort the process.
            let _ = catch_unwind(AssertUnwindSafe(|| callback(event)));
        });
        platform::run(options, handler, ready);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_and_stops() {
        // Needs a desktop session. Only check that it neither hangs nor crashes.
        if let Ok(listener) = listen(Options::default(), |_| {}) {
            listener.stop();
        }
    }

    #[test]
    fn can_listen_for_nothing() {
        let nothing = Options {
            clipboard: false,
            active_window: false,
        };
        if let Ok(listener) = listen(nothing, |_| {}) {
            drop(listener);
        }
    }
}
