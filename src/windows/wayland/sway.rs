//! Sway answers questions on a socket, with the protocol of i3.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::Value;

use super::super::{Bounds, Window};
use super::{broken, window};
use crate::x11::OrOther;
use crate::{Error, Result};

const MAGIC: &[u8; 6] = b"i3-ipc";
#[cfg(feature = "events")]
const SUBSCRIBE: u32 = 2;
const GET_TREE: u32 = 4;

pub fn is_running() -> bool {
    connect().is_ok()
}

fn connect() -> Result<UnixStream> {
    let path = std::env::var_os("SWAYSOCK").ok_or(Error::Unsupported("this is not Sway"))?;
    UnixStream::connect(path).map_err(broken)
}

fn send(socket: &mut UnixStream, kind: u32, body: &[u8]) -> Result<()> {
    let mut message = MAGIC.to_vec();
    message.extend_from_slice(&(body.len() as u32).to_ne_bytes());
    message.extend_from_slice(&kind.to_ne_bytes());
    message.extend_from_slice(body);
    socket.write_all(&message).map_err(broken)
}

fn receive(socket: &mut UnixStream) -> Result<Value> {
    let mut header = [0; 14];
    socket.read_exact(&mut header).map_err(broken)?;
    if &header[..6] != MAGIC {
        return Err(Error::Other("Sway gave an answer that is not one".into()));
    }
    let length = u32::from_ne_bytes([header[6], header[7], header[8], header[9]]);
    let mut body = vec![0; length as usize];
    socket.read_exact(&mut body).map_err(broken)?;
    serde_json::from_slice(&body).or_other()
}

/// The windows, the one that had the focus last first, and whether each has it now.
fn tree() -> Result<Vec<(Window, bool)>> {
    let mut socket = connect()?;
    let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
    send(&mut socket, GET_TREE, b"")?;
    let mut found = Vec::new();
    collect(&receive(&mut socket)?, &mut found);
    Ok(found)
}

fn collect(node: &Value, found: &mut Vec<(Window, bool)>) {
    if let Some(described) = describe(node) {
        found.push((described, node["focused"] == true));
    }
    let children = |list: &str| node[list].as_array().into_iter().flatten();
    let mut children: Vec<&Value> = children("nodes")
        .chain(children("floating_nodes"))
        .collect();
    // `focus` has the identifiers of the children, the most recent one first.
    let order = node["focus"].as_array();
    children.sort_by_key(|child| {
        order
            .and_then(|order| order.iter().position(|id| *id == child["id"]))
            .unwrap_or(usize::MAX)
    });
    for child in children {
        collect(child, found);
    }
}

/// Reads a node of the tree, if it is a window. Outputs, workspaces and groups have no process.
fn describe(node: &Value) -> Option<Window> {
    let pid = node["pid"].as_u64()?;
    let text = |value: &Value| value.as_str().map(str::to_owned);
    // A Wayland window says its application, and an X11 one its class.
    let app_name = text(&node["app_id"]).or_else(|| text(&node["window_properties"]["class"]));
    let title = text(&node["name"]).unwrap_or_default();
    let mut window = window(node["id"].as_u64()?, title, pid as u32, app_name);
    let side = |name: &str| node["rect"][name].as_i64().unwrap_or(0);
    window.bounds = Bounds {
        x: side("x") as i32,
        y: side("y") as i32,
        width: side("width").max(0) as u32,
        height: side("height").max(0) as u32,
    };
    Some(window)
}

pub fn active() -> Result<Option<Window>> {
    let focused = tree()?.into_iter().find(|(_, focused)| *focused);
    Ok(focused.map(|(window, _)| window))
}

pub fn open() -> Result<Vec<Window>> {
    Ok(tree()?.into_iter().map(|(window, _)| window).collect())
}

#[cfg(feature = "events")]
pub fn watch(mut report: impl FnMut(Option<Window>) + Send + 'static) -> Result<crate::Listener> {
    let mut socket = connect()?;
    send(&mut socket, SUBSCRIBE, br#"["window","workspace"]"#)?;
    if receive(&mut socket)?["success"] != true {
        return Err(Error::Other("Sway did not accept the subscription".into()));
    }
    super::listen_on(socket, move |mut socket| {
        report(active().ok().flatten());
        while let Ok(event) = receive(&mut socket) {
            // Moving and resizing do not change the window in front.
            let change = event["change"].as_str().unwrap_or_default();
            if matches!(change, "focus" | "title" | "close" | "new")
                && let Ok(window) = active()
            {
                report(window);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_tree_from_front_to_back() {
        let tree = serde_json::json!({
            "id": 1, "name": "root", "focus": [2], "nodes": [{
                "id": 2, "name": "1", "focus": [5, 4], "nodes": [{
                    "id": 4, "pid": 4_000_000_000u32, "name": "Notes", "app_id": "org.example.Notes",
                    "focused": false, "rect": {"x": 0, "y": 20, "width": 640, "height": 700},
                    "nodes": [], "floating_nodes": []
                }],
                "floating_nodes": [{
                    "id": 5, "pid": 4_000_000_001u32, "name": "Clock", "app_id": null,
                    "window_properties": {"class": "XClock"},
                    "focused": true, "rect": {"x": -5, "y": 1, "width": 100, "height": 100}
                }]
            }]
        });
        let mut found = Vec::new();
        collect(&tree, &mut found);
        let names: Vec<_> = found
            .iter()
            .map(|(window, focused)| (window.title.as_str(), window.app_name.as_deref(), *focused))
            .collect();
        assert_eq!(
            names,
            [
                ("Clock", Some("XClock"), true),
                ("Notes", Some("org.example.Notes"), false)
            ]
        );
        assert_eq!(found[1].0.process_name, "org.example.Notes");
        assert_eq!((found[0].0.bounds.x, found[1].0.bounds.height), (-5, 700));
    }
}
