//! Screenshots through the desktop portal, the service that GNOME, KDE Plasma and others have
//! for applications that they do not let see the screen by themselves.
//!
//! The portal asks the user the first time, and remembers the answer for each application. It
//! gives one image of the whole desktop, in a file.

use std::collections::HashMap;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use zbus::message::Type;
use zbus::{ObjectPath, OwnedVariant, Variant};

use super::{Frame, Monitor};
use crate::wayland::bus::{self, Inbox};
use crate::x11::OrOther;
use crate::{Error, Result};

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";

/// The status of a request that the user closed.
const CANCELLED: u32 = 1;

/// How long the user may take to answer.
const THINKING: Duration = Duration::from_secs(120);

/// Takes a screenshot of the desktop and cuts `wanted` out of it. `everything` are all the
/// monitors of the desktop.
pub fn capture(wanted: &[Monitor], everything: &[Monitor]) -> Result<Vec<Frame>> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let desktop = screenshot()?;
    wanted
        .iter()
        .map(|monitor| cut_out(&desktop, monitor, everything))
        .collect()
}

/// Asks the portal for a screenshot, and waits for the user when it has to ask.
fn screenshot() -> Result<Frame> {
    static COUNT: AtomicU32 = AtomicU32::new(0);

    let (sender, answers) = mpsc::channel();
    let inbox = Inbox::open(None, move |message| {
        let header = message.header();
        if message.message_type() == Type::Signal
            && header.member().is_some_and(|name| *name == "Response")
        {
            let path = header.path().map(ToString::to_string);
            let _ = sender.send((path, message.clone()));
        }
    })?;

    let name = inbox
        .conn
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let token = format!("deskwing_{}_{count}", std::process::id());
    let expected = format!("{PATH}/request/{name}/{token}");
    inbox
        .subscribe("type='signal',interface='org.freedesktop.portal.Request',member='Response'")?;

    let options: HashMap<&str, Variant<'_>> = HashMap::from([
        ("handle_token", Variant::from(token.as_str())),
        ("interactive", Variant::from(false)),
        ("modal", Variant::from(false)),
    ]);
    let interface = "org.freedesktop.portal.Screenshot";
    let reply = bus::call(
        &inbox.conn,
        SERVICE,
        PATH,
        interface,
        "Screenshot",
        &("", options),
    )
    .map_err(|_| Error::Unsupported("the desktop has no portal for screenshots"))?;
    // Old portals choose the path of the request themselves.
    let handle = reply
        .body()
        .deserialize::<ObjectPath<'_>>()
        .map(|path| path.to_string())
        .unwrap_or_default();

    let answer = loop {
        let (path, message) = answers
            .recv_timeout(THINKING)
            .map_err(|_| Error::Other("the desktop portal did not answer".into()))?;
        if path.is_some_and(|path| path == expected || path == handle) {
            break message;
        }
    };
    let body = answer.body();
    let (status, results): (u32, HashMap<String, OwnedVariant>) = body.deserialize().or_other()?;
    // The portal gives the same status for a refusal and for a failure, and none of its own for a
    // refusal that it remembers. What it wrote down tells them apart.
    if status == CANCELLED || (status != 0 && remembered_answer() == Some(false)) {
        return Err(Error::PermissionDenied(
            "the user did not allow the screenshot",
        ));
    }
    if status != 0 {
        return Err(Error::Other(
            "the desktop could not take the screenshot".into(),
        ));
    }
    let uri = results
        .get("uri")
        .and_then(|uri| <&str>::try_from(uri).ok())
        .ok_or_else(|| Error::Other("the desktop portal gave no screenshot".into()))?;
    let path = path_of(uri)
        .ok_or_else(|| Error::Other("the desktop portal gave no file on this computer".into()))?;

    let bytes = std::fs::read(&path).map_err(|source| Error::Os {
        context: "read a screenshot",
        source,
    });
    // It was made for this call. Leaving it would fill the folder of pictures of the user.
    let _ = std::fs::remove_file(&path);
    decode(&bytes?)
}

