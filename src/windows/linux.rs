//! Windows through X11 and the hints that window managers publish (EWMH), read directly
//! instead of through `xprop` and `xwininfo`. A Wayland session has its own ways.

use std::path::PathBuf;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, GetPropertyReply, Window as XWindow};
use x11rb::rust_connection::RustConnection;

use super::{Bounds, Window};
use crate::Result;
use crate::x11::{OrOther, connect, is_wayland};

#[cfg(feature = "wayland")]
pub(crate) use super::wayland;

/// What a session does without the `wayland` feature.
#[cfg(not(feature = "wayland"))]
pub(crate) mod wayland {
    use super::Window;
    use crate::{Error, Result};

    const ANSWER: Error = Error::Unsupported("deskwing was built without support for Wayland");

    pub fn active() -> Result<Option<Window>> {
        Err(ANSWER)
    }

    pub fn open() -> Result<Vec<Window>> {
        Err(ANSWER)
    }

    pub fn hidden_from_capture() -> Result<Vec<Window>> {
        Err(ANSWER)
    }

    pub fn has_permission() -> bool {
        false
    }

    pub fn request_permission() -> bool {
        false
    }
}

/// The name of the executable of a process, and its path.
pub(crate) fn process(pid: u32) -> (Option<String>, Option<PathBuf>) {
    if pid == 0 {
        return (None, None);
    }
    let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let name = path.as_deref().and_then(|path| path.file_name());
    (name.map(|name| name.to_string_lossy().into_owned()), path)
}

/// The properties and values that this module reads, by name.
const ATOM_NAMES: [&str; 11] = [
    "_NET_ACTIVE_WINDOW",
    "_NET_CLIENT_LIST_STACKING",
    "_NET_CLIENT_LIST",
    "_NET_WM_NAME",
    "UTF8_STRING",
    "_NET_WM_PID",
    "_NET_WM_WINDOW_TYPE",
    "_NET_WM_WINDOW_TYPE_DOCK",
    "_NET_WM_WINDOW_TYPE_DESKTOP",
    "_NET_WM_STATE",
    "_NET_WM_STATE_SKIP_TASKBAR",
];

struct Atoms {
    active_window: Atom,
    client_list_stacking: Atom,
    client_list: Atom,
    name: Atom,
    utf8_string: Atom,
    pid: Atom,
    window_type: Atom,
    type_dock: Atom,
    type_desktop: Atom,
    state: Atom,
    state_skip_taskbar: Atom,
}

/// A connection to the X server, with what is needed to ask it about windows.
pub(crate) struct Desktop {
    pub conn: RustConnection,
    pub root: XWindow,
    atoms: Atoms,
}

impl Desktop {
    pub fn connect() -> Result<Self> {
        Self::on(connect()?)
    }

    /// Asks an X server that is already connected.
    pub fn on((conn, screen): (RustConnection, usize)) -> Result<Self> {
        let root = conn.setup().roots[screen].root;

        // Send every request before reading any reply, to pay for one round trip, not eleven.
        let mut cookies = Vec::with_capacity(ATOM_NAMES.len());
        for name in ATOM_NAMES {
            cookies.push(conn.intern_atom(false, name.as_bytes()).or_other()?);
        }
        let mut atoms = Vec::with_capacity(ATOM_NAMES.len());
        for cookie in cookies {
            atoms.push(cookie.reply().or_other()?.atom);
        }
        let atoms = Atoms {
            active_window: atoms[0],
            client_list_stacking: atoms[1],
            client_list: atoms[2],
            name: atoms[3],
            utf8_string: atoms[4],
            pid: atoms[5],
            window_type: atoms[6],
            type_dock: atoms[7],
            type_desktop: atoms[8],
            state: atoms[9],
            state_skip_taskbar: atoms[10],
        };
        Ok(Self { conn, root, atoms })
    }

    /// Whether the X server still answers.
    #[cfg(all(feature = "events", feature = "wayland"))]
    pub fn is_alive(&self) -> bool {
        let answer = self.conn.get_input_focus();
        answer.is_ok_and(|cookie| cookie.reply().is_ok())
    }

    /// The atom of the root property that names the active window.
    #[cfg(feature = "events")]
    pub fn active_window_atom(&self) -> Atom {
        self.atoms.active_window
    }

    /// Whether `atom` is one of the properties that hold a window's title.
    #[cfg(feature = "events")]
    pub fn is_title_atom(&self, atom: Atom) -> bool {
        atom == self.atoms.name || atom == Atom::from(AtomEnum::WM_NAME)
    }

