//! Checks deskwing in Wayland sessions, without touching the desktop of whoever runs the tests.
//!
//! Each test starts a desktop of its own that draws on no screen: Sway, KDE Plasma's KWin or
//! GNOME Shell. Inside it, the test runs itself again as a child process, which listens with
//! deskwing while other programs open windows and copy things.
//!
//! A test is skipped when its desktop is not installed, except when `DESKWING_DESKTOPS` names it.

#![cfg(all(
    target_os = "linux",
    feature = "capture",
    feature = "events",
    feature = "wayland"
))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use deskwing::events::{self, ClipboardContent, Event, Options};
use deskwing::windows::Window;
use deskwing::{Error, capture, windows};

/// When set, this process is the child, and the session is the one of the test.
const CHILD_VARIABLE: &str = "DESKWING_OWN_SESSION";

/// Long enough for a busy machine that draws without a graphics card.
const SOON: Duration = Duration::from_secs(15);

/// Opens a window whose title comes in the arguments, and changes it when told to.
const WINDOW: &str = r#"
import gi, sys, threading
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, GLib
window = Gtk.Window(title=sys.argv[1])
window.set_default_size(300, 200)
window.show_all()
def read():
    for line in sys.stdin:
        GLib.idle_add(window.set_title, line.strip())
threading.Thread(target=read, daemon=True).start()
GLib.MainLoop().run()
"#;

/// Without a keyboard, GNOME gives the focus to no window. This plugs in a virtual one for as
/// long as it runs, and leaves the overview that GNOME starts in.
const GNOME_SEAT: &str = r#"
import gi, sys, time
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def wait(what, done):
    end = time.time() + 30
    while not done():
        if time.time() > end:
            sys.exit("GNOME did not get to: " + what + " " + shell(
                "[Main.layoutManager._startingUp, Main.overview.visible, "
                "Main.overview.animationInProgress, Main.sessionMode.currentMode].join()"))
        time.sleep(0.1)
def call(service, path, interface, method, body=None):
    return bus.call_sync(service, path, interface, method, body, None, 0, 10000, None).unpack()
remote = "org.gnome.Mutter.RemoteDesktop"
bus_name = "org.freedesktop.DBus"
wait("offer a keyboard", lambda: call(
    bus_name, "/", bus_name, "NameHasOwner", GLib.Variant("(s)", (remote,)))[0])
def shell(code):
    name = "org.gnome.Shell"
    return call(name, "/org/gnome/Shell", name, "Eval", GLib.Variant("(s)", (code,)))[1]
# A keyboard that comes while GNOME starts can keep it from finishing.
wait("start", lambda: shell("Main.layoutManager._startingUp") == "false")
path = call(remote, "/org/gnome/Mutter/RemoteDesktop", remote, "CreateSession")[0]
session = remote + ".Session"
call(remote, path, session, "Start")
for down in (True, False):
    call(remote, path, session, "NotifyKeyboardKeycode", GLib.Variant("(ub)", (42, down)))
wait("leave the overview", lambda: shell(
    "Main.overview.hide(); Main.overview.visible") == "false")
store = "org.freedesktop.impl.portal.PermissionStore"
call(store, "/org/freedesktop/impl/portal/PermissionStore", store, "SetPermission",
     GLib.Variant("(sbssas)", ("screenshot", True, "screenshot", "", ["yes"])))
print("ready", flush=True)
sys.stdin.read()
"#;

/// A program that ends with the test, also when the test fails.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn installed(program: &str) -> bool {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&paths).any(|folder| folder.join(program).is_file())
}

