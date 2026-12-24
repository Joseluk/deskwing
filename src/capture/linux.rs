//! Screen capture by reading the root window of the X server. A Wayland session has its own way.

use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder};

use super::{Frame, Monitor};
use crate::x11::{OrOther, connect, is_wayland};
use crate::{Error, Result};

#[cfg(feature = "wayland")]
use super::wayland;

/// What a session does without the `wayland` feature.
#[cfg(not(feature = "wayland"))]
mod wayland {
    use super::{Error, Frame, Monitor, Result};

    const ANSWER: Error = Error::Unsupported("deskwing was built without support for Wayland");

    pub fn monitors() -> Result<Vec<Monitor>> {
        Err(ANSWER)
    }

    pub fn capture(_: &Monitor) -> Result<Frame> {
        Err(ANSWER)
    }

    pub fn capture_all(_: &[Monitor]) -> Result<Vec<Frame>> {
        Err(ANSWER)
    }

    pub fn has_permission() -> bool {
        false
    }

    pub fn request_permission() -> bool {
        false
    }
}

/// Takes one screenshot of the whole desktop where that is all there is.
pub fn capture_all(monitors: &[Monitor]) -> Result<Vec<Frame>> {
    if is_wayland() {
        return wayland::capture_all(monitors);
    }
    monitors.iter().map(capture).collect()
}

pub fn has_permission() -> bool {
    !is_wayland() || wayland::has_permission()
}

pub fn request_permission() -> bool {
    !is_wayland() || wayland::request_permission()
}

pub fn monitors() -> Result<Vec<Monitor>> {
    if is_wayland() {
        return wayland::monitors();
    }
    let (conn, screen) = connect()?;
    let screen = &conn.setup().roots[screen];

    // RandR knows where each monitor is. Without it, the whole screen counts as one.
    let listed = conn
        .randr_get_monitors(screen.root, true)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.monitors)
        .unwrap_or_default();
    if listed.is_empty() {
        return Ok(vec![Monitor {
            id: 0,
            name: "screen".to_owned(),
            x: 0,
            y: 0,
            width: screen.width_in_pixels.into(),
            height: screen.height_in_pixels.into(),
            scale_factor: 1.0,
            is_primary: true,
            screens: 1,
        }]);
    }

    let names: Vec<_> = listed
        .iter()
        .map(|info| conn.get_atom_name(info.name).ok())
        .collect();
    Ok(listed
        .iter()
        .zip(names)
        .map(|(info, name)| Monitor {
            id: 0,
            name: name
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
                .unwrap_or_default(),
            x: info.x.into(),
            y: info.y.into(),
            width: info.width.into(),
            height: info.height.into(),
            // X11 has one scale for the whole desktop, which applications apply themselves.
            scale_factor: 1.0,
            is_primary: info.primary,
            screens: info.outputs.len().max(1) as u32,
        })
        .collect())
}

pub fn capture(monitor: &Monitor) -> Result<Frame> {
    if is_wayland() {
        return wayland::capture(monitor);
    }
    let (conn, screen) = connect()?;
    let setup = conn.setup();
    let screen = &setup.roots[screen];

    let (Ok(x), Ok(y), Ok(width), Ok(height)) = (
        i16::try_from(monitor.x),
        i16::try_from(monitor.y),
        u16::try_from(monitor.width),
        u16::try_from(monitor.height),
    ) else {
        return Err(Error::Invalid(
            "the monitor is outside what X11 can address".into(),
        ));
    };

    // Only the layout that every current X server uses is read: eight bits per color, with
    // red in the high byte.
    let usual_colors = screen
        .allowed_depths
        .iter()
        .flat_map(|depth| &depth.visuals)
        .find(|visual| visual.visual_id == screen.root_visual)
        .is_some_and(|visual| {
            (visual.red_mask, visual.green_mask, visual.blue_mask) == (0xFF0000, 0x00FF00, 0x0000FF)
        });
    if !usual_colors {
        return Err(Error::Unsupported(
            "the screen does not use 8-bit red, green and blue",
        ));
    }

    let image = conn
        .get_image(ImageFormat::Z_PIXMAP, screen.root, x, y, width, height, !0)
        .or_other()?
        .reply()
        .or_other()?;
    let bits_per_pixel = setup
        .pixmap_formats
        .iter()
        .find(|format| format.depth == image.depth)
        .map(|format| format.bits_per_pixel);
    if bits_per_pixel != Some(32) {
        return Err(Error::Unsupported(
            "the screen does not use 32 bits per pixel",
        ));
    }

    let mut data = image.data;
    data.truncate(monitor.width as usize * monitor.height as usize * 4);
    let (pixels, _) = data.as_chunks_mut::<4>();
    if setup.image_byte_order == ImageOrder::LSB_FIRST {
        // Blue, green, red and an unused byte.
        for pixel in pixels {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
    } else {
        // An unused byte, red, green and blue.
        for pixel in pixels {
            *pixel = [pixel[1], pixel[2], pixel[3], 255];
        }
    }
    Frame::from_rgba(monitor.width, monitor.height, data)
}