/// The path in a `file:` URI.
fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // A host may come before the path.
    let mut bytes = rest[rest.find('/')?..].bytes();
    let mut path = Vec::with_capacity(rest.len());
    while let Some(byte) = bytes.next() {
        path.push(if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?
        } else {
            byte
        });
    }
    Some(std::ffi::OsString::from_vec(path).into())
}

fn decode(png: &[u8]) -> Result<Frame> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().or_other()?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| Error::Invalid("the screenshot is too large".into()))?;
    let mut data = vec![0; size];
    let info = reader.next_frame(&mut data).or_other()?;
    data.truncate(info.buffer_size());

    let data = match info.color_type {
        png::ColorType::Rgba => {
            for pixel in data.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            data
        }
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[red, green, blue]| [red, green, blue, 255])
            .collect(),
        _ => return Err(Error::Unsupported("a screenshot without colors")),
    };
    Frame::from_rgba(info.width, info.height, data)
}

/// Cuts a monitor out of an image of the whole desktop.
///
/// The image has one scale, and each monitor its own, so the part may not have the size of the
/// monitor yet.
fn cut_out(desktop: &Frame, monitor: &Monitor, everything: &[Monitor]) -> Result<Frame> {
    let size = |m: &Monitor| {
        let scale = f64::from(m.scale_factor);
        (f64::from(m.width) / scale, f64::from(m.height) / scale)
    };
    let least = |of: fn(&Monitor) -> i32| everything.iter().map(of).min().unwrap_or(0);
    let (left, top) = (least(|m| m.x), least(|m| m.y));
    let right = everything
        .iter()
        .map(|m| f64::from(m.x) + size(m).0)
        .fold(f64::from(left) + 1.0, f64::max);
    let ratio = f64::from(desktop.width) / (right - f64::from(left));

    let pixels = |value: f64| (value * ratio).round().max(0.0) as u32;
    let x = pixels(f64::from(monitor.x - left)).min(desktop.width - 1);
    let y = pixels(f64::from(monitor.y - top)).min(desktop.height - 1);
    let (width, height) = size(monitor);
    let width = pixels(width).clamp(1, desktop.width - x);
    let height = pixels(height).clamp(1, desktop.height - y);

    let row_bytes = desktop.width as usize * 4;
    let data = desktop
        .data
        .chunks_exact(row_bytes)
        .skip(y as usize)
        .take(height as usize)
        .flat_map(|row| &row[x as usize * 4..(x + width) as usize * 4])
        .copied()
        .collect();
    let part = Frame::from_rgba(width, height, data)?;
    if (width, height) == (monitor.width, monitor.height) {
        return Ok(part);
    }
    part.resize(monitor.width, monitor.height)
}

/// Whether the user has already allowed this program to take screenshots.
pub fn has_permission() -> bool {
    remembered_answer() == Some(true)
}

/// What the user answered, if the portal has asked already.
fn remembered_answer() -> Option<bool> {
    let store = "org.freedesktop.impl.portal.PermissionStore";
    let path = "/org/freedesktop/impl/portal/PermissionStore";
    let body = &("screenshot", "screenshot", application_id());
    let reply = bus::call(
        &bus::session().ok()?,
        store,
        path,
        store,
        "GetPermission",
        body,
    )
    .ok()?;
    let answer: Vec<String> = reply.body().deserialize().ok()?;
    match answer.first()?.as_str() {
        "yes" => Some(true),
        "no" => Some(false),
        // To ask each time is an answer too.
        _ => None,
    }
}

/// Takes a screenshot and throws it away, because that is what makes the portal ask.
pub fn request_permission() -> bool {
    screenshot().is_ok()
}

/// What the portal calls this program: the name of the menu entry that started it, which the
/// desktop writes in the name of its control group. Without one it is empty.
fn application_id() -> String {
    std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|groups| application_in(&groups))
        .unwrap_or_default()
}

