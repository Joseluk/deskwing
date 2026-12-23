//! A listen-only event tap, as in keyspy's MacKeyServer, but inside the calling process and
//! unable to block or change a key.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};

use super::{Handler, Key, Raw, side};
use crate::Error;
use crate::listener::{Ready, Stop};

/// The modifier keys: key code, the bit of the event flags that says that this very key is
/// held, the bit that says that the left or the right one is, and deskwing's own bit.
const MODIFIERS: [(u32, u64, u64, u8); 8] = [
    (59, 0x0001, 0x0004_0000, side::CTRL_L),
    (62, 0x2000, 0x0004_0000, side::CTRL_R),
    (56, 0x0002, 0x0002_0000, side::SHIFT_L),
    (60, 0x0004, 0x0002_0000, side::SHIFT_R),
    (58, 0x0020, 0x0008_0000, side::ALT_L),
    (61, 0x0040, 0x0008_0000, side::ALT_R),
    (55, 0x0008, 0x0010_0000, side::META_L),
    (54, 0x0010, 0x0010_0000, side::META_R),
];

/// The bits that tell left from right. Events made by programs often lack them.
const SIDED_BITS: u64 = 0x207F;
const CAPS_LOCK: (u32, u64) = (57, 0x0001_0000);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

pub fn has_permission() -> bool {
    // SAFETY: the call takes no arguments and only looks.
    unsafe { CGPreflightListenEventAccess() }
}

pub fn request_permission() -> bool {
    // SAFETY: the call takes no arguments.
    unsafe { CGRequestListenEventAccess() }
}

pub fn run(handler: Handler, ready: Ready) {
    let handler = RefCell::new(handler);
    let run_loop = CFRunLoop::get_current();
    let stopped = Arc::new(AtomicBool::new(false));
    let ready_on_failure = ready.clone();

    let tap = CGEventTap::with_enabled(
        CGEventTapLocation::Session,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::ListenOnly,
        vec![
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::FlagsChanged,
        ],
        |_proxy, kind, event| {
            let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u32;
            let flags = event.get_flags().bits();
            let pressed = match kind {
                CGEventType::KeyDown => Some(true),
                CGEventType::KeyUp => Some(false),
                CGEventType::FlagsChanged => modifier_is_down(code, flags),
                _ => None,
            };
            if let Some(pressed) = pressed
                && let Ok(mut handler) = handler.try_borrow_mut()
            {
                handler(Raw {
                    code,
                    pressed,
                    injected: false,
                    held: Some(held_modifiers(flags)),
                });
            }
            CallbackResult::Keep
        },
        || {
            let stop: Stop = {
                let stopped = Arc::clone(&stopped);
                Box::new(move || {
                    stopped.store(true, Ordering::SeqCst);
                    run_loop.stop();
                })
            };
            if ready.send(Ok(stop)).is_err() {
                return;
            }
            // A stop that arrives before the loop runs would be lost, so the loop comes
            // back once a second to look at the flag.
            while !stopped.load(Ordering::SeqCst) {
                // SAFETY: the mode is a constant of Core Foundation.
                let mode = unsafe { kCFRunLoopDefaultMode };
                CFRunLoop::run_in_mode(mode, Duration::from_secs(1), false);
            }
        },
    );

    if tap.is_err() {
        let _ = ready_on_failure.send(Err(Error::PermissionDenied(
            "macOS did not allow listening to the keyboard; grant Input Monitoring",
        )));
    }
}

/// Whether the modifier key `code` is down after a change of flags.
fn modifier_is_down(code: u32, flags: u64) -> Option<bool> {
    if code == CAPS_LOCK.0 {
        return Some(flags & CAPS_LOCK.1 != 0);
    }
    let &(_, sided, either, _) = MODIFIERS.iter().find(|&&(key, ..)| key == code)?;
    let bit = if flags & SIDED_BITS != 0 {
        sided
    } else {
        either
    };
    Some(flags & bit != 0)
}