/// A folder for the session, which is removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("deskwing-{name}-{}", std::process::id()));
        fs::create_dir_all(path.join("home")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }

    fn script(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `body` in a child process inside a desktop that `start` starts. `start` gets the folder
/// of the session and a script to run in it, and gives the command.
fn in_own_session(
    desktop: &str,
    program: &str,
    test: &str,
    start: impl FnOnce(&Folder, &Path) -> Command,
    body: impl FnOnce(),
) {
    if std::env::var_os(CHILD_VARIABLE).is_some() {
        return body();
    }
    let wanted = std::env::var("DESKWING_DESKTOPS")
        .is_ok_and(|names| names.split(',').any(|name| name == desktop));
    let missing = [program, "dbus-run-session", "wl-copy", "python3"]
        .into_iter()
        .find(|program| !installed(program));
    if let Some(missing) = missing {
        assert!(!wanted, "{missing} is not installed");
        eprintln!("skipped, because {missing} is not installed");
        return;
    }

    let folder = Folder::new(test);
    let path = |name: &str| folder.0.join(name).display().to_string();
    let run = folder.script(
        "run",
        &format!(
            "#!/bin/sh\n\
             timeout 80 '{}' --exact {test} --nocapture > '{}' 2>&1\n\
             echo $? > '{}'\n",
            std::env::current_exe().unwrap().display(),
            path("output"),
            path("status"),
        ),
    );
    let mut command = start(&folder, &run);
    let log = fs::File::create(folder.0.join("log")).unwrap();
    command
        .env(CHILD_VARIABLE, desktop)
        .env("XDG_RUNTIME_DIR", &folder.0)
        .env("XDG_SESSION_TYPE", "wayland")
        .env("XDG_CURRENT_DESKTOP", desktop)
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    // Settings of its own. Otherwise the tests would change those of whoever runs them, and those
    // of each other.
    let home = folder.0.join("home");
    for (name, place) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        command.env(name, home.join(place));
    }
    command.env("HOME", home);
    for name in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "SWAYSOCK",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_VTNR",
    ] {
        command.env_remove(name);
    }
    let mut session = Program(command.spawn().unwrap());

    let end = Instant::now() + Duration::from_secs(100);
    let status = loop {
        if let Ok(status) = fs::read_to_string(folder.0.join("status"))
            && !status.is_empty()
        {
            break status;
        }
        if Instant::now() > end || session.0.try_wait().unwrap().is_some() {
            break "the desktop ended early".to_owned();
        }
        thread::sleep(Duration::from_millis(50));
    };
    let read = |name: &str| fs::read_to_string(folder.0.join(name)).unwrap_or_default();
    let log = read("log");
    let tail = log.len().saturating_sub(4000);
    assert_eq!(
        status.trim(),
        "0",
        "the child failed:\n{}\n--- the desktop said:\n{}",
        read("output"),
        String::from_utf8_lossy(&log.as_bytes()[tail..]),
    );
}

fn open_window(title: &str) -> Program {
    let child = Command::new("python3")
        .args(["-c", WINDOW, title])
        .env("GDK_BACKEND", "wayland")
        .stdin(Stdio::piped())
        .spawn();
    Program(child.unwrap())
}

fn copy(kind: &str, data: &[u8]) {
    use std::io::Write;
    let mut child = Command::new("wl-copy")
        .args(["--type", kind])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(data).unwrap();
    child.wait().unwrap();
}

/// Writes down what the user answered about screenshots, as the portal does.
fn remember_answer(answer: &str) {
    let store = "org.freedesktop.impl.portal.PermissionStore";
    let status = Command::new("gdbus")
        .args(["call", "--session", "--dest", store])
        .args([
            "--object-path",
            "/org/freedesktop/impl/portal/PermissionStore",
        ])
        .args(["--method", &format!("{store}.SetPermission")])
        .args(["screenshot", "true", "screenshot", ""])
        .arg(format!("['{answer}']"))
        .status();
    assert!(status.unwrap().success());
}

/// Waits for an event that `wanted` accepts, and returns what it gives.
fn wait_for<T>(events: &Receiver<Event>, mut wanted: impl FnMut(&Event) -> Option<T>) -> T {
    let end = Instant::now() + SOON;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let event = events.recv_timeout(left).expect("an event did not come");
        eprintln!("{event:?}");
        if let Some(found) = wanted(&event) {
            return found;
        }
    }
}

fn wait_for_window(events: &Receiver<Event>, title: &str) -> Window {
    wait_for(events, |event| match event {
        Event::ActiveWindow(window) if window.title == title => Some(window.clone()),
        _ => None,
    })
}

fn wait_for_copy(events: &Receiver<Event>, text: bool, image: bool, files: bool) {
    let expected = ClipboardContent { text, image, files };
    wait_for(events, |event| {
        (*event == Event::Clipboard(expected)).then_some(())
    });
}

