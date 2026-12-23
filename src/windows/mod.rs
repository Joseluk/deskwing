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
//! - **Linux** needs an X11 session and a window manager that follows EWMH. On Wayland these
//!   calls return [`Error::Unsupported`](crate::Error::Unsupported).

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

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) mod platform {
    use crate::{Error, Result};

    pub fn active() -> Result<Option<super::Window>> {
        Err(Error::Unsupported("windows on this operating system"))
    }

    pub fn open() -> Result<Vec<super::Window>> {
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
    /// The identifier the system gives the window. It is only meaningful while the window exists.
    pub id: u64,
    /// The title of the window.
    pub title: String,
    /// The process that owns the window.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_windows_that_belong_to_processes() {
        if crate::tests::expect_no_desktop(open()) {
            return;
        }
        for window in open().unwrap() {
            assert_ne!(window.pid, 0, "{window:?}");
        }
    }

    #[test]
    fn the_active_window_can_be_asked_for() {
        if crate::tests::expect_no_desktop(active()) {
            return;
        }
        if let Some(window) = active().unwrap() {
            assert_ne!(window.pid, 0, "{window:?}");
        }
    }
}
