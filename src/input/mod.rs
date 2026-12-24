//! Keys and shortcuts pressed anywhere on the desktop.
//!
//! The listener only observes. It never blocks, changes or delays a key, and it runs inside
//! the calling process: no helper process is started and no key leaves the listener thread
//! unless the callback sends it somewhere.
//!
//! When only a few shortcuts matter, prefer [`on_shortcut`]: the callback then hears about
//! those shortcuts and about nothing else the user types.
//!
//! ```no_run
//! use deskwing::input::{self, Shortcut};
//!
//! # fn main() -> deskwing::Result<()> {
//! let shortcuts: Vec<Shortcut> = vec!["CmdOrCtrl+V".parse()?, "Meta+Shift+S".parse()?];
//! let listener = input::on_shortcut(shortcuts, |shortcut, _index| {
//!     println!("{shortcut} was pressed");
//! })?;
//! std::thread::sleep(std::time::Duration::from_secs(30));
//! listener.stop();
//! # Ok(())
//! # }
//! ```
//!
//! # Platform notes
//!
//! - **Windows** removes a keyboard hook whose callback takes too long (about 300 ms), so
//!   the callback must return quickly. Hand slow work to another thread.
//! - **macOS** needs the Input Monitoring (or Accessibility) permission. Without it,
//!   listening fails with [`Error::PermissionDenied`](crate::Error::PermissionDenied).
//!   Letters and digits are identified by their position on a US keyboard.
//! - **Linux**, in an X11 session, needs the XInput 2 extension.
//! - **Linux**, in a Wayland session, reads the keyboards themselves, which only the members of
//!   the group `input` may do. For others, listening fails with
//!   [`Error::PermissionDenied`](crate::Error::PermissionDenied). The keys are named after the
//!   layout of the user if the session has XWayland, and after a US keyboard if not.

use std::collections::HashSet;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;

use crate::{Error, Listener, Result};

#[cfg(windows)]
#[path = "win.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(target_os = "linux")]
mod devices;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod platform {
    use super::{Handler, Key};
    use crate::Error;
    use crate::listener::Ready;

    pub fn run(_: Handler, ready: Ready) {
        let _ = ready.send(Err(Error::Unsupported(
            "keyboard input on this operating system",
        )));
    }

    pub fn classify(code: u32) -> (Key, u8) {
        (Key::Other(code), 0)
    }
}

/// A key, without telling the left one from the right one.
///
/// [`KeyEvent::code`] has the code the system gave, for when that distinction matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Key {
    /// A letter or a digit of the main block, as an uppercase character: `'V'`, `'4'`.
    Char(char),
    /// A function key: `F(5)` is F5.
    F(u8),
    /// Either Control key.
    Control,
    /// Either Shift key.
    Shift,
    /// Either Alt key (Option on a Mac).
    Alt,
    /// Either Windows key, Command key or Super key.
    Meta,
    /// Enter or Return.
    Enter,
    /// Escape.
    Escape,
    /// Tab.
    Tab,
    /// The space bar.
    Space,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Insert.
    Insert,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// The left arrow.
    Left,
    /// The right arrow.
    Right,
    /// The up arrow.
    Up,
    /// The down arrow.
    Down,
    /// Caps Lock.
    CapsLock,
    /// Print Screen.
    PrintScreen,
    /// Any other key, with the code the system gave.
    Other(u32),
}

impl Key {
    /// Whether this is Control, Shift, Alt or Meta.
    pub fn is_modifier(self) -> bool {
        matches!(self, Self::Control | Self::Shift | Self::Alt | Self::Meta)
    }
}

/// Which modifier keys are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    /// Control.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
    /// Alt, or Option on a Mac.
    pub alt: bool,
    /// The Windows key, Command or Super.
    pub meta: bool,
}

impl Modifiers {
    /// No modifier.
    pub const NONE: Self = Self {
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    };

    /// Whether every modifier held in `other` is held in `self` too.
    pub fn contains(self, other: Self) -> bool {
        (self.ctrl || !other.ctrl)
            && (self.shift || !other.shift)
            && (self.alt || !other.alt)
            && (self.meta || !other.meta)
    }
}

