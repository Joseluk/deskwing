//! Windows in a Wayland session. Each desktop has its own way to tell which are open.

mod accessibility;
mod extension;
mod hyprland;
mod kwin;
mod sway;
mod toplevels;

use super::Window;
use super::platform::process;
use crate::wayland::bus;
use crate::{Error, Result};

/// What an application gets to know about windows, and from whom.
enum Desktop {
    /// Sway answers on a socket of its own.
    Sway,
    /// So does Hyprland.
    Hyprland,
    /// KDE Plasma runs a script that calls back.
    Kwin,
    /// Compositors with the protocol that task bars use. It does not tell the process.
    Toplevels,
    /// GNOME with the extension of deskwing.
    Extension,
    /// GNOME and the rest: XWayland for the applications that use X11, and the accessibility
    /// service for the others.
    Accessibility,
}

impl Desktop {
    fn of_session() -> Self {
        if sway::is_running() {
            return Self::Sway;
        }
        if hyprland::is_running() {
            return Self::Hyprland;
        }
        if toplevels::is_available() {
            return Self::Toplevels;
        }
        match bus::session() {
            Ok(session) if bus::has_owner(&session, "org.kde.KWin") => Self::Kwin,
            Ok(session) if extension::is_running(&session) => Self::Extension,
            _ => Self::Accessibility,
        }
    }
}

pub fn active() -> Result<Option<Window>> {
    match Desktop::of_session() {
        Desktop::Sway => sway::active(),
        Desktop::Hyprland => hyprland::active(),
        Desktop::Kwin => kwin::active(),
        Desktop::Toplevels => toplevels::active(),
        Desktop::Extension => extension::active(),
        Desktop::Accessibility => accessibility::active(),
    }
}

pub fn open() -> Result<Vec<Window>> {
    match Desktop::of_session() {
        Desktop::Sway => sway::open(),
        Desktop::Hyprland => hyprland::open(),
        Desktop::Kwin => kwin::open(),
        Desktop::Toplevels => toplevels::open(),
        Desktop::Extension => extension::open(),
        Desktop::Accessibility => accessibility::open(),
    }
}

pub fn hidden_from_capture() -> Result<Vec<Window>> {
    match Desktop::of_session() {
        Desktop::Kwin => kwin::hidden_from_capture(),
        // These have no windows like that.
        Desktop::Sway | Desktop::Extension | Desktop::Accessibility => Ok(Vec::new()),
        Desktop::Hyprland | Desktop::Toplevels => Err(Error::Unsupported(
            "this compositor does not tell which windows it leaves out of screenshots",
        )),
    }
}

pub fn has_permission() -> bool {
    match Desktop::of_session() {
        Desktop::Accessibility => accessibility::is_enabled(),
        _ => true,
    }
}

pub fn request_permission() -> bool {
    match Desktop::of_session() {
        Desktop::Accessibility => accessibility::enable(),
        _ => true,
    }
}

/// Calls `report` with the window in front, now and whenever it may have changed.
#[cfg(feature = "events")]
pub(crate) fn watch(
    report: impl FnMut(Option<Window>) + Send + 'static,
) -> Result<crate::Listener> {
    match Desktop::of_session() {
        Desktop::Sway => sway::watch(report),
        Desktop::Hyprland => hyprland::watch(report),
        Desktop::Kwin => kwin::watch(report),
        Desktop::Toplevels => toplevels::watch(report),
        Desktop::Extension => extension::watch(report),
        Desktop::Accessibility => accessibility::watch(report),
    }
}

/// Starts from what the desktop says about a window, and adds what the system knows about its
/// process.
fn window(id: u64, title: String, pid: u32, app_name: Option<String>) -> Window {
    let app_name = app_name.filter(|name| !name.is_empty());
    let (process_name, path) = process(pid);
    Window {
        id,
        title,
        pid,
        process_name: process_name
            .or_else(|| app_name.clone())
            .unwrap_or_default(),
        app_name,
        path,
        bounds: super::Bounds::default(),
        hides_from_capture: false,
    }
}

/// A number for a window whose desktop names it with a text. It has 53 bits, so that JavaScript
/// can hold it.
fn number_of(name: impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish() >> 11
}

/// Runs `wait` on a listener thread. It blocks reading `socket`, which closes to stop it.
#[cfg(feature = "events")]
fn listen_on(
    socket: std::os::unix::net::UnixStream,
    wait: impl FnOnce(std::os::unix::net::UnixStream) + Send + 'static,
) -> Result<crate::Listener> {
    let closer = socket.try_clone().map_err(|source| Error::Os {
        context: "listen to the compositor",
        source,
    })?;
    crate::Listener::spawn("deskwing-windows", move |ready| {
        let stop: crate::listener::Stop = Box::new(move || {
            let _ = closer.shutdown(std::net::Shutdown::Both);
        });
        if ready.send(Ok(stop)).is_ok() {
            wait(socket);
        }
    })
}

/// What went wrong when talking to a compositor through its socket.
fn broken(source: std::io::Error) -> Error {
    Error::Os {
        context: "ask the compositor about its windows",
        source,
    }
}
