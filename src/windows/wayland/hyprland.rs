//! Hyprland answers questions on one socket, and tells what happens on another.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::super::{Bounds, Window};
use super::{broken, window};
use crate::x11::OrOther;
use crate::{Error, Result};

pub fn is_running() -> bool {
    connect(".socket.sock").is_ok()
}

fn connect(name: &str) -> Result<UnixStream> {
    let session = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")
        .ok_or(Error::Unsupported("this is not Hyprland"))?;
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default());
    let path = runtime.join("hypr").join(session).join(name);
    UnixStream::connect(path).map_err(broken)
}

fn ask(question: &[u8]) -> Result<Value> {
    let mut socket = connect(".socket.sock")?;
    let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
    socket.write_all(question).map_err(broken)?;
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).map_err(broken)?;
    serde_json::from_slice(&answer).or_other()
}

fn describe(client: &Value) -> Option<Window> {
    let address = client["address"].as_str()?.trim_start_matches("0x");
    let id = u64::from_str_radix(address, 16).ok()?;
    let text = |name: &str| client[name].as_str().unwrap_or_default().to_owned();
    // A window that is closing has -1.
    let pid = u32::try_from(client["pid"].as_i64()?).unwrap_or(0);
    let mut window = window(id, text("title"), pid, Some(text("class")));
    let side = |name: &str, index: usize| client[name][index].as_i64().unwrap_or(0);
    window.bounds = Bounds {
        x: side("at", 0) as i32,
        y: side("at", 1) as i32,
        width: side("size", 0).max(0) as u32,
        height: side("size", 1).max(0) as u32,
    };
    Some(window)
}

pub fn active() -> Result<Option<Window>> {
    // With no window in front the answer is an empty object.
    Ok(describe(&ask(b"j/activewindow")?))
}

pub fn open() -> Result<Vec<Window>> {
    let answer = ask(b"j/clients")?;
    let mut clients: Vec<&Value> = answer.as_array().into_iter().flatten().collect();
    clients.retain(|client| client["mapped"] != false && client["hidden"] != true);
    clients.sort_by_key(|client| client["focusHistoryID"].as_i64().unwrap_or(i64::MAX));
    Ok(clients.into_iter().filter_map(describe).collect())
}

#[cfg(feature = "events")]
pub fn watch(mut report: impl FnMut(Option<Window>) + Send + 'static) -> Result<crate::Listener> {
    use std::io::{BufRead, BufReader};

    super::listen_on(connect(".socket2.sock")?, move |socket| {
        report(active().ok().flatten());
        let mut lines = BufReader::new(socket);
        let mut line = Vec::new();
        while matches!(lines.read_until(b'\n', &mut line), Ok(length) if length > 0) {
            let changed = [&b"activewindowv2>>"[..], b"windowtitle>>"]
                .iter()
                .any(|name| line.starts_with(name));
            line.clear();
            if changed && let Ok(window) = active() {
                report(window);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_client() {
        let client = serde_json::json!({
            "address": "0x55d0c1a2b3f0", "at": [10, -20], "size": [800, 600], "mapped": true,
            "class": "org.example.Notes", "title": "Notes", "pid": 4_000_000_000u32
        });
        let window = describe(&client).unwrap();
        assert_eq!(window.id, 0x55d0_c1a2_b3f0);
        assert_eq!((window.title.as_str(), window.bounds.y), ("Notes", -20));
        assert_eq!(window.app_name.as_deref(), Some("org.example.Notes"));
        assert_eq!(describe(&serde_json::json!({})), None);
    }
}
