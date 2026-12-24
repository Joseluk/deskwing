//! Checks on Linux that keys, clipboard changes, window changes and pixels really arrive,
//! without touching the desktop of whoever runs the tests.
//!
//! Each test starts an X server of its own, Xvfb, and runs itself again as a child process
//! that only knows that server. The child listens with deskwing, and plays the user, the
//! window manager and the owner of the clipboard through a second connection.

#![cfg(all(
    target_os = "linux",
    feature = "capture",
    feature = "events",
    feature = "input"
))]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use deskwing::events::{self, ClipboardContent, Event, Options};
use deskwing::input::{self, Key, Shortcut};
use deskwing::{capture, windows};
use x11rb::connection::Connection;
use x11rb::protocol::Event as XEvent;
use x11rb::protocol::randr::{ConnectionExt as _, MonitorInfo};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateGCAux, CreateWindowAux, GrabMode, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, PropMode, Rectangle, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
    Window as XWindow, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// When set, this process is the child, and `DISPLAY` is the server of the test.
const CHILD_VARIABLE: &str = "DESKWING_OWN_DISPLAY";

/// Long enough for a busy machine. Nothing waits this long unless an event is lost.
const SOON: Duration = Duration::from_secs(5);
/// How long to wait for an event that must not come.
const QUIET: Duration = Duration::from_millis(300);

const CONTROL_L: u32 = 0xFFE3;

/// An X server that ends with the test, also when the test fails.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs `body` in a child process whose desktop is an X server started for it. `name` is the
/// name of the calling test.
fn on_own_display(name: &str, body: impl FnOnce(&User)) {
    if std::env::var_os(CHILD_VARIABLE).is_some() {
        return body(&User::connect());
    }

    // The server picks a free display and writes its number.
    let started = Command::new("Xvfb")
        .args(["-displayfd", "1", "-screen", "0", "800x600x24"])
        .args(["-nolisten", "tcp", "-noreset"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut server = match started {
        Ok(child) => Server(child),
        Err(error) if std::env::var_os("CI").is_none() => {
            eprintln!("skipped, because Xvfb did not start: {error}");
            return;
        }
        Err(error) => panic!("start Xvfb: {error}"),
    };
    let mut display = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut display)
        .unwrap();
    assert!(!display.trim().is_empty(), "Xvfb gave no display");

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD_VARIABLE, "1")
        .env("DISPLAY", format!(":{}", display.trim()))
        .env("XDG_SESSION_TYPE", "x11")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the child failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Everything on the desktop that is not deskwing.
struct User {
    conn: RustConnection,
    root: XWindow,
}

impl User {
    fn connect() -> Self {
        let (conn, screen) = x11rb::connect(None).unwrap();
        let root = conn.setup().roots[screen].root;
        Self { conn, root }
    }

    fn atom(&self, name: &str) -> Atom {
        let cookie = self.conn.intern_atom(false, name.as_bytes()).unwrap();
        cookie.reply().unwrap().atom
    }

    fn window(&self, x: i16, y: i16, width: u16, height: u16) -> XWindow {
        let id = self.conn.generate_id().unwrap();
        let class = WindowClass::INPUT_OUTPUT;
        let aux = CreateWindowAux::new();
        self.conn
            .create_window(0, id, self.root, x, y, width, height, 0, class, 0, &aux)
            .unwrap()
            .check()
            .unwrap();
        id
    }

    fn set_numbers(&self, window: XWindow, property: &str, kind: AtomEnum, values: &[u32]) {
        let property = self.atom(property);
        self.conn
            .change_property32(PropMode::REPLACE, window, property, kind, values)
            .unwrap()
            .check()
            .unwrap();
    }

    fn set_title(&self, window: XWindow, title: &str) {
        let (name, utf8) = (self.atom("_NET_WM_NAME"), self.atom("UTF8_STRING"));
        self.conn
            .change_property8(PropMode::REPLACE, window, name, utf8, title.as_bytes())
            .unwrap()
            .check()
            .unwrap();
    }

    fn activate(&self, window: XWindow) {
        self.set_numbers(self.root, "_NET_ACTIVE_WINDOW", AtomEnum::WINDOW, &[window]);
    }

    fn keycode(&self, keysym: u32) -> u8 {
        let (first, last) = (self.conn.setup().min_keycode, self.conn.setup().max_keycode);
        let cookie = self.conn.get_keyboard_mapping(first, last - first + 1);
        let map = cookie.unwrap().reply().unwrap();
        let index = map
            .keysyms
            .chunks(map.keysyms_per_keycode.into())
            .position(|keysyms| keysyms[0] == keysym)
            .unwrap();
        first + index as u8
    }

    /// Presses or releases a key of the virtual keyboard of the server.
    fn key(&self, keycode: u8, pressed: bool) {
        let kind = if pressed {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        self.conn
            .xtest_fake_input(kind, keycode, 0, self.root, 0, 0, 0)
            .unwrap()
            .check()
            .unwrap();
    }

    /// Copies something that is offered in `formats`, and answers what they are when asked.
    fn copy(&self, owner: XWindow, formats: &[&str]) {
        let clipboard = self.atom("CLIPBOARD");
        let formats: Vec<Atom> = formats.iter().map(|name| self.atom(name)).collect();
        self.conn
            .set_selection_owner(owner, clipboard, x11rb::CURRENT_TIME)
            .unwrap()
            .check()
            .unwrap();
        loop {
            let XEvent::SelectionRequest(request) = self.conn.wait_for_event().unwrap() else {
                continue;
            };
            assert_eq!(
                request.target,
                self.atom("TARGETS"),
                "only asks for formats"
            );
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    request.property,
                    AtomEnum::ATOM,
                    &formats,
                )
                .unwrap();
            let answer = SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property: request.property,
            };
            self.conn
                .send_event(
                    false,
                    request.requestor,
                    x11rb::protocol::xproto::EventMask::NO_EVENT,
                    answer,
                )
                .unwrap()
                .check()
                .unwrap();
            return;
        }
    }
}