/// What every desktop has to do.
fn check_events(tells_place: bool) {
    let (sender, events) = mpsc::channel();
    let listener = events::listen(Options::default(), move |event| {
        let _ = sender.send(event);
    })
    .unwrap();

    let first = open_window("First window");
    let shown = wait_for_window(&events, "First window");
    assert_eq!(shown.pid, first.0.id());
    assert!(shown.process_name.starts_with("python3"), "{shown:?}");
    assert_eq!(windows::active().unwrap().unwrap().id, shown.id);
    assert_eq!(shown.bounds.width > 0, tells_place, "{shown:?}");

    let mut second = open_window("Second window");
    let shown = wait_for_window(&events, "Second window");
    assert_eq!(shown.pid, second.0.id());
    let titles = |windows: Vec<Window>| -> Vec<String> {
        windows.into_iter().map(|window| window.title).collect()
    };
    let open = titles(windows::open().unwrap());
    assert_eq!(open.first().map(String::as_str), Some("Second window"));
    assert!(open.contains(&"First window".to_owned()), "{open:?}");

    use std::io::Write;
    let input = second.0.stdin.as_mut().unwrap();
    input.write_all(b"Another title\n").unwrap();
    assert_eq!(wait_for_window(&events, "Another title").id, shown.id);

    copy("text/plain", b"text");
    wait_for_copy(&events, true, false, false);
    copy("image/png", b"not really an image");
    wait_for_copy(&events, false, true, false);
    copy("text/uri-list", b"file:///etc/hosts");
    // GNOME and `wl-copy` offer lists of files as text as well.
    wait_for(&events, |event| match event {
        Event::Clipboard(content) => content.files.then_some(()),
        _ => None,
    });

    drop(second);
    wait_for_window(&events, "First window");
    assert!(!titles(windows::open().unwrap()).contains(&"Another title".to_owned()));

    let stopping = Instant::now();
    listener.stop();
    assert!(stopping.elapsed() < Duration::from_secs(2));
}

/// Checks that each screenshot has the size of its monitor, and that a window is in one.
fn check_capture(sizes: &[(u32, u32)]) {
    let monitors = capture::monitors().unwrap();
    let listed: Vec<_> = monitors.iter().map(|m| (m.width, m.height)).collect();
    assert_eq!(listed, sizes);
    let frames = capture::capture_all().unwrap();
    let taken: Vec<_> = frames.iter().map(|f| (f.width(), f.height())).collect();
    assert_eq!(taken, sizes);
    for (monitor, frame) in monitors.iter().zip(&frames) {
        let alone = monitor.capture().unwrap();
        assert_eq!(
            (alone.width(), alone.height()),
            (frame.width(), frame.height())
        );
    }
}

#[test]
fn sway() {
    let start = |folder: &Folder, run: &Path| {
        let config = folder.script(
            "config",
            &format!(
                "output HEADLESS-1 resolution 1280x720 position 0 0 transform 90 bg #ff0000 solid_color\n\
                 output HEADLESS-2 resolution 1920x1080 position 720 0 scale 1.5\n\
                 exec {}\n",
                run.display()
            ),
        );
        let mut command = Command::new("dbus-run-session");
        command
            .args(["--", "sway", "--config"])
            .arg(config)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_HEADLESS_OUTPUTS", "2")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_RENDERER", "pixman");
        command
    };
    in_own_session("sway", "sway", "sway", start, || {
        assert!(capture::has_permission() && windows::has_permission());
        // A screen that is turned is higher than wide, also in the screenshot.
        check_capture(&[(720, 1280), (1920, 1080)]);
        let second = &capture::monitors().unwrap()[1];
        assert_eq!((second.name.as_str(), second.x), ("HEADLESS-2", 720));
        assert!((second.scale_factor - 1.5).abs() < 0.01, "{second:?}");
        check_events(true);
    });
}

#[test]
fn kde_plasma() {
    let start = |_: &Folder, run: &Path| {
        let mut command = Command::new("dbus-run-session");
        command
            .args(["--", "kwin_wayland", "--virtual", "--output-count", "2"])
            .args(["--width", "1280", "--height", "720", "--exit-with-session"])
            .arg(run);
        command
    };
    in_own_session("KDE", "kwin_wayland", "kde_plasma", start, || {
        // Without a graphics card, KWin takes no screenshots.
        let monitors = capture::monitors().unwrap();
        let listed: Vec<_> = monitors
            .iter()
            .map(|m| (m.x, m.width, m.is_primary))
            .collect();
        assert_eq!(listed, [(0, 1280, true), (1280, 1280, false)]);
        check_events(true);

        let folder = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
        let left = fs::read_dir(folder).unwrap().flatten();
        let left: Vec<_> = left
            .map(|file| file.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".js"))
            .collect();
        assert_eq!(left, Vec::<String>::new(), "scripts were left behind");
    });
}

