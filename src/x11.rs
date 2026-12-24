//! What the X11 back ends share: connecting, and waiting for events until told to stop.

use x11rb::rust_connection::RustConnection;

use crate::{Error, Result};

/// Turns the many error types of x11rb into [`Error::Other`].
pub(crate) trait OrOther<T> {
    fn or_other(self) -> Result<T>;
}

impl<T, E: std::fmt::Display> OrOther<T> for std::result::Result<T, E> {
    fn or_other(self) -> Result<T> {
        self.map_err(Error::other)
    }
}

/// Whether this is a Wayland session.
pub(crate) fn is_wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Connects to the X server of the session, and returns the connection with its screen number.
pub(crate) fn connect() -> Result<(RustConnection, usize)> {
    if is_wayland() {
        // XWayland would answer, but only about the applications that still use X11.
        return Err(Error::Unsupported("this needs an X11 session"));
    }
    connect_any()
}

/// Connects to the X server, also when it is the XWayland of a Wayland session.
pub(crate) fn connect_any() -> Result<(RustConnection, usize)> {
    if std::env::var_os("DISPLAY").is_none_or(|name| name.is_empty()) {
        return Err(Error::Unsupported("there is no X11 display"));
    }
    x11rb::connect(None).or_other()
}

/// Passes each event of `conn` to `on_event` until a byte arrives on `wake`.
///
/// It sleeps in the kernel between events, so it uses no processor time while nothing happens.
#[cfg(any(feature = "events", feature = "input"))]
pub(crate) fn pump(
    conn: &RustConnection,
    wake: &std::io::PipeReader,
    mut on_event: impl FnMut(x11rb::protocol::Event) -> Result<()>,
) -> Result<()> {
    use std::os::fd::AsFd;

    use x11rb::connection::Connection;

    use crate::wait::{BROKEN, until_readable};

    loop {
        // Reading drains the socket into x11rb's queue, so once this returns `None` there is
        // nothing left to miss while waiting below.
        while let Some(event) = conn.poll_for_event().or_other()? {
            on_event(event)?;
        }
        conn.flush().or_other()?;

        let [server, stop] = until_readable([conn.stream().as_fd(), wake.as_fd()])?;
        if stop != 0 {
            return Ok(());
        }
        if server & BROKEN != 0 {
            return Err(Error::Other("the X server closed the connection".into()));
        }
    }
}
