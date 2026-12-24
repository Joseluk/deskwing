//! A cross-platform toolkit for native desktop events, screen capture, and system information.
//!
//! deskwing gives one small API over what an application usually needs from the desktop it
//! runs on, without starting helper processes or polling:
//!
//! - [`input`] listens for keys and shortcuts on the whole desktop.
//! - [`events`] reports when the clipboard or the active window changes.
//! - [`windows`] lists the open windows and the one in front.
//! - [`capture`] takes screenshots and resizes, joins and encodes them.
//! - [`system`] lists processes and describes the machine.
//!
//! Each module is behind a Cargo feature of the same name. All of them are on by default.
//!
//! ```no_run
//! use deskwing::{capture, events, input, system, windows};
//!
//! # fn main() -> deskwing::Result<()> {
//! // Which window is the user looking at?
//! if let Some(window) = windows::active()? {
//!     println!("{} ({})", window.title, window.process_name);
//! }
//!
//! // One JPEG of every screen, side by side.
//! let frames = capture::capture_all()?;
//! let jpeg = capture::stitch(&frames)?.fit_width(1280)?.encode_jpeg(85)?;
//!
//! // Hear about a paste shortcut and about clipboard changes, without polling.
//! let paste: input::Shortcut = "CmdOrCtrl+V".parse()?;
//! let _keys = input::on_shortcut([paste], |shortcut, _index| println!("{shortcut}"))?;
//! let _clipboard = events::listen(events::Options::default(), |event| println!("{event:?}"))?;
//!
//! println!("{} processes", system::processes()?.len());
//! # let _ = jpeg;
//! # Ok(())
//! # }
//! ```
//!
//! # Platform support
//!
//! Windows is the reference platform. macOS and Linux are implemented and built in CI, but have
//! had less testing.
//!
//! In a Wayland session on Linux, what an application can see depends on the desktop, and some of
//! it on a permission: each module says so, and has a `has_permission`. The support for Wayland is
//! behind the feature `wayland`, which is on by default. Without it, those calls return
//! [`Error::Unsupported`].

#![warn(missing_docs)]

#[cfg(all(
    target_os = "macos",
    any(feature = "capture", feature = "input", feature = "windows")
))]
mod access;
mod error;
#[cfg(any(feature = "events", feature = "input"))]
mod listener;
#[cfg(all(target_os = "linux", any(feature = "events", feature = "input")))]
mod wait;
#[cfg(all(
    target_os = "linux",
    feature = "wayland",
    any(feature = "capture", feature = "events", feature = "windows")
))]
mod wayland;
#[cfg(all(
    target_os = "linux",
    any(
        feature = "capture",
        feature = "events",
        feature = "input",
        feature = "windows"
    )
))]
mod x11;

#[cfg(feature = "capture")]
pub mod capture;
#[cfg(feature = "events")]
pub mod events;
#[cfg(feature = "input")]
pub mod input;
#[cfg(feature = "system")]
pub mod system;
#[cfg(feature = "windows")]
pub mod windows;

pub use error::{Error, Result};
#[cfg(any(feature = "events", feature = "input"))]
pub use listener::Listener;

#[cfg(all(test, any(feature = "capture", feature = "windows")))]
mod tests {
    use super::{Error, Result};

    /// Whether this is Linux without a desktop, or with one that deskwing was built without. If
    /// so, checks that `answer` says that it is not supported.
    pub fn expect_no_desktop<T: std::fmt::Debug>(answer: Result<T>) -> bool {
        let set = |name| std::env::var_os(name).is_some();
        let wayland = set("WAYLAND_DISPLAY")
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s == "wayland");
        let supported = if wayland {
            cfg!(feature = "wayland")
        } else {
            set("DISPLAY")
        };
        if !cfg!(target_os = "linux") || supported {
            return false;
        }
        assert!(matches!(answer, Err(Error::Unsupported(_))), "{answer:?}");
        true
    }
}