/// Finds the application in names such as `app-gnome-org.example.App-1234.scope` and
/// `app-org.example.App@random.service`.
fn application_in(groups: &str) -> Option<String> {
    let unit = groups.trim().rsplit('/').next()?;
    let name = if let Some(name) = unit.strip_suffix(".scope") {
        name.strip_prefix("app-")?.rsplit_once('-')?.0
    } else {
        let name = unit.strip_suffix(".service")?.strip_prefix("app-")?;
        name.split_once('@').map_or(name, |(name, _)| name)
    };
    // What started it may come first, as in `gnome-org.example.App`.
    let name = name.split_once('-').map_or(name, |(_, name)| name);

    // Characters that a unit cannot have are written as in `\x2d`.
    let mut parts = name.split("\\x");
    let mut id = parts.next()?.to_owned();
    for part in parts {
        let code = u8::from_str_radix(part.get(..2)?, 16).ok()?;
        id.push(code as char);
        id.push_str(&part[2..]);
    }
    Some(id)
}

/// The name of the main monitor. Wayland does not say, but GNOME does.
pub fn primary_monitor() -> Option<String> {
    type Name = (String, String, String, String);
    type Details = HashMap<String, OwnedVariant>;
    type Mode = (String, i32, i32, f64, f64, Vec<f64>, Details);
    type Screen = (Name, Vec<Mode>, Details);
    type Place = (i32, i32, f64, u32, bool, Vec<Name>, Details);

    let service = "org.gnome.Mutter.DisplayConfig";
    let path = "/org/gnome/Mutter/DisplayConfig";
    let reply = bus::call(
        &bus::session().ok()?,
        service,
        path,
        service,
        "GetCurrentState",
        &(),
    )
    .ok()?;
    let body = reply.body();
    let (_, _, places, _): (u32, Vec<Screen>, Vec<Place>, Details) = body.deserialize().ok()?;
    places
        .into_iter()
        .find(|place| place.4)
        .and_then(|place| place.5.into_iter().next())
        .map(|screen| screen.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_path_of_a_file() {
        let path = |uri| path_of(uri).map(|path| path.to_string_lossy().into_owned());
        assert_eq!(
            path("file:///home/ana/Im%C3%A1genes/a%20b.png"),
            Some("/home/ana/Imágenes/a b.png".to_owned())
        );
        assert_eq!(path("file://localhost/a"), Some("/a".to_owned()));
        assert_eq!(path("https://example.org/a"), None);
        assert_eq!(path("file:///a%2"), None);
    }

    #[test]
    fn finds_the_application_in_a_control_group() {
        let base = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/";
        let id = |unit: &str| application_in(&format!("{base}{unit}\n"));
        assert_eq!(
            id("app-gnome-org.example.App-1234.scope"),
            Some("org.example.App".to_owned())
        );
        assert_eq!(
            id("app-gnome-my\\x2dapp-1234.scope"),
            Some("my-app".to_owned())
        );
        assert_eq!(
            id("app-org.example.App@0f3a.service"),
            Some("org.example.App".to_owned())
        );
        assert_eq!(id("vte-spawn-1234.scope"), None);
    }

    #[test]
    fn cuts_monitors_with_different_scales() {
        let monitor = |x: i32, width: u32, height: u32, scale_factor: f32| Monitor {
            id: 0,
            name: String::new(),
            x,
            y: 0,
            width,
            height,
            scale_factor,
            is_primary: false,
            screens: 1,
        };
        // One of 40x20 at 200 %, to the left of one of 10x10 at 100 %. They take 30x10 on the
        // desktop, and the image has twice that.
        let everything = [monitor(0, 40, 20, 2.0), monitor(20, 10, 10, 1.0)];
        let data = (0..20)
            .flat_map(|_| (0..60).flat_map(|x| [if x < 40 { 200 } else { 50 }, 0, 0, 255]))
            .collect();
        let desktop = Frame::from_rgba(60, 20, data).unwrap();
        for (monitor, red) in everything.iter().zip([200, 50]) {
            let part = cut_out(&desktop, monitor, &everything).unwrap();
            assert_eq!((part.width, part.height), (monitor.width, monitor.height));
            assert!(part.data.as_chunks::<4>().0.iter().all(|p| p[0] == red));
        }
    }

    #[test]
    fn reads_the_image_that_it_writes() {
        let frame = Frame::from_rgba(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255]).unwrap();
        assert_eq!(decode(&frame.encode_png().unwrap()).unwrap(), frame);
        assert!(decode(b"not an image").is_err());
    }
}
