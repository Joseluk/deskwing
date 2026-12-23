//! Screen capture through Core Graphics.
//!
//! ScreenCaptureKit is the newer way, but linking it keeps a program from starting on
//! macOS 11. These calls are deprecated and still work on current versions.

use core_graphics::access::ScreenCaptureAccess;
use core_graphics::display::{CGDisplay, CGDisplayMirrorsDisplay};
use core_graphics::window::{
    create_image, kCGNullWindowID, kCGWindowImageDefault, kCGWindowListOptionAll,
};

use super::{Frame, Monitor};
use crate::{Error, Result};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetOnlineDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
}

pub fn has_permission() -> bool {
    ScreenCaptureAccess.preflight()
}

pub fn request_permission() -> bool {
    ScreenCaptureAccess.request()
}

/// The display that `id` mirrors, if it does.
fn mirrored_by(id: u32) -> Option<u32> {
    // SAFETY: the call accepts any identifier, and answers 0 for a display that mirrors none.
    Some(unsafe { CGDisplayMirrorsDisplay(id) }).filter(|&source| source != 0)
}

/// How many screens show what `id` shows, itself included. Unlike the active displays, the
/// connected ones include those that only mirror another.
fn screens_of(id: u32) -> u32 {
    let mut connected = [0u32; 32];
    let mut count = 0;
    // SAFETY: the system writes at most as many displays as the array holds.
    let status = unsafe { CGGetOnlineDisplayList(32, connected.as_mut_ptr(), &mut count) };
    if status != 0 {
        return 1;
    }
    let mirrors = connected
        .iter()
        .take(count as usize)
        .filter(|&&other| other != id && mirrored_by(other) == Some(id));
    1 + mirrors.count() as u32
}

pub fn monitors() -> Result<Vec<Monitor>> {
    let displays = CGDisplay::active_displays()
        .map_err(|code| Error::Other(format!("list the monitors: Core Graphics error {code}")))?;
    Ok(displays
        .into_iter()
        .filter(|&id| mirrored_by(id).is_none())
        .map(describe)
        .collect())
}

fn name_of(id: u32) -> String {
    format!("Display {id}")
}

fn describe(id: u32) -> Monitor {
    let display = CGDisplay::new(id);
    let bounds = display.bounds();
    // The system gives sizes in points. A capture has one pixel per point times the scale.
    let scale_factor = display
        .display_mode()
        .filter(|mode| mode.width() > 0)
        .map_or(1.0, |mode| mode.pixel_width() as f64 / mode.width() as f64);
    Monitor {
        id: 0,
        name: name_of(id),
        x: bounds.origin.x.round() as i32,
        y: bounds.origin.y.round() as i32,
        width: (bounds.size.width * scale_factor).round() as u32,
        height: (bounds.size.height * scale_factor).round() as u32,
        scale_factor: scale_factor as f32,
        is_primary: display.is_main(),
        screens: screens_of(id),
    }
}

pub fn capture(monitor: &Monitor) -> Result<Frame> {
    let id = CGDisplay::active_displays()
        .unwrap_or_default()
        .into_iter()
        .find(|&id| name_of(id) == monitor.name)
        .ok_or_else(|| Error::Other("the monitor is no longer connected".into()))?;

    let image = create_image(
        CGDisplay::new(id).bounds(),
        kCGWindowListOptionAll,
        kCGNullWindowID,
        kCGWindowImageDefault,
    )
    .ok_or(Error::PermissionDenied(
        "macOS gave no image of the screen; grant Screen Recording",
    ))?;

    let (width, height, stride) = (image.width(), image.height(), image.bytes_per_row());
    if width == 0 || height == 0 || image.bits_per_pixel() != 32 || stride < width * 4 {
        return Err(Error::Unsupported(
            "the screen does not use 32 bits per pixel",
        ));
    }
    frame_from_bgra(image.data().bytes(), width, height, stride)
}

fn frame_from_bgra(source: &[u8], width: usize, height: usize, stride: usize) -> Result<Frame> {
    let mut data = Vec::with_capacity(width * height * 4);
    // Rows can end in padding.
    for row in source.chunks(stride).take(height) {
        let row = row
            .get(..width * 4)
            .ok_or_else(|| Error::Other("the image of the screen is incomplete".into()))?;
        // Blue, green, red and an unused byte.
        for &[blue, green, red, _] in row.as_chunks::<4>().0 {
            data.extend_from_slice(&[red, green, blue, 255]);
        }
    }
    Frame::from_rgba(width as u32, height as u32, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_padded_rows_to_opaque_rgba() {
        let pixels = [
            1, 2, 3, 0, 4, 5, 6, 42, 99, 99, 99, 99, 7, 8, 9, 0, 10, 11, 12, 0, 99, 99, 99, 99,
        ];
        let frame = frame_from_bgra(&pixels, 2, 2, 12).unwrap();
        assert_eq!(
            frame.data(),
            &[3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]
        );
    }

    #[test]
    fn rejects_missing_or_partial_rows() {
        assert!(frame_from_bgra(&[0; 12], 2, 2, 12).is_err());
        assert!(frame_from_bgra(&[0; 19], 2, 2, 12).is_err());
    }
}
