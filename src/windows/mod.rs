//! The windows on the desktop: which are open and which is in front.
//!
//! ```no_run
//! # fn main() -> deskwing::Result<()> {
//! if let Some(window) = deskwing::windows::active()? {
//!     println!("{} is in front: {}", window.process_name, window.title);
//! }
//! for window in deskwing::windows::open()? {
//!     println!("{:>6} {}", window.pid, window.title);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Platform notes
//!
//! - **macOS** hides the titles of other applications' windows until the user grants the
//!   Screen Recording permission. Without it, `title` is empty.
//! - **Linux**, in an X11 session, needs a window manager that follows EWMH.
//! - **Linux**, in a Wayland session, depends on the desktop. Sway, Hyprland and KDE Plasma tell
//!   everything, and so does GNOME with the extension that comes with deskwing. Without it, the
//!   windows of GNOME come from XWayland and from the accessibility service: see
//!   [`has_permission`]. Those of the second kind have no `bounds`, and those of the calling
//!   program are missing, because an application cannot ask itself while it waits. Compositors
//!   that only have the protocol for task bars do not tell the process, so `pid` is 0 and
//!   `process_name` is what the application calls itself.

use std::path::PathBuf;

use crate::Result;

#[cfg(windows)]
#[path = "win.rs"]
pub(crate) mod platform;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
pub(crate) mod platform;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
pub(crate) mod platform;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub(crate) mod wayland;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) mod platform {
    use crate::{Error, Result};

    pub fn active() -> Result<Option<super::Window>> {
        Err(Error::Unsupported("windows on this operating system"))
    }

    pub fn open() -> Result<Vec<super::Window>> {
        Err(Error::Unsupported("windows on this operating system"))
    }

    pub fn hidden_from_capture() -> Result<Vec<super::Window>> {
        Err(Error::Unsupported("windows on this operating system"))
    }
}

/// Where a window is on the desktop, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bounds {
    /// Distance from the left edge of the desktop.
    pub x: i32,
    /// Distance from the top edge of the desktop.
    pub y: i32,
    /// Width of the window.
    pub width: u32,
    /// Height of the window.
    pub height: u32,
}

/// A window and the process that owns it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Window {
    /// A number that tells the window from the others. It is the identifier that the system gives
    /// it, where there is one, and it is only meaningful while the window exists.
    pub id: u64,
    /// The title of the window.
    pub title: String,
    /// The process that owns the window, or 0 when the desktop does not tell.
    pub pid: u32,
    /// The name of that process: the file name of its executable on Windows and Linux
    /// (`chrome.exe`, `firefox`), the name of the application on macOS (`Google Chrome`).
    pub process_name: String,
    /// The name of the application as the user knows it, such as `Google Chrome`. On Windows it
    /// is the description in the executable, and on Linux the class of the window. The program
    /// chooses it, so do not use it to tell programs apart.
    pub app_name: Option<String>,
    /// The full path of the executable, or of the application bundle on macOS.
    pub path: Option<PathBuf>,
    /// Where the window is.
    pub bounds: Bounds,
    /// Whether the window asks the system to leave it out of screenshots and recordings. See
    /// [`hidden_from_capture`].
    pub hides_from_capture: bool,
}

/// Whether the system tells this program about every window.
///
/// The answer is `false` in two cases. On macOS, while the user has not granted the Screen
/// Recording permission, titles are missing. On GNOME with Wayland, while the accessibility of the
/// desktop is off and the extension of deskwing is not there, only the windows of GTK applications
/// and of those that use X11 are: browsers, Electron and Qt applications are missing.
pub fn has_permission() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return platform::has_permission();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    true
}

/// Gets this program to see every window, and returns whether it does now.
///
/// macOS asks the user. GNOME does not ask: this switches on the accessibility of the desktop, a
/// setting of the user that stays on and that lets every program of the session read what the
/// others show. Tell the user before you call it. Browsers based on Chromium notice when they
/// start again.
pub fn request_permission() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return platform::request_permission();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    true
}

/// Returns the window that has the keyboard focus, or `None` when no window has it.
pub fn active() -> Result<Option<Window>> {
    platform::active()
}

/// Returns the windows that the user can see and switch to, front to back.
///
/// Tool windows, tooltips and other windows that do not appear in the task switcher are
/// left out.
pub fn open() -> Result<Vec<Window>> {
    platform::open()
}

/// Returns the windows on the screen that a screenshot does not show, because they ask the system
/// to leave them out. The user sees them, and a screenshot has a black area in their place, or
/// what is behind them.
///
/// Password managers and private messengers do it for good reasons, and so do programs that do
/// not want to be noticed. Unlike [`open`], this also returns windows that are not in the task
/// switcher, because the second kind often is not there.
///
/// On Linux only KDE Plasma has such windows, from version 6.6 on. It is the user who hides them
/// there. The answer is empty on X11, Sway and GNOME, and
/// [`Error::Unsupported`](crate::Error::Unsupported) on compositors that do not tell.
pub fn hidden_from_capture() -> Result<Vec<Window>> {
    platform::hidden_from_capture()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some Wayland desktops do not tell the process, but then they tell the application.
    fn knows_the_process(window: &Window) -> bool {
        window.pid != 0 || (cfg!(target_os = "linux") && !window.process_name.is_empty())
    }

    #[test]
    fn lists_windows_that_belong_to_processes() {
        if crate::tests::expect_no_desktop(open()) {
            return;
        }
        for window in open().unwrap() {
            assert!(knows_the_process(&window), "{window:?}");
        }
    }

    #[test]
    fn hidden_windows_say_that_they_are() {
        if let Ok(windows) = hidden_from_capture() {
            assert!(windows.iter().all(|window| window.hides_from_capture));
        }
    }

    #[test]
    fn asking_about_the_permission_changes_nothing() {
        assert_eq!(has_permission(), has_permission());
    }

    #[test]
    fn the_active_window_can_be_asked_for() {
        if crate::tests::expect_no_desktop(active()) {
            return;
        }
        if let Some(window) = active().unwrap() {
            assert!(knows_the_process(&window), "{window:?}");
        }
    }
}