/// A key going down or up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// The key.
    pub key: Key,
    /// `true` when the key went down, `false` when it came up.
    pub pressed: bool,
    /// `true` when the key was already down and the system repeats it.
    pub repeat: bool,
    /// The modifiers held once this event has happened.
    pub modifiers: Modifiers,
    /// The code the system gave: a virtual-key code on Windows, a key code on macOS and X11.
    pub code: u32,
    /// `true` when a program, not a keyboard, produced the key. Only Windows tells.
    pub injected: bool,
}

/// A key together with the modifiers that must be held.
///
/// It parses from text such as `Ctrl+V`, `Cmd+Shift+4` or `Win+G`. `CmdOrCtrl` means Command
/// on macOS and Control elsewhere.
///
/// ```
/// use deskwing::input::{Key, Shortcut};
///
/// let shortcut: Shortcut = "ctrl+shift+v".parse().unwrap();
/// assert_eq!(shortcut.key, Key::Char('V'));
/// assert!(shortcut.modifiers.ctrl && shortcut.modifiers.shift);
/// assert_eq!(shortcut.to_string(), "Ctrl+Shift+V");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    /// The modifiers that must be held. Others may be held as well.
    pub modifiers: Modifiers,
    /// The key that triggers the shortcut.
    pub key: Key,
}

impl Shortcut {
    /// Whether `event` triggers this shortcut: its key goes down, not as a repeat, while the
    /// modifiers of the shortcut are held.
    pub fn matches(&self, event: &KeyEvent) -> bool {
        event.pressed
            && !event.repeat
            && event.key == self.key
            && event.modifiers.contains(self.modifiers)
    }
}

impl FromStr for Shortcut {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let invalid = || Error::Invalid(format!("`{text}` is not a shortcut"));
        let mut modifiers = Modifiers::NONE;
        let mut key = None;

        for part in text.split('+').map(str::trim) {
            if key.is_some() || part.is_empty() {
                return Err(invalid());
            }
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers.ctrl = true,
                "shift" => modifiers.shift = true,
                "alt" | "option" | "opt" => modifiers.alt = true,
                "meta" | "cmd" | "command" | "win" | "windows" | "super" => modifiers.meta = true,
                "cmdorctrl" | "commandorcontrol" => {
                    if cfg!(target_os = "macos") {
                        modifiers.meta = true;
                    } else {
                        modifiers.ctrl = true;
                    }
                }
                name => key = Some(parse_key(name).ok_or_else(invalid)?),
            }
        }
        Ok(Self {
            modifiers,
            key: key.ok_or_else(invalid)?,
        })
    }
}

fn parse_key(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return c
            .is_ascii_alphanumeric()
            .then(|| Key::Char(c.to_ascii_uppercase()));
    }
    if let Some(number) = name
        .strip_prefix('f')
        .and_then(|digits| digits.parse::<u8>().ok())
    {
        return (1..=24).contains(&number).then_some(Key::F(number));
    }
    Some(match name {
        "enter" | "return" => Key::Enter,
        "esc" | "escape" => Key::Escape,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "capslock" => Key::CapsLock,
        "printscreen" | "prtsc" => Key::PrintScreen,
        _ => return None,
    })
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.modifiers.ctrl, "Ctrl"),
            (self.modifiers.shift, "Shift"),
            (self.modifiers.alt, "Alt"),
            (self.modifiers.meta, "Meta"),
        ] {
            if held {
                write!(f, "{name}+")?;
            }
        }
        match self.key {
            Key::Char(c) => write!(f, "{c}"),
            Key::F(number) => write!(f, "F{number}"),
            Key::Other(code) => write!(f, "Key({code})"),
            key => write!(f, "{key:?}"),
        }
    }
}

/// Whether the system lets this program listen to the keyboard. On macOS it depends on the user,
/// and in a Wayland session on being a member of the group `input`. Elsewhere it is always `true`.
pub fn has_permission() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return platform::has_permission();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    true
}

/// Asks the user for the permission to listen to the keyboard, and returns whether it is
/// granted.
///
/// macOS shows its question once. After that, only the user can change the answer, in the
/// system settings. Elsewhere there is nobody to ask, and the answer is that of
/// [`has_permission`].
pub fn request_permission() -> bool {
    #[cfg(target_os = "macos")]
    return platform::request_permission();
    #[cfg(not(target_os = "macos"))]
    has_permission()
}

