//! What the back ends for Wayland sessions share.
//!
//! Wayland itself does not let an application observe the desktop. What there is instead
//! depends on the desktop: extra protocols, services on the session bus, or XWayland.

#[cfg(any(feature = "capture", feature = "windows"))]
pub(crate) mod bus;

use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use wayland_client::Connection;

use crate::x11::OrOther;
use crate::{Error, Result};

/// Connects to the compositor of the session.
pub(crate) fn connect() -> Result<Connection> {
    let name = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    // `join` keeps an absolute path as it is.
    let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(name);
    let stream = UnixStream::connect(path).map_err(|source| Error::Os {
        context: "connect to the Wayland compositor",
        source,
    })?;
    Connection::from_socket(stream).or_other()
}

/// Passes what the compositor says to `state`, and calls `after` whenever it has said
/// something, until a byte arrives on `wake`.
#[cfg(feature = "events")]
pub(crate) fn pump<S>(
    conn: &Connection,
    queue: &mut wayland_client::EventQueue<S>,
    state: &mut S,
    wake: &std::io::PipeReader,
    mut after: impl FnMut(&mut S),
) -> Result<()> {
    use std::os::fd::AsFd;

    use crate::wait::{BROKEN, until_readable};

    loop {
        queue.dispatch_pending(state).or_other()?;
        after(state);
        conn.flush().or_other()?;

        // There is no guard while events are still queued.
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let [compositor, stop] = until_readable([guard.connection_fd(), wake.as_fd()])?;
        if stop != 0 {
            return Ok(());
        }
        if compositor & BROKEN != 0 {
            return Err(Error::Other("the compositor closed the connection".into()));
        }
        guard.read().or_other()?;
    }
}
