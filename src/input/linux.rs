//! Raw key events from XInput 2, as in keyspy's X11KeyServer, but inside the calling process. In
//! a Wayland session they come from the keyboards.

use std::io::Write;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use super::{Handler, Key, Raw, side};
use crate::listener::{Ready, Stop};
use crate::x11::{OrOther, connect, is_wayland, pump};
use crate::{Error, Result};

/// Which symbol each key produces, to name keys by what is printed on them.
pub(super) struct Keymap {
    first_keycode: u32,
    per_keycode: usize,
    keysyms: Vec<u32>,
}

impl Keymap {
    pub fn load(conn: &RustConnection) -> Result<Self> {
        let setup = conn.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let reply = conn
            .get_keyboard_mapping(first, last - first + 1)
            .or_other()?
            .reply()
            .or_other()?;
        Ok(Self {
            first_keycode: first.into(),
            per_keycode: reply.keysyms_per_keycode.into(),
            keysyms: reply.keysyms,
        })
    }

    /// The symbol of a key with no modifier held, or 0 if the key has none.
    pub fn keysym(&self, keycode: u32) -> u32 {
        let index = keycode.wrapping_sub(self.first_keycode) as usize * self.per_keycode;
        self.keysyms.get(index).copied().unwrap_or(0)
    }
}

pub fn has_permission() -> bool {
    !is_wayland() || super::devices::has_permission()
}

pub fn run(mut handler: Handler, ready: Ready) {
    if is_wayland() {
        return super::devices::run(handler, ready);
    }
    let listening = (|| -> Result<_> {
        let (conn, screen) = connect()?;
        let root = conn.setup().roots[screen].root;

        // From version 2.1 on, raw events also arrive while another client grabs the keyboard.
        conn.xinput_xi_query_version(2, 2)
            .or_other()?
            .reply()
            .map_err(|_| Error::Unsupported("the X server lacks the XInput 2 extension"))?;
        let mask = xinput::EventMask {
            deviceid: xinput::Device::ALL_MASTER.into(),
            mask: vec![XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE],
        };
        conn.xinput_xi_select_events(root, &[mask])
            .or_other()?
            .check()
            .or_other()?;

        let keymap = Keymap::load(&conn)?;
        let (wake, waker) = std::io::pipe().map_err(|source| Error::Os {
            context: "create the pipe that stops the listener",
            source,
        })?;
        Ok((conn, keymap, wake, waker))
    })();

    let (conn, mut keymap, wake, mut waker) = match listening {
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

    let _ = pump(&conn, &wake, |event| {
        let (keycode, pressed) = match event {
            Event::XinputRawKeyPress(event) => (event.detail, true),
            Event::XinputRawKeyRelease(event) => (event.detail, false),
            Event::MappingNotify(_) => {
                // The user switched layouts; the symbols of the keys may have changed.
                if let Ok(reloaded) = Keymap::load(&conn) {
                    keymap = reloaded;
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        handler(Raw {
            code: keymap.keysym(keycode),
            pressed,
            injected: false,
            held: None,
        });
        Ok(())
    });
}

/// Names a key from its symbol (keysym).
pub fn classify(keysym: u32) -> (Key, u8) {
    let key = match keysym {
        0x30..=0x39 => Key::Char(keysym as u8 as char),
        0x41..=0x5A => Key::Char(keysym as u8 as char),
        0x61..=0x7A => Key::Char((keysym as u8).to_ascii_uppercase() as char),
        0xFFBE..=0xFFD5 => Key::F((keysym - 0xFFBE + 1) as u8),
        0xFFE3 => return (Key::Control, side::CTRL_L),
        0xFFE4 => return (Key::Control, side::CTRL_R),
        0xFFE1 => return (Key::Shift, side::SHIFT_L),
        0xFFE2 => return (Key::Shift, side::SHIFT_R),
        0xFFE9 => return (Key::Alt, side::ALT_L),
        0xFFEA => return (Key::Alt, side::ALT_R),
        // Super and the older Meta, left and right.
        0xFFEB | 0xFFE7 => return (Key::Meta, side::META_L),
        0xFFEC | 0xFFE8 => return (Key::Meta, side::META_R),
        0xFF0D => Key::Enter,
        0xFF1B => Key::Escape,
        0xFF09 => Key::Tab,
        0x20 => Key::Space,
        0xFF08 => Key::Backspace,
        0xFFFF => Key::Delete,
        0xFF63 => Key::Insert,
        0xFF50 => Key::Home,
        0xFF57 => Key::End,
        0xFF55 => Key::PageUp,
        0xFF56 => Key::PageDown,
        0xFF51 => Key::Left,
        0xFF53 => Key::Right,
        0xFF52 => Key::Up,
        0xFF54 => Key::Down,
        0xFFE5 => Key::CapsLock,
        0xFF61 => Key::PrintScreen,
        other => Key::Other(other),
    };
    (key, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keysyms() {
        assert_eq!(classify(0x76), (Key::Char('V'), 0));
        assert_eq!(classify(0x34), (Key::Char('4'), 0));
        assert_eq!(classify(0xFFC8), (Key::F(11), 0));
        assert_eq!(classify(0xFFE4), (Key::Control, side::CTRL_R));
        assert_eq!(classify(0xFFEB), (Key::Meta, side::META_L));
        assert_eq!(classify(0xFF61), (Key::PrintScreen, 0));
    }

    #[test]
    fn reads_the_symbol_of_a_key() {
        let keymap = Keymap {
            first_keycode: 8,
            per_keycode: 2,
            keysyms: vec![1, 2, 0x76, 0x56],
        };
        assert_eq!(keymap.keysym(9), 0x76);
        assert_eq!(keymap.keysym(200), 0);
        assert_eq!(keymap.keysym(1), 0);
    }
}