fn next<T>(events: &Receiver<T>, what: &str) -> T {
    events
        .recv_timeout(SOON)
        .unwrap_or_else(|_| panic!("no event: {what}"))
}

fn assert_quiet<T: std::fmt::Debug>(events: &Receiver<T>, why: &str) {
    if let Ok(event) = events.recv_timeout(QUIET) {
        panic!("{why}, but got {event:?}");
    }
}

#[test]
fn keys_and_shortcuts_arrive() {
    on_own_display("keys_and_shortcuts_arrive", |user| {
        let (sender, keys) = mpsc::channel();
        let all = input::listen(move |event| {
            let _ = sender.send((event.key, event.pressed, event.modifiers.ctrl));
        })
        .unwrap();
        let (sender, shortcuts) = mpsc::channel();
        let copy: Shortcut = "CmdOrCtrl+C".parse().unwrap();
        let some = input::on_shortcut([copy], move |_, index| {
            let _ = sender.send(index);
        })
        .unwrap();

        let (control, c) = (user.keycode(CONTROL_L), user.keycode('c'.into()));
        user.key(c, true);
        user.key(c, false);
        assert_eq!(next(&keys, "C down"), (Key::Char('C'), true, false));
        assert_eq!(next(&keys, "C up"), (Key::Char('C'), false, false));
        assert_quiet(&shortcuts, "C alone is not the shortcut");

        // Raw events have to arrive even while another application holds the keyboard.
        let now = x11rb::CURRENT_TIME;
        let (mode, root) = (GrabMode::ASYNC, user.root);
        let grab = user.conn.grab_keyboard(false, root, now, mode, mode);
        grab.unwrap().reply().unwrap();
        for _ in 0..2 {
            user.key(control, true);
            user.key(c, true);
            user.key(c, false);
            user.key(control, false);
            assert_eq!(next(&shortcuts, "Ctrl+C"), 0);
            assert_eq!(next(&keys, "Ctrl down").0, Key::Control);
            assert_eq!(next(&keys, "C down"), (Key::Char('C'), true, true));
            assert_eq!(next(&keys, "C up"), (Key::Char('C'), false, true));
            assert_eq!(next(&keys, "Ctrl up").0, Key::Control);
        }
        assert_quiet(&shortcuts, "each press is one shortcut");

        // Another layout: the same key now has another letter on it.
        user.conn
            .change_keyboard_mapping(1, c, 1, &['j'.into()])
            .unwrap()
            .check()
            .unwrap();
        user.key(c, true);
        user.key(c, false);
        assert_eq!(next(&keys, "J down").0, Key::Char('J'));
        assert_eq!(next(&keys, "J up").0, Key::Char('J'));

        all.stop();
        some.stop();
        user.key(c, true);
        user.key(c, false);
        assert_quiet(&keys, "nothing arrives after stopping");
    });
}

#[test]
fn clipboard_changes_arrive_with_their_formats() {
    on_own_display("clipboard_changes_arrive_with_their_formats", |user| {
        let (sender, events) = mpsc::channel();
        let options = Options {
            clipboard: true,
            active_window: false,
        };
        let listener = events::listen(options, move |event| {
            let _ = sender.send(event);
        })
        .unwrap();

        let content =
            |text, image, files| Event::Clipboard(ClipboardContent { text, image, files });
        let owner = user.window(0, 0, 1, 1);
        user.copy(
            owner,
            &["TARGETS", "UTF8_STRING", "text/plain;charset=utf-8"],
        );
        assert_eq!(next(&events, "text"), content(true, false, false));
        // The same application copies again.
        user.copy(owner, &["TARGETS", "image/png"]);
        assert_eq!(next(&events, "an image"), content(false, true, false));
        user.copy(owner, &["text/uri-list", "x-special/gnome-copied-files"]);
        assert_eq!(next(&events, "files"), content(false, false, true));

        // The application that owned the clipboard closes.
        user.conn.destroy_window(owner).unwrap().check().unwrap();
        assert_quiet(&events, "closing the owner is not a copy");
        listener.stop();
    });
}