const EXTENSION: &str = "deskwing@joseluk.github.io";

/// Starts GNOME Shell, with the extension of deskwing or without.
fn start_gnome(folder: &Folder, run: &Path, with_extension: bool) -> Command {
    let mut extensions = "[]".to_owned();
    if with_extension {
        let place = folder
            .0
            .join("home/.local/share/gnome-shell/extensions")
            .join(EXTENSION);
        fs::create_dir_all(&place).unwrap();
        let metadata = include_str!("../gnome-extension/deskwing@joseluk.github.io/metadata.json");
        let script = include_str!("../gnome-extension/deskwing@joseluk.github.io/extension.js");
        fs::write(place.join("metadata.json"), metadata).unwrap();
        fs::write(place.join("extension.js"), script).unwrap();
        extensions = format!("['{EXTENSION}']");
    }
    // The real desktop starts XWayland and tells everyone. Here the script has to do it.
    let session = folder.script(
            "session",
            &format!(
                "#!/bin/bash\n\
                 gsettings set org.gnome.desktop.interface enable-animations false\n\
                 gsettings set org.gnome.shell enabled-extensions \"{extensions}\"\n\
                 gnome-shell --headless --wayland --unsafe-mode \
                 --virtual-monitor 1280x720 --virtual-monitor 800x600 > \"$XDG_RUNTIME_DIR/shell\" 2>&1 &\n\
                 shell=$!\n\
                 tail -F --pid=$shell \"$XDG_RUNTIME_DIR/shell\" 2>/dev/null &\n\
                 for i in $(seq 300); do\n\
                 gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell \
                 -m org.gnome.Shell.Eval 1 > /dev/null 2>&1 \
                 && grep -q 'public X11 display' \"$XDG_RUNTIME_DIR/shell\" && break; kill -0 $shell || exit; sleep 0.1\n\
                 done\n\
                 export WAYLAND_DISPLAY=wayland-0\n\
                 export DISPLAY=$(grep -o 'public X11 display :[0-9]*' \"$XDG_RUNTIME_DIR/shell\" | grep -o ':.*')\n\
                 export XAUTHORITY=$(ls \"$XDG_RUNTIME_DIR\"/.mutter-Xwaylandauth* | head -1)\n\
                 '{}'\n\
                 kill $shell\n",
                run.display()
            ),
        );
    let mut command = Command::new("dbus-run-session");
    command.arg("--").arg(session);
    command
}

/// Plugs a keyboard into GNOME and waits until it has started.
fn gnome_seat() -> Program {
    use std::io::{BufRead, BufReader};
    let mut seat = Program(
        Command::new("python3")
            .args(["-c", GNOME_SEAT])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut ready = String::new();
    BufReader::new(seat.0.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");

    seat
}

#[test]
fn gnome() {
    let start = |folder: &Folder, run: &Path| start_gnome(folder, run, false);
    in_own_session("GNOME", "gnome-shell", "gnome", start, || {
        let _seat = gnome_seat();
        assert!(capture::has_permission());
        check_capture(&[(1280, 720), (800, 600)]);
        let monitors = capture::monitors().unwrap();
        assert!(monitors[0].is_primary && !monitors[1].is_primary);
        check_events(false);

        // A refusal that GNOME remembers is told as such, and nobody is asked.
        remember_answer("no");
        assert!(!capture::has_permission());
        let asked = Instant::now();
        assert!(!capture::request_permission());
        let refused = capture::capture_all();
        assert!(
            matches!(refused, Err(Error::PermissionDenied(_))),
            "{refused:?}"
        );
        assert!(asked.elapsed() < Duration::from_secs(5));

        assert!(!windows::has_permission());
        assert!(windows::request_permission());
        assert!(windows::has_permission());
    });
}

#[test]
fn gnome_with_the_extension() {
    let start = |folder: &Folder, run: &Path| start_gnome(folder, run, true);
    let name = "gnome_with_the_extension";
    in_own_session("GNOME", "gnome-shell", name, start, || {
        let _seat = gnome_seat();
        // GNOME may take a moment to load its extensions after it has started.
        let end = Instant::now() + SOON;
        while !windows::has_permission() && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        // It tells about every window, also where it is, with the accessibility off.
        assert!(windows::has_permission());
        assert_eq!(windows::hidden_from_capture().unwrap(), []);
        check_events(true);
    });
}
