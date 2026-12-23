//! What the X11 back ends share: connecting, and waiting for events until told to stop.

use std::io::{self, PipeReader};
use std::os::fd::AsRawFd;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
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

/// Connects to the X server of the session, and returns the connection with its screen number.
pub(crate) fn connect() -> Result<(RustConnection, usize)> {
    let wayland = std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
        || std::env::var_os("WAYLAND_DISPLAY").is_some();
    if wayland {
        // XWayland would answer, but only about the few applications that still use X11.
        return Err(Error::Unsupported(
            "a Wayland session does not let an application observe the desktop",
        ));
    }
    if std::env::var_os("DISPLAY").is_none() {
        return Err(Error::Unsupported("there is no X11 display"));
    }
    x11rb::connect(None).or_other()
}

/// Passes each event of `conn` to `on_event` until a byte arrives on `wake`.
///
/// It sleeps in the kernel between events, so it uses no processor time while nothing happens.
pub(crate) fn pump(
    conn: &RustConnection,
    wake: &PipeReader,
    mut on_event: impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    loop {
        // Reading drains the socket into x11rb's queue, so once this returns `None` there is
        // nothing left to miss while waiting below.
        while let Some(event) = conn.poll_for_event().or_other()? {
            on_event(event)?;
        }
        conn.flush().or_other()?;

        let mut descriptors = [
            libc::pollfd {
                fd: conn.stream().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `descriptors` is a valid array of the length given.
        let ready = unsafe { libc::poll(descriptors.as_mut_ptr(), descriptors.len() as _, -1) };
        if ready < 0 {
            let source = io::Error::last_os_error();
            if source.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(Error::Os {
                context: "wait for X11 events",
                source,
            });
        }
        if descriptors[1].revents != 0 {
            return Ok(());
        }
        if descriptors[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(Error::Other("the X server closed the connection".into()));
        }
    }
}
