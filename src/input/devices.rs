//! Keys read from the keyboards themselves, for Wayland sessions.
//!
//! Wayland gives a key to the application in front and to no other. The kernel gives it to
//! whoever may read the files of the keyboards, which are for the members of the group `input`
//! only. The administrator of the machine decides who is in it.

use std::fs::File;
use std::io::{self, ErrorKind, PipeReader, Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use super::platform::Keymap;
use super::{Handler, Raw};
use crate::listener::{Ready, Stop};
use crate::wait::BROKEN;
use crate::x11::connect_any;
use crate::{Error, Result};

const FOLDER: &str = "/dev/input";
/// Events of keys, as opposed to those of pointers, lights and so on.
const EV_KEY: u16 = 1;
/// The code of the letter A, which every keyboard has and no mouse or power button does.
const KEY_A: usize = 30;
/// How much X11 adds to the codes of the kernel.
const X11_OFFSET: u32 = 8;

/// Opens the keyboards that this program may read.
fn keyboards() -> Vec<(PathBuf, File)> {
    let Ok(files) = std::fs::read_dir(FOLDER) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter(|file| file.file_name().as_encoded_bytes().starts_with(b"event"))
        .filter_map(|file| {
            let path = file.path();
            open(&path).map(|keyboard| (path, keyboard))
        })
        .collect()
}

fn open(path: &PathBuf) -> Option<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    is_keyboard(&file).then_some(file)
}

fn is_keyboard(file: &File) -> bool {
    let mut keys = [0u8; 96];
    // EVIOCGBIT(EV_KEY, 96): which keys the device has, one bit for each.
    let request = 0x8000_4520u64 | ((keys.len() as u64) << 16) | u64::from(EV_KEY);
    // SAFETY: the kernel writes at most the 96 bytes that the request says.
    let written = unsafe { libc::ioctl(file.as_raw_fd(), request as _, keys.as_mut_ptr()) };
    written > 0 && keys[KEY_A / 8] & (1 << (KEY_A % 8)) != 0
}

pub fn has_permission() -> bool {
    !keyboards().is_empty()
}

/// Tells when a keyboard is plugged in, by watching the folder of the devices.
struct Plugged(File);

impl Plugged {
    fn watch() -> io::Result<Self> {
        // SAFETY: the name is a valid C string, and each result is checked.
        unsafe {
            let watcher = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            if watcher < 0 {
                return Err(io::Error::last_os_error());
            }
            let watcher = File::from_raw_fd(watcher);
            // The permissions of a new device change right after it appears.
            let mask = libc::IN_CREATE | libc::IN_ATTRIB;
            if libc::inotify_add_watch(watcher.as_raw_fd(), c"/dev/input".as_ptr(), mask) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(watcher))
        }
    }

    fn forget(&self) {
        let mut events = [0; 4096];
        while matches!((&self.0).read(&mut events), Ok(length) if length > 0) {}
    }
}

/// Whether the session of this program is the one on the screen. The keyboards are the same for
/// all of them, and what is typed in another one is not for this program.
fn is_on_screen(own: Option<&str>) -> bool {
    let Some(own) = own else { return true };
    std::fs::read_to_string("/sys/class/tty/tty0/active")
        .map_or(true, |active| active.trim() == format!("tty{own}"))
}