    fn property(&self, window: XWindow, property: Atom) -> Option<GetPropertyReply> {
        // The length is in units of four bytes. Titles and window lists fit comfortably.
        let cookie = self
            .conn
            .get_property(false, window, property, AtomEnum::ANY, 0, 64 * 1024)
            .ok()?;
        cookie.reply().ok().filter(|reply| reply.type_ != 0)
    }

    fn numbers(&self, window: XWindow, property: Atom) -> Vec<u32> {
        self.property(window, property)
            .and_then(|reply| reply.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    pub fn active_id(&self) -> Option<XWindow> {
        self.numbers(self.root, self.atoms.active_window)
            .first()
            .copied()
            .filter(|&id| id != 0)
    }

    /// The windows that the window manager manages, front to back.
    pub fn managed(&self) -> Vec<XWindow> {
        let mut ids = self.numbers(self.root, self.atoms.client_list_stacking);
        if ids.is_empty() {
            ids = self.numbers(self.root, self.atoms.client_list);
        }
        // The list goes from the bottom of the stack to the top.
        ids.reverse();
        ids
    }

    /// Whether the window is one the user switches to, not a panel or the desktop itself.
    pub fn is_open(&self, window: XWindow) -> bool {
        let types = self.numbers(window, self.atoms.window_type);
        let states = self.numbers(window, self.atoms.state);
        !types.contains(&self.atoms.type_dock)
            && !types.contains(&self.atoms.type_desktop)
            && !states.contains(&self.atoms.state_skip_taskbar)
    }

    fn title(&self, window: XWindow) -> String {
        if let Some(reply) = self.property(window, self.atoms.name) {
            return String::from_utf8_lossy(&reply.value).into_owned();
        }
        match self.property(window, AtomEnum::WM_NAME.into()) {
            Some(reply) if reply.type_ == self.atoms.utf8_string => {
                String::from_utf8_lossy(&reply.value).into_owned()
            }
            // The old property is Latin-1, whose bytes are the first 256 code points.
            Some(reply) => reply.value.iter().map(|&byte| byte as char).collect(),
            None => String::new(),
        }
    }

    /// The class of the window: the second of the two strings in `WM_CLASS`.
    fn class(&self, window: XWindow) -> Option<String> {
        let reply = self.property(window, AtomEnum::WM_CLASS.into())?;
        let class = reply
            .value
            .split(|&byte| byte == 0)
            .rfind(|part| !part.is_empty())?;
        Some(String::from_utf8_lossy(class).into_owned())
    }

    fn bounds(&self, window: XWindow) -> Bounds {
        let geometry = self
            .conn
            .get_geometry(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        let origin = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        match (geometry, origin) {
            (Some(geometry), Some(origin)) => Bounds {
                x: origin.dst_x.into(),
                y: origin.dst_y.into(),
                width: geometry.width.into(),
                height: geometry.height.into(),
            },
            _ => Bounds::default(),
        }
    }

    /// Reads everything deskwing reports about a window.
    pub fn describe(&self, window: XWindow) -> Window {
        let pid = self
            .numbers(window, self.atoms.pid)
            .first()
            .copied()
            .unwrap_or(0);
        let app_name = self.class(window);
        let (process_name, path) = process(pid);
        let process_name = process_name
            .or_else(|| app_name.clone())
            .unwrap_or_default();

        Window {
            id: window.into(),
            title: self.title(window),
            pid,
            process_name,
            app_name,
            path,
            bounds: self.bounds(window),
            hides_from_capture: false,
        }
    }
}

pub fn has_permission() -> bool {
    !is_wayland() || wayland::has_permission()
}

pub fn request_permission() -> bool {
    !is_wayland() || wayland::request_permission()
}

pub fn active() -> Result<Option<Window>> {
    if is_wayland() {
        return wayland::active();
    }
    let desktop = Desktop::connect()?;
    Ok(desktop.active_id().map(|id| desktop.describe(id)))
}

pub fn open() -> Result<Vec<Window>> {
    if is_wayland() {
        return wayland::open();
    }
    let desktop = Desktop::connect()?;
    Ok(desktop
        .managed()
        .into_iter()
        .filter(|&id| desktop.is_open(id))
        .map(|id| desktop.describe(id))
        .collect())
}

pub fn hidden_from_capture() -> Result<Vec<Window>> {
    if is_wayland() {
        return wayland::hidden_from_capture();
    }
    // X11 gives any program the pixels of every window. Fail as the others do without a server.
    connect()?;
    Ok(Vec::new())
}
