//! A low-level keyboard hook, as in keyspy's WinKeyServer, but inside the calling process and
//! without the mouse hook or the wait for an answer on every key.

use std::cell::RefCell;

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN, WM_USER,
};

use super::{Handler, Key, Raw, side};
use crate::Error;
use crate::listener::Ready;

thread_local! {
    /// The handler of the hook installed by this thread. Windows calls the hook procedure on
    /// the thread that installed it, so a thread-local reaches it without a global lock.
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// Virtual-key codes of the modifier keys and the bit of each.
const MODIFIERS: [(u32, u8); 8] = [
    (0xA2, side::CTRL_L),
    (0xA3, side::CTRL_R),
    (0xA0, side::SHIFT_L),
    (0xA1, side::SHIFT_R),
    (0xA4, side::ALT_L),
    (0xA5, side::ALT_R),
    (0x5B, side::META_L),
    (0x5C, side::META_R),
];

pub fn run(handler: Handler, ready: Ready) {
    HANDLER.set(Some(handler));

    // SAFETY: the hook procedure is a plain function, and this thread pumps messages below
    // for as long as the hook is installed, as low-level hooks require.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        // Asking for a message creates the queue that `stop` posts to.
        PeekMessageW(
            &mut message,
            std::ptr::null_mut(),
            WM_USER,
            WM_USER,
            PM_NOREMOVE,
        );

        let hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(hook_procedure),
            GetModuleHandleW(std::ptr::null()),
            0,
        );
        if hook.is_null() {
            let _ = ready.send(Err(Error::last_os("install the keyboard hook")));
            HANDLER.set(None);
            return;
        }

        let thread = GetCurrentThreadId();
        let stop = Box::new(move || {
            PostThreadMessageW(thread, WM_QUIT, 0, 0);
        });
        if ready.send(Ok(stop)).is_ok() {
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }

        UnhookWindowsHookEx(hook);
    }
    HANDLER.set(None);
}

unsafe extern "system" fn hook_procedure(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, `lparam` points to a KBDLLHOOKSTRUCT that outlives this call.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let pressed = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let is_modifier = MODIFIERS.iter().any(|&(vk, _)| vk == info.vkCode);
        let raw = Raw {
            code: info.vkCode,
            pressed,
            injected: info.flags & LLKHF_INJECTED != 0,
            // The key state does not include the key of this event yet, so it is only asked
            // for when that key is not a modifier itself.
            held: (!is_modifier).then(held_modifiers),
        };
        HANDLER.with(|handler| {
            // A handler that pumps messages could re-enter here; skip rather than panic.
            if let Ok(mut handler) = handler.try_borrow_mut()
                && let Some(handler) = handler.as_mut()
            {
                handler(raw);
            }
        });
    }
    // SAFETY: passing the event on unchanged is what the system expects from a hook.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

fn held_modifiers() -> u8 {
    MODIFIERS
        .iter()
        // SAFETY: the call accepts any virtual-key code.
        .filter(|&&(vk, _)| unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0)
        .fold(0, |held, &(_, bit)| held | bit)
}

pub fn classify(code: u32) -> (Key, u8) {
    if let Some(&(_, bit)) = MODIFIERS.iter().find(|&&(vk, _)| vk == code) {
        let key = match bit {
            side::CTRL_L | side::CTRL_R => Key::Control,
            side::SHIFT_L | side::SHIFT_R => Key::Shift,
            side::ALT_L | side::ALT_R => Key::Alt,
            _ => Key::Meta,
        };
        return (key, bit);
    }
    let key = match code {
        0x30..=0x39 | 0x41..=0x5A => Key::Char(code as u8 as char),
        0x70..=0x87 => Key::F((code - 0x70 + 1) as u8),
        0x0D => Key::Enter,
        0x1B => Key::Escape,
        0x09 => Key::Tab,
        0x20 => Key::Space,
        0x08 => Key::Backspace,
        0x2E => Key::Delete,
        0x2D => Key::Insert,
        0x24 => Key::Home,
        0x23 => Key::End,
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        0x25 => Key::Left,
        0x27 => Key::Right,
        0x26 => Key::Up,
        0x28 => Key::Down,
        0x14 => Key::CapsLock,
        0x2C => Key::PrintScreen,
        other => Key::Other(other),
    };
    (key, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_virtual_keys() {
        assert_eq!(classify(0x56), (Key::Char('V'), 0));
        assert_eq!(classify(0x34), (Key::Char('4'), 0));
        assert_eq!(classify(0x7A), (Key::F(11), 0));
        assert_eq!(classify(0xA3), (Key::Control, side::CTRL_R));
        assert_eq!(classify(0x5B), (Key::Meta, side::META_L));
        assert_eq!(classify(0x2C), (Key::PrintScreen, 0));
        assert_eq!(classify(0xE8), (Key::Other(0xE8), 0));
    }
}