pub fn run(mut handler: Handler, ready: Ready) {
    let start = || -> Result<_> {
        let keyboards = keyboards();
        if keyboards.is_empty() {
            return Err(Error::PermissionDenied(
                "in a Wayland session, only members of the group `input` can listen to the keyboard",
            ));
        }
        let failed = |source| Error::Os {
            context: "listen to the keyboards",
            source,
        };
        let plugged = Plugged::watch().map_err(failed)?;
        let (wake, waker) = io::pipe().map_err(failed)?;
        Ok((keyboards, plugged, wake, waker))
    };
    let (mut keyboards, plugged, wake, mut waker) = match start() {
        Ok(parts) => parts,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let stop: Stop = Box::new(move || {
        let _ = waker.write_all(&[1]);
    });
    if ready.send(Ok(stop)).is_err() {
        return;
    }

    let terminal = std::env::var("XDG_VTNR").ok();
    let mut names = Names::load();
    while let Ok(readable) = wait(&keyboards, &plugged, &wake) {
        if readable.stop {
            return;
        }
        if readable.plugged {
            plugged.forget();
            for (path, keyboard) in self::keyboards() {
                if !keyboards.iter().any(|(known, _)| *known == path) {
                    keyboards.push((path, keyboard));
                }
            }
            // The numbers below are of the list before this.
            continue;
        }
        let mut unplugged = Vec::new();
        for index in readable.keyboards {
            let alive = read_keys(&mut keyboards[index].1, |code, pressed| {
                if is_on_screen(terminal.as_deref()) {
                    handler(Raw {
                        code: names.keysym(code),
                        pressed,
                        injected: false,
                        held: None,
                    });
                }
            });
            if !alive {
                unplugged.push(index);
            }
        }
        for index in unplugged.into_iter().rev() {
            keyboards.remove(index);
        }
        names.refresh();
    }
}

struct Readable {
    keyboards: Vec<usize>,
    plugged: bool,
    stop: bool,
}

/// Sleeps until there is something to read.
fn wait(
    keyboards: &[(PathBuf, File)],
    plugged: &Plugged,
    wake: &PipeReader,
) -> io::Result<Readable> {
    let mut files: Vec<libc::pollfd> = [wake.as_fd(), plugged.0.as_fd()]
        .into_iter()
        .chain(keyboards.iter().map(|(_, file)| file.as_fd()))
        .map(|file| libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // SAFETY: `files` is a valid array of the length given, and its files are borrowed.
    while unsafe { libc::poll(files.as_mut_ptr(), files.len() as _, -1) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(Readable {
        stop: files[0].revents != 0,
        plugged: files[1].revents != 0,
        keyboards: (0..keyboards.len())
            .filter(|index| files[index + 2].revents & (libc::POLLIN | BROKEN) != 0)
            .collect(),
    })
}

/// Reads the keys that wait in `keyboard`. Returns `false` when it was unplugged.
fn read_keys(keyboard: &mut File, mut on_key: impl FnMut(u32, bool)) -> bool {
    const SIZE: usize = size_of::<libc::input_event>();
    let mut events = [0u8; SIZE * 64];
    loop {
        match keyboard.read(&mut events) {
            Ok(0) => return false,
            Ok(length) => events[..length]
                .as_chunks::<SIZE>()
                .0
                .iter()
                .filter_map(|event| key_in(event))
                .for_each(|(code, pressed)| on_key(code, pressed)),
            Err(error) => return error.kind() == ErrorKind::WouldBlock,
        }
    }
}

/// Reads an event of the kernel, if it is of a key: its code, and whether it went down. A key
/// that repeats goes down again.
fn key_in(event: &[u8]) -> Option<(u32, bool)> {
    // The time comes first, and its size depends on the processor.
    let event = &event[size_of::<libc::timeval>()..];
    let (kind, code) = (
        u16::from_ne_bytes([event[0], event[1]]),
        u16::from_ne_bytes([event[2], event[3]]),
    );
    let value = i32::from_ne_bytes([event[4], event[5], event[6], event[7]]);
    (kind == EV_KEY).then_some((code.into(), value != 0))
}

/// What is printed on each key.
struct Names {
    /// XWayland knows the layout of the user.
    layout: Option<(x11rb::rust_connection::RustConnection, Keymap)>,
}

impl Names {
    fn load() -> Self {
        let layout = connect_any().ok().and_then(|(conn, _)| {
            let keymap = Keymap::load(&conn).ok()?;
            Some((conn, keymap))
        });
        Self { layout }
    }

    /// Reads the layout again if the user changed it.
    fn refresh(&mut self) {
        use x11rb::connection::Connection;
        use x11rb::protocol::Event;
        let Some((conn, keymap)) = &mut self.layout else {
            return;
        };
        let mut changed = false;
        loop {
            match conn.poll_for_event() {
                Ok(Some(event)) => changed |= matches!(event, Event::MappingNotify(_)),
                Ok(None) => break,
                Err(_) => {
                    self.layout = None;
                    return;
                }
            }
        }
        if changed && let Ok(reloaded) = Keymap::load(conn) {
            *keymap = reloaded;
        }
    }

    /// The symbol of a key, which is how the rest of the module knows it.
    fn keysym(&self, code: u32) -> u32 {
        let of_layout = self
            .layout
            .as_ref()
            .map_or(0, |(_, keymap)| keymap.keysym(code + X11_OFFSET));
        if of_layout != 0 {
            of_layout
        } else {
            usual(code)
        }
    }
}

/// The symbol that a key has on a US keyboard, or 0.
fn usual(code: u32) -> u32 {
    const ROWS: [(u32, &[u8]); 4] = [
        (2, b"1234567890-="),
        (16, b"qwertyuiop[]"),
        (30, b"asdfghjkl;'`"),
        (43, b"\\zxcvbnm,./"),
    ];
    for (first, row) in ROWS {
        if let Some(symbol) = code
            .checked_sub(first)
            .and_then(|index| row.get(index as usize))
        {
            return u32::from(*symbol);
        }
    }
    match code {
        1 => 0xFF1B,
        14 => 0xFF08,
        15 => 0xFF09,
        28 => 0xFF0D,
        29 => 0xFFE3,
        42 => 0xFFE1,
        54 => 0xFFE2,
        56 => 0xFFE9,
        57 => 0x20,
        58 => 0xFFE5,
        // F1 to F10, F11 and F12, and F13 to F24.
        59..=68 => 0xFFBE + code - 59,
        87..=88 => 0xFFC8 + code - 87,
        183..=194 => 0xFFCA + code - 183,
        97 => 0xFFE4,
        99 => 0xFF61,
        100 => 0xFFEA,
        102 => 0xFF50,
        103 => 0xFF52,
        104 => 0xFF55,
        105 => 0xFF51,
        106 => 0xFF53,
        107 => 0xFF57,
        108 => 0xFF54,
        109 => 0xFF56,
        110 => 0xFF63,
        111 => 0xFFFF,
        125 => 0xFFEB,
        126 => 0xFFEC,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::super::platform::classify;
    use super::super::{Key, side};
    use super::*;

    #[test]
    fn names_the_keys_of_a_us_keyboard() {
        let key = |code| classify(usual(code));
        assert_eq!(key(47), (Key::Char('V'), 0));
        assert_eq!(key(30), (Key::Char('A'), 0));
        assert_eq!(key(2), (Key::Char('1'), 0));
        assert_eq!(key(11), (Key::Char('0'), 0));
        assert_eq!(key(50), (Key::Char('M'), 0));
        assert_eq!(key(29), (Key::Control, side::CTRL_L));
        assert_eq!(key(126), (Key::Meta, side::META_R));
        assert_eq!(key(99), (Key::PrintScreen, 0));
        assert_eq!(key(68), (Key::F(10), 0));
        assert_eq!(key(88), (Key::F(12), 0));
        assert_eq!(key(194), (Key::F(24), 0));
        assert_eq!(key(500), (Key::Other(0), 0));
    }

    #[test]
    fn reads_the_events_of_the_kernel() {
        let event = |kind: u16, code: u16, value: i32| {
            let mut bytes = vec![7; size_of::<libc::timeval>()];
            bytes.extend(kind.to_ne_bytes());
            bytes.extend(code.to_ne_bytes());
            bytes.extend(value.to_ne_bytes());
            assert_eq!(bytes.len(), size_of::<libc::input_event>());
            key_in(&bytes)
        };
        assert_eq!(event(EV_KEY, 47, 1), Some((47, true)));
        assert_eq!(event(EV_KEY, 47, 2), Some((47, true)));
        assert_eq!(event(EV_KEY, 47, 0), Some((47, false)));
        assert_eq!(event(0, 0, 0), None);
    }

    #[test]
    fn listens_only_to_its_own_session() {
        assert!(is_on_screen(None));
        // No machine has this terminal.
        assert!(!is_on_screen(Some("999")) || !PathBuf::from("/sys/class/tty/tty0").exists());
    }
}