/// Calls `callback` for every key that goes down or up, anywhere on the desktop.
///
/// The callback runs on the listener thread and should return quickly. Listening ends when
/// the returned [`Listener`] is stopped or dropped.
pub fn listen<F>(mut callback: F) -> Result<Listener>
where
    F: FnMut(KeyEvent) + Send + 'static,
{
    Listener::spawn("deskwing-input", move |ready| {
        let mut tracker = Tracker::default();
        let handler = Box::new(move |raw: Raw| {
            let event = tracker.feed(raw, platform::classify);
            // A panic must not cross the system's callback, which would abort the process.
            let _ = catch_unwind(AssertUnwindSafe(|| callback(event)));
        });
        platform::run(handler, ready);
    })
}

/// Calls `callback` when one of `shortcuts` is pressed, with the shortcut and its position
/// in the list. No other key reaches the callback.
///
/// A shortcut fires once per press, not while the key repeats. It fires when its modifiers
/// are held even if others are held too, so `Ctrl+V` also fires for `Ctrl+Shift+V`.
pub fn on_shortcut<I, F>(shortcuts: I, mut callback: F) -> Result<Listener>
where
    I: IntoIterator<Item = Shortcut>,
    F: FnMut(&Shortcut, usize) + Send + 'static,
{
    let shortcuts: Vec<Shortcut> = shortcuts.into_iter().collect();
    listen(move |event| {
        if !event.pressed || event.repeat {
            return;
        }
        for (index, shortcut) in shortcuts.iter().enumerate() {
            if shortcut.matches(&event) {
                callback(shortcut, index);
            }
        }
    })
}

/// One modifier key, telling left from right. The bits combine into a set.
pub(crate) mod side {
    pub const CTRL_L: u8 = 1;
    pub const CTRL_R: u8 = 1 << 1;
    pub const SHIFT_L: u8 = 1 << 2;
    pub const SHIFT_R: u8 = 1 << 3;
    pub const ALT_L: u8 = 1 << 4;
    pub const ALT_R: u8 = 1 << 5;
    pub const META_L: u8 = 1 << 6;
    pub const META_R: u8 = 1 << 7;
}

/// What a platform calls with each key event. It stays on the listener thread.
pub(crate) type Handler = Box<dyn FnMut(Raw)>;

/// A key event as the platform reports it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Raw {
    /// The code the system gave.
    pub code: u32,
    pub pressed: bool,
    pub injected: bool,
    /// The modifier keys held after this event, when the system tells. It is more reliable
    /// than counting key events, which misses keys released while the desktop was locked.
    pub held: Option<u8>,
}

/// Turns raw events into [`KeyEvent`]s: it names the key, follows the modifiers and
/// notices repeats.
#[derive(Default)]
struct Tracker {
    held: u8,
    down: HashSet<u32>,
}

impl Tracker {
    fn feed(&mut self, raw: Raw, classify: fn(u32) -> (Key, u8)) -> KeyEvent {
        let (key, modifier) = classify(raw.code);

        if raw.pressed {
            self.held |= modifier;
        } else {
            self.held &= !modifier;
        }
        if let Some(held) = raw.held {
            self.held = held;
        }

        let repeat = if raw.pressed {
            !self.down.insert(raw.code)
        } else {
            false
        };
        if !raw.pressed {
            self.down.remove(&raw.code);
        }

        KeyEvent {
            key,
            pressed: raw.pressed,
            repeat,
            modifiers: modifiers_of(self.held),
            code: raw.code,
            injected: raw.injected,
        }
    }
}