fn held_modifiers(flags: u64) -> u8 {
    let sided = flags & SIDED_BITS != 0;
    MODIFIERS
        .iter()
        .filter(|&&(key, sided_bit, either_bit, _)| {
            if sided {
                flags & sided_bit != 0
            } else {
                // Without sides, count each held modifier once, as its left key.
                flags & either_bit != 0 && matches!(key, 59 | 56 | 58 | 55)
            }
        })
        .fold(0, |held, &(.., bit)| held | bit)
}

/// Names a key from its key code, which is the position of the key on a US keyboard.
pub fn classify(code: u32) -> (Key, u8) {
    if let Some(&(.., bit)) = MODIFIERS.iter().find(|&&(key, ..)| key == code) {
        let key = match bit {
            side::CTRL_L | side::CTRL_R => Key::Control,
            side::SHIFT_L | side::SHIFT_R => Key::Shift,
            side::ALT_L | side::ALT_R => Key::Alt,
            _ => Key::Meta,
        };
        return (key, bit);
    }
    const LETTERS: [(u32, char); 36] = [
        (0, 'A'),
        (11, 'B'),
        (8, 'C'),
        (2, 'D'),
        (14, 'E'),
        (3, 'F'),
        (5, 'G'),
        (4, 'H'),
        (34, 'I'),
        (38, 'J'),
        (40, 'K'),
        (37, 'L'),
        (46, 'M'),
        (45, 'N'),
        (31, 'O'),
        (35, 'P'),
        (12, 'Q'),
        (15, 'R'),
        (1, 'S'),
        (17, 'T'),
        (32, 'U'),
        (9, 'V'),
        (13, 'W'),
        (7, 'X'),
        (16, 'Y'),
        (6, 'Z'),
        (29, '0'),
        (18, '1'),
        (19, '2'),
        (20, '3'),
        (21, '4'),
        (23, '5'),
        (22, '6'),
        (26, '7'),
        (28, '8'),
        (25, '9'),
    ];
    const FUNCTION_KEYS: [u32; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];

    if let Some(&(_, c)) = LETTERS.iter().find(|&&(key, _)| key == code) {
        return (Key::Char(c), 0);
    }
    if let Some(index) = FUNCTION_KEYS.iter().position(|&key| key == code) {
        return (Key::F(index as u8 + 1), 0);
    }
    let key = match code {
        36 | 76 => Key::Enter,
        53 => Key::Escape,
        48 => Key::Tab,
        49 => Key::Space,
        51 => Key::Backspace,
        117 => Key::Delete,
        114 => Key::Insert,
        115 => Key::Home,
        119 => Key::End,
        116 => Key::PageUp,
        121 => Key::PageDown,
        123 => Key::Left,
        124 => Key::Right,
        126 => Key::Up,
        125 => Key::Down,
        57 => Key::CapsLock,
        other => Key::Other(other),
    };
    (key, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_key_codes() {
        assert_eq!(classify(9), (Key::Char('V'), 0));
        assert_eq!(classify(21), (Key::Char('4'), 0));
        assert_eq!(classify(103), (Key::F(11), 0));
        assert_eq!(classify(54), (Key::Meta, side::META_R));
        assert_eq!(classify(59), (Key::Control, side::CTRL_L));
        assert_eq!(classify(200), (Key::Other(200), 0));
    }

    #[test]
    fn reads_modifiers_from_the_flags() {
        // Left Command and right Shift, with the bits that tell the sides.
        let flags = 0x0010_0000 | 0x0008 | 0x0002_0000 | 0x0004;
        assert_eq!(held_modifiers(flags), side::META_L | side::SHIFT_R);
        assert_eq!(modifier_is_down(55, flags), Some(true));
        assert_eq!(modifier_is_down(54, flags), Some(false));

        // Command from a program, with no side.
        assert_eq!(held_modifiers(0x0010_0000), side::META_L);
        assert_eq!(modifier_is_down(54, 0x0010_0000), Some(true));
        assert_eq!(modifier_is_down(9, 0), None);
    }
}
