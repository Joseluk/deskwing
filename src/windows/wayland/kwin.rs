//! KDE Plasma tells about its windows to scripts that run inside its window manager, KWin. Any
//! program of the session may load one over D-Bus, and the script calls back with the answer.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use zbus::message::Type;

use super::super::{Bounds, Window};
use super::{broken, number_of, window};
use crate::wayland::bus::{self, Inbox};
use crate::x11::OrOther;
use crate::{Error, Result};

const SERVICE: &str = "org.kde.KWin";
const SCRIPT: &str = include_str!("kwin.js");

/// A script loaded in KWin. It is unloaded when dropped.
struct Script {
    inbox: Inbox,
    name: String,
    file: PathBuf,
}

impl Script {
    /// Loads the script. `on_report` gets each of its answers.
    fn load(listen: bool, mut on_report: impl FnMut(Value) + Send + 'static) -> Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);

        let inbox = Inbox::open(None, move |message| {
            let ours = message.message_type() == Type::MethodCall
                && message
                    .header()
                    .member()
                    .is_some_and(|name| *name == "Report");
            if ours
                && let Ok(text) = message.body().deserialize::<&str>()
                && let Ok(answer) = serde_json::from_str(text)
            {
                on_report(answer);
            }
        })?;
        let address = inbox
            .conn
            .unique_name()
            .map(ToString::to_string)
            .unwrap_or_default();
        let source = SCRIPT
            .replace("%BUS%", &address)
            .replace("%LISTEN%", if listen { "yes" } else { "no" });

        // KWin takes scripts from files only.
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("deskwing-{}-{count}", std::process::id());
        let folder =
            std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let script = Self {
            inbox,
            file: folder.join(format!("{name}.js")),
            name,
        };
        // A file left by an earlier process with this number is of no use.
        let _ = fs::remove_file(&script.file);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&script.file)
            .and_then(|mut file| file.write_all(source.as_bytes()))
            .map_err(broken)?;

        let conn = &script.inbox.conn;
        let body = &(script.file.to_string_lossy(), script.name.as_str());
        let scripting = "org.kde.kwin.Scripting";
        let id = bus::call(conn, SERVICE, "/Scripting", scripting, "loadScript", body)
            .and_then(|reply| reply.body().deserialize::<i32>())
            .or_other()?;
        // The path of the script is different in Plasma 6 and in Plasma 5.
        let run = |path: &str| bus::call(conn, SERVICE, path, "org.kde.kwin.Script", "run", &());
        run(&format!("/Scripting/Script{id}"))
            .or_else(|_| run(&format!("/{id}")))
            .or_other()?;
        Ok(script)
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
        let _ = bus::call(
            &self.inbox.conn,
            SERVICE,
            "/Scripting",
            "org.kde.kwin.Scripting",
            "unloadScript",
            &self.name,
        );
    }
}

fn ask() -> Result<Value> {
    let (sender, answers) = mpsc::channel();
    let _script = Script::load(false, move |answer| {
        let _ = sender.send(answer);
    })?;
    answers
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| Error::Other("KWin did not answer".into()))
}

/// Reads a window as the script tells it. The extension of GNOME does it the same way.
pub(super) fn describe(client: &Value) -> Option<Window> {
    let text = |name: &str| client[name].as_str().map(str::to_owned);
    let number = |name: &str| client[name].as_i64().unwrap_or(0);
    let pid = u32::try_from(number("pid")).unwrap_or(0);
    let title = text("title").unwrap_or_default();
    let mut window = window(number_of(text("id")?), title, pid, text("app"));
    window.bounds = Bounds {
        x: number("x") as i32,
        y: number("y") as i32,
        width: number("width").max(0) as u32,
        height: number("height").max(0) as u32,
    };
    window.hides_from_capture = client["hides"] == true;
    Some(window)
}

pub fn active() -> Result<Option<Window>> {
    Ok(describe(&ask()?["active"]))
}

pub fn open() -> Result<Vec<Window>> {
    let answer = ask()?;
    let windows = answer["open"].as_array().into_iter().flatten();
    Ok(windows.filter_map(describe).collect())
}

pub fn hidden_from_capture() -> Result<Vec<Window>> {
    let answer = ask()?;
    let windows = answer["hidden"].as_array().into_iter().flatten();
    Ok(windows.filter_map(describe).collect())
}

#[cfg(feature = "events")]
pub fn watch(mut report: impl FnMut(Option<Window>) + Send + 'static) -> Result<crate::Listener> {
    let (waker, wake) = mpsc::channel::<()>();
    crate::Listener::spawn("deskwing-windows", move |ready| {
        let script = match Script::load(true, move |answer| report(describe(&answer["active"]))) {
            Ok(script) => script,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let stop: crate::listener::Stop = Box::new(move || drop(waker));
        if ready.send(Ok(stop)).is_ok() {
            // Nothing is ever sent. It ends when the listener is stopped.
            let _ = wake.recv();
        }
        drop(script);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_script_sends() {
        let client = serde_json::json!({
            "id": "{0a1b}", "pid": 4_000_000_000u32, "title": "Notes", "app": "org.example.notes",
            "x": 1, "y": -2, "width": 300, "height": 200, "hides": true
        });
        let window = describe(&client).unwrap();
        assert!(window.hides_from_capture);
        assert_eq!(
            (window.title.as_str(), window.pid),
            ("Notes", 4_000_000_000)
        );
        assert_eq!((window.bounds.y, window.bounds.width), (-2, 300));
        assert_eq!(window.id, describe(&client).unwrap().id);
        assert_eq!(describe(&Value::Null), None);
    }
}