fn modifiers_of(held: u8) -> Modifiers {
    let has = |bit: u8| held & bit != 0;
    // On Windows, AltGr arrives as left Control plus right Alt. It is neither of them.
    let alt_gr = cfg!(windows) && has(side::CTRL_L) && has(side::ALT_R);
    Modifiers {
        ctrl: has(side::CTRL_R) || (has(side::CTRL_L) && !alt_gr),
        shift: has(side::SHIFT_L | side::SHIFT_R),
        alt: has(side::ALT_L) || (has(side::ALT_R) && !alt_gr),
        meta: has(side::META_L | side::META_R),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: u32 = 1000;
    const SHIFT: u32 = 1001;
    const V: u32 = 86;

    fn classify(code: u32) -> (Key, u8) {
        match code {
            CTRL => (Key::Control, side::CTRL_L),
            SHIFT => (Key::Shift, side::SHIFT_R),
            V => (Key::Char('V'), 0),
            other => (Key::Other(other), 0),
        }
    }

    fn raw(code: u32, pressed: bool) -> Raw {
        Raw {
            code,
            pressed,
            injected: false,
            held: None,
        }
    }

    #[test]
    fn parses_and_prints_shortcuts() {
        let shortcut: Shortcut = " Control + shift+v ".parse().unwrap();
        assert_eq!(shortcut.key, Key::Char('V'));
        assert_eq!(
            shortcut.modifiers,
            Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::NONE
            }
        );
        assert_eq!(shortcut.to_string(), "Ctrl+Shift+V");

        assert_eq!("Win+G".parse::<Shortcut>().unwrap().to_string(), "Meta+G");
        assert_eq!(
            "cmd+shift+4".parse::<Shortcut>().unwrap().key,
            Key::Char('4')
        );
        assert_eq!("F11".parse::<Shortcut>().unwrap().key, Key::F(11));
        assert_eq!(
            "PrintScreen".parse::<Shortcut>().unwrap().key,
            Key::PrintScreen
        );

        let either: Shortcut = "CmdOrCtrl+V".parse().unwrap();
        assert_eq!(either.modifiers.meta, cfg!(target_os = "macos"));
        assert_eq!(either.modifiers.ctrl, !cfg!(target_os = "macos"));
    }

    #[test]
    fn rejects_what_is_not_a_shortcut() {
        for text in ["", "Ctrl", "Ctrl+", "Ctrl+V+C", "Ctrl+Nope", "F25", "+V"] {
            assert!(text.parse::<Shortcut>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn follows_modifiers_and_fires_once_per_press() {
        let paste: Shortcut = "Ctrl+V".parse().unwrap();
        let mut tracker = Tracker::default();

        assert!(!paste.matches(&tracker.feed(raw(V, true), classify)));
        tracker.feed(raw(V, false), classify);

        assert!(tracker.feed(raw(CTRL, true), classify).modifiers.ctrl);
        assert!(paste.matches(&tracker.feed(raw(V, true), classify)));

        let repeated = tracker.feed(raw(V, true), classify);
        assert!(repeated.repeat);
        assert!(!paste.matches(&repeated));

        tracker.feed(raw(V, false), classify);
        tracker.feed(raw(SHIFT, true), classify);
        assert!(
            paste.matches(&tracker.feed(raw(V, true), classify)),
            "extra modifiers allowed"
        );

        tracker.feed(raw(V, false), classify);
        assert!(!tracker.feed(raw(CTRL, false), classify).modifiers.ctrl);
        assert!(!paste.matches(&tracker.feed(raw(V, true), classify)));
    }

    #[test]
    fn trusts_the_system_about_held_modifiers() {
        let mut tracker = Tracker::default();
        tracker.feed(raw(CTRL, true), classify);
        // The release of Control was never seen, but the system says nothing is held.
        let event = tracker.feed(
            Raw {
                held: Some(0),
                ..raw(V, true)
            },
            classify,
        );
        assert_eq!(event.modifiers, Modifiers::NONE);
    }

    #[test]
    fn alt_gr_is_not_control() {
        let held = side::CTRL_L | side::ALT_R;
        let modifiers = modifiers_of(held);
        assert_eq!(modifiers.ctrl, !cfg!(windows));
        assert_eq!(modifiers.alt, !cfg!(windows));
        assert!(modifiers_of(side::CTRL_R | side::ALT_R).ctrl);
    }

    #[test]
    fn asking_about_the_permission_does_not_ask_the_user() {
        assert!(has_permission() || cfg!(not(windows)));
    }

    #[test]
    fn starts_and_stops() {
        // Needs a desktop session. Without one, only check that it does not hang.
        let listener = listen(|_| {});
        if cfg!(target_os = "macos") {
            // A listener that cannot hear anything must not look like one that can.
            assert_eq!(listener.is_ok(), has_permission());
        }
        if let Ok(listener) = listener {
            listener.stop();
        }
    }
}