#[test]
fn windows_are_listed_and_changes_in_front_arrive() {
    on_own_display("windows_are_listed_and_changes_in_front_arrive", |user| {
        let me = std::process::id();
        let editor = user.window(10, 20, 300, 200);
        let browser = user.window(50, 60, 400, 300);
        let panel = user.window(0, 0, 800, 30);
        for (window, title) in [
            (editor, "Notas – ñ 日本"),
            (browser, "Browser"),
            (panel, "Panel"),
        ] {
            user.set_title(window, title);
            user.set_numbers(window, "_NET_WM_PID", AtomEnum::CARDINAL, &[me]);
        }
        let dock = user.atom("_NET_WM_WINDOW_TYPE_DOCK");
        user.set_numbers(panel, "_NET_WM_WINDOW_TYPE", AtomEnum::ATOM, &[dock]);
        // From the bottom to the top.
        let stack = [editor, browser, panel];
        let list = "_NET_CLIENT_LIST_STACKING";
        user.set_numbers(user.root, list, AtomEnum::WINDOW, &stack);
        user.activate(browser);

        let open = windows::open().unwrap();
        let ids: Vec<_> = open.iter().map(|window| window.id as XWindow).collect();
        assert_eq!(ids, [browser, editor], "front to back, without the panel");
        assert_eq!(open[1].title, "Notas – ñ 日本");
        assert_eq!(open[1].pid, me);
        assert_eq!(open[1].path, std::env::current_exe().ok());
        let bounds = open[1].bounds;
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (10, 20, 300, 200)
        );
        assert_eq!(windows::active().unwrap().unwrap().id, u64::from(browser));

        let (sender, events) = mpsc::channel();
        let options = Options {
            clipboard: false,
            active_window: true,
        };
        let listener = events::listen(options, move |event| {
            if let Event::ActiveWindow(window) = event {
                let _ = sender.send((window.id as XWindow, window.title));
            }
        })
        .unwrap();
        assert_quiet(&events, "the window that was in front is not a change");

        user.activate(editor);
        let (id, _) = next(&events, "another window in front");
        assert_eq!(id, editor);
        user.set_title(editor, "Saved");
        assert_eq!(next(&events, "a new title"), (editor, "Saved".to_owned()));
        user.set_title(browser, "Behind");
        user.activate(editor);
        assert_quiet(&events, "nothing changed in front");
        listener.stop();
    });
}

#[test]
fn captures_the_pixels_of_each_monitor() {
    on_own_display("captures_the_pixels_of_each_monitor", |user| {
        // Two monitors of different sizes, side by side, each of one color.
        let conn = &user.conn;
        let parts = [("LEFT", 0, 500, 600), ("RIGHT", 500, 300, 400)];
        let colors = [0x00C8_6432, 0x000A_141E];
        for ((name, x, width, height), color) in parts.into_iter().zip(colors) {
            let monitor = MonitorInfo {
                name: user.atom(name),
                primary: name == "RIGHT",
                automatic: false,
                x,
                y: 0,
                width,
                height,
                width_in_millimeters: 100,
                height_in_millimeters: 100,
                outputs: vec![],
            };
            conn.randr_set_monitor(user.root, monitor)
                .unwrap()
                .check()
                .unwrap();
            let gc = conn.generate_id().unwrap();
            let aux = CreateGCAux::new().foreground(color);
            conn.create_gc(gc, user.root, &aux).unwrap();
            let area = Rectangle {
                x,
                y: 0,
                width,
                height,
            };
            conn.poly_fill_rectangle(user.root, gc, &[area])
                .unwrap()
                .check()
                .unwrap();
        }

        let mut monitors = capture::monitors().unwrap();
        monitors.retain(|monitor| monitor.name == "LEFT" || monitor.name == "RIGHT");
        monitors.sort_by_key(|monitor| monitor.x);
        assert_eq!(monitors.len(), 2);
        assert!(!monitors[0].is_primary && monitors[1].is_primary);

        let frames: Vec<_> = monitors.iter().map(|m| m.capture().unwrap()).collect();
        assert_eq!((frames[0].width(), frames[0].height()), (500, 600));
        assert_eq!((frames[1].width(), frames[1].height()), (300, 400));
        for (frame, color) in frames.iter().zip([[200, 100, 50, 255], [10, 20, 30, 255]]) {
            assert!(
                frame
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == color)
            );
        }
        let joined = capture::stitch(&frames).unwrap();
        assert_eq!((joined.width(), joined.height()), (800, 600));
    });
}
