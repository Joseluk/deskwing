//! Sleeping until a file has something to say, for the back ends of Linux.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

use crate::{Error, Result};

/// The other end hung up, or the file is not usable.
pub(crate) const BROKEN: i16 = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;

/// Sleeps in the kernel until one of `files` can be read, and returns what happened to each.
pub(crate) fn until_readable<const N: usize>(files: [BorrowedFd<'_>; N]) -> Result<[i16; N]> {
    let mut polled = files.map(|file| libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    loop {
        // SAFETY: `polled` is a valid array of the length given, and its files are borrowed.
        let ready = unsafe { libc::poll(polled.as_mut_ptr(), N as _, -1) };
        if ready >= 0 {
            return Ok(polled.map(|file| file.revents));
        }
        let source = io::Error::last_os_error();
        if source.kind() != io::ErrorKind::Interrupted {
            return Err(Error::Os {
                context: "wait for events of the desktop",
                source,
            });
        }
    }
}
