//! Screenshots of every monitor, and what is usually done with them next: scale them down,
//! join them and encode them.
//!
//! All of it happens in memory and in native code. No screenshot tool is started and deskwing
//! writes no temporary file.
//!
//! ```no_run
//! use deskwing::capture;
//!
//! # fn main() -> deskwing::Result<()> {
//! // One image of the whole desktop, at most 1920 pixels wide, as a JPEG.
//! let frames = capture::capture_all()?;
//! let jpeg = capture::stitch(&frames)?.fit_width(1920)?.encode_jpeg(85)?;
//! std::fs::write("desktop.jpg", jpeg).unwrap();
//! # Ok(())
//! # }
//! ```
//!
//! # Platform notes
//!
//! - **macOS** needs the Screen Recording permission.
//! - **Linux**, in a Wayland session: Sway, Hyprland, COSMIC and others give their pixels to any
//!   application. On GNOME and KDE Plasma the desktop asks the user, and takes one screenshot of
//!   everything, so [`capture_all`] is faster than capturing monitor by monitor. Positions are in
//!   the units of the desktop, which are larger than a pixel on a scaled monitor.

#[cfg(windows)]
mod duplication;
mod jpeg;
mod parallel;
mod recorder;

use fast_image_resize as fir;

pub use recorder::{Fingerprint, Recorder};

use crate::{Error, Result};

#[cfg(windows)]
#[path = "win.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(all(target_os = "linux", feature = "wayland"))]
mod portal;
#[cfg(all(target_os = "linux", feature = "wayland"))]
mod wayland;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod platform {
    use super::{Frame, Monitor};
    use crate::{Error, Result};

    pub fn monitors() -> Result<Vec<Monitor>> {
        Err(Error::Unsupported(
            "screen capture on this operating system",
        ))
    }

    pub fn capture(_: &Monitor) -> Result<Frame> {
        Err(Error::Unsupported(
            "screen capture on this operating system",
        ))
    }
}

/// A part of the desktop, and the screens that show it.
///
/// Screens that mirror each other show the same part, so they are one monitor with more than one
/// in [`Monitor::screens`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Monitor {
    /// The position of the monitor in [`monitors`], left to right. It is not stable when
    /// monitors are plugged in or out.
    pub id: u32,
    /// The name the system gives it, such as `\\.\DISPLAY1` or `DP-1`.
    pub name: String,
    /// Distance from the left edge of the desktop, in pixels.
    pub x: i32,
    /// Distance from the top edge of the desktop, in pixels.
    pub y: i32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// How much the system scales the interface on this monitor: 1.0 at 100 %, 1.5 at 150 %.
    pub scale_factor: f32,
    /// Whether this is the main monitor. No monitor is, on Wayland desktops that have none.
    pub is_primary: bool,
    /// How many physical screens show it: 1, or more when they are duplicated.
    pub screens: u32,
}

impl Monitor {
    /// Whether more than one screen shows the same, as in the "duplicate" mode of Windows or
    /// when a Mac mirrors its display.
    pub fn is_mirrored(&self) -> bool {
        self.screens > 1
    }

    /// Takes a screenshot of this monitor.
    pub fn capture(&self) -> Result<Frame> {
        platform::capture(self)
    }
}

/// Lists the monitors, left to right and then top to bottom.
pub fn monitors() -> Result<Vec<Monitor>> {
    let mut monitors = join_mirrors(platform::monitors()?);
    monitors.sort_by_key(|monitor| (monitor.x, monitor.y));
    for (index, monitor) in monitors.iter_mut().enumerate() {
        monitor.id = index as u32;
    }
    Ok(monitors)
}

/// Joins the monitors that show exactly the same part of the desktop. Some systems list each
/// screen of a mirrored desktop on its own.
fn join_mirrors(listed: Vec<Monitor>) -> Vec<Monitor> {
    let mut joined: Vec<Monitor> = Vec::with_capacity(listed.len());
    for monitor in listed {
        let area = |m: &Monitor| (m.x, m.y, m.width, m.height);
        match joined
            .iter_mut()
            .find(|other| area(other) == area(&monitor))
        {
            Some(other) => {
                other.screens += monitor.screens;
                other.is_primary |= monitor.is_primary;
            }
            None => joined.push(monitor),
        }
    }
    joined
}

/// Whether the system lets this program see the screen without asking the user. macOS asks, and
/// so do GNOME and KDE Plasma in a Wayland session; elsewhere the answer is always `true`.
///
/// Without the permission, macOS does not fail: it gives screenshots with only the wallpaper and
/// this program's own windows, and leaves out the titles of other applications' windows. A program
/// that is running does not notice that the user has granted the permission: this returns `false`
/// until the program starts again. A child process that starts after that does notice.
pub fn has_permission() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return platform::has_permission();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    true
}

/// Asks the user for the permission to see the screen, and returns whether it is granted.
///
/// macOS shows its question once. After that, only the user can change the answer, in the
/// system settings, and the program has to start again to notice.
///
/// In a Wayland session on GNOME or KDE Plasma this waits until the user answers, so do not call
/// it from a thread that draws. The desktop remembers the answer when the program was started
/// from a menu entry (`.desktop` file). If not, the answer counts for every program without one. A
/// user who refuses is not asked again: only they can change it, in the settings of the desktop.
/// From then on this returns `false` at once, and screenshots fail with
/// [`Error::PermissionDenied`].
pub fn request_permission() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return platform::request_permission();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    true
}

/// Takes a screenshot of every monitor, in the order of [`monitors`].
pub fn capture_all() -> Result<Vec<Frame>> {
    capture_each(Ok)
}

/// Takes a screenshot of every monitor, each scaled down so that it is at most `max_width` wide.
///
/// It gives the same as [`Frame::fit_width`] on each frame of [`capture_all`], sooner, because
/// each monitor has a thread of its own for both things.
pub fn capture_all_fitting(max_width: u32) -> Result<Vec<Frame>> {
    capture_each(|frame| frame.fit_width(max_width))
}

/// Takes a screenshot of every monitor, each scaled down so that it fits in `max_width` by
/// `max_height`. It gives the same as [`Frame::fit`] on each frame of [`capture_all`], sooner.
pub fn capture_all_within(max_width: u32, max_height: u32) -> Result<Vec<Frame>> {
    capture_each(|frame| frame.fit(max_width, max_height))
}

/// Takes a screenshot of every monitor and does `finish` with it, all at the same time.
fn capture_each<T: Send>(finish: impl Fn(Frame) -> Result<T> + Sync) -> Result<Vec<T>> {
    let monitors = monitors()?;
    // On some desktops of Linux one screenshot has every monitor.
    #[cfg(target_os = "linux")]
    return parallel::each_owned(platform::capture_all(&monitors)?, finish)
        .into_iter()
        .collect();
    #[cfg(not(target_os = "linux"))]
    parallel::each(&monitors, |monitor| monitor.capture().and_then(&finish))
        .into_iter()
        .collect()
}

/// An image in memory: rows of pixels, top to bottom, four bytes per pixel (red, green, blue
/// and alpha).
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Frame {
    /// Wraps RGBA pixels. `data` must hold exactly `width * height * 4` bytes.
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Result<Self> {
        let expected = width as usize * height as usize * 4;
        if width == 0 || height == 0 || data.len() != expected {
            return Err(Error::Invalid(format!(
                "a {width}x{height} frame needs {expected} bytes, got {}",
                data.len()
            )));
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The RGBA pixels.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Gives up the frame and returns its RGBA pixels.
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// Returns a copy of the frame scaled to `width` by `height`.
    pub fn resize(&self, width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(Error::Invalid(
                "a frame cannot be resized to nothing".into(),
            ));
        }
        let source =
            fir::images::ImageRef::new(self.width, self.height, &self.data, fir::PixelType::U8x4)
                .map_err(Error::other)?;
        let mut target = fir::images::Image::new(width, height, fir::PixelType::U8x4);
        // Screenshots are opaque, so there is no alpha to weigh the colors by.
        let options = fir::ResizeOptions::new()
            .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Hamming))
            .use_alpha(false);
        fir::Resizer::new()
            .resize(&source, &mut target, &options)
            .map_err(Error::other)?;
        Ok(Self {
            width,
            height,
            data: target.into_vec(),
        })
    }

    /// Scales the frame down so that it is at most `max_width` wide, keeping its proportions.
    /// A frame that already fits is returned as it is.
    pub fn fit_width(self, max_width: u32) -> Result<Self> {
        if max_width == 0 {
            return Err(Error::Invalid("the maximum width cannot be zero".into()));
        }
        if self.width <= max_width {
            return Ok(self);
        }
        let height = (self.height as u64 * max_width as u64).div_ceil(self.width as u64);
        self.resize(max_width, (height as u32).max(1))
    }

    /// Scales the frame down so that it fits in `max_width` by `max_height`, keeping its
    /// proportions. A frame that already fits is returned as it is.
    ///
    /// It keeps the screenshot of a monitor that stands upright from being much larger than those
    /// of the others.
    pub fn fit(self, max_width: u32, max_height: u32) -> Result<Self> {
        if max_height == 0 {
            return Err(Error::Invalid("the maximum height cannot be zero".into()));
        }
        // The widest that it can be for its height to fit.
        let width = (self.width as u64 * max_height as u64).div_ceil(self.height as u64);
        let width = if self.height > max_height {
            max_width.min((width as u32).max(1))
        } else {
            max_width
        };
        let fits = self.fit_width(width)?;
        if fits.height <= max_height {
            return Ok(fits);
        }
        // Rounding up may have left one row too many.
        let width = fits.width;
        fits.resize(width, max_height)
    }

    /// Encodes the frame as a JPEG. `quality` goes from 1 (smallest) to 100 (best). A large frame
    /// is encoded on up to eight threads.
    pub fn encode_jpeg(&self, quality: u8) -> Result<Vec<u8>> {
        jpeg::encode(self, quality.clamp(1, 100))
    }

    /// Encodes the frame as a PNG, favoring speed over size.
    pub fn encode_png(&self) -> Result<Vec<u8>> {
        self.encode_png_with(png::Compression::Fast)
    }

    /// Encodes the frame as a PNG, favoring size over speed. It takes about ten times longer than
    /// [`Frame::encode_png`], and saves about a third.
    pub fn encode_small_png(&self) -> Result<Vec<u8>> {
        self.encode_png_with(png::Compression::Balanced)
    }

    fn encode_png_with(&self, compression: png::Compression) -> Result<Vec<u8>> {
        let pixels = self.data.as_chunks::<4>().0;
        // Screenshots are opaque, and saying so in every pixel would take space.
        let opaque = pixels.iter().all(|pixel| pixel[3] == 255);

        let mut bytes = Vec::with_capacity(self.data.len() / 4);
        let mut encoder = png::Encoder::new(&mut bytes, self.width, self.height);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(compression);
        encoder.set_color(match opaque {
            true => png::ColorType::Rgb,
            false => png::ColorType::Rgba,
        });
        let mut writer = encoder.write_header().map_err(Error::other)?;
        if opaque {
            let colors: Vec<u8> = pixels
                .iter()
                .flat_map(|&[red, green, blue, _]| [red, green, blue])
                .collect();
            writer.write_image_data(&colors).map_err(Error::other)?;
        } else {
            writer.write_image_data(&self.data).map_err(Error::other)?;
        }
        writer.finish().map_err(Error::other)?;
        Ok(bytes)
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

/// Joins frames side by side, left to right, aligned at the top. Shorter frames are padded
/// with black below.
pub fn stitch(frames: &[Frame]) -> Result<Frame> {
    let [first, rest @ ..] = frames else {
        return Err(Error::Invalid("there are no frames to join".into()));
    };
    if rest.is_empty() {
        return Ok(first.clone());
    }

    let width: u32 = frames.iter().map(|frame| frame.width).sum();
    let height = frames.iter().map(|frame| frame.height).max().unwrap_or(0);
    let row_bytes = width as usize * 4;

    // Opaque black, so that the padding looks the same in JPEG and in PNG.
    let mut data = vec![0u8; row_bytes * height as usize];
    data.as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|pixel| pixel[3] = 255);

    let mut offset = 0usize;
    for frame in frames {
        let frame_row = frame.width as usize * 4;
        for (row, pixels) in frame.data.chunks_exact(frame_row).enumerate() {
            let start = row * row_bytes + offset;
            data[start..start + frame_row].copy_from_slice(pixels);
        }
        offset += frame_row;
    }
    Frame::from_rgba(width, height, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, color: [u8; 4]) -> Frame {
        let data = color.repeat(width as usize * height as usize);
        Frame::from_rgba(width, height, data).unwrap()
    }

    fn pixel(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
        let start = (y as usize * frame.width() as usize + x as usize) * 4;
        frame.data()[start..start + 4].try_into().unwrap()
    }

    #[test]
    fn joins_screens_that_show_the_same() {
        let screen = |x: i32, width: u32, is_primary: bool| Monitor {
            id: 0,
            name: format!("{x}-{is_primary}"),
            x,
            y: 0,
            width,
            height: 1080,
            scale_factor: 1.0,
            is_primary,
            screens: 1,
        };
        let joined = join_mirrors(vec![
            screen(0, 1920, false),
            screen(1920, 1280, false),
            screen(0, 1920, true),
        ]);
        assert_eq!(joined.len(), 2);
        assert_eq!((joined[0].screens, joined[1].screens), (2, 1));
        assert!(joined[0].is_mirrored() && joined[0].is_primary);
        assert!(!joined[1].is_mirrored());
    }

    #[test]
    fn asking_about_the_permission_does_not_ask_the_user() {
        assert!(has_permission() || cfg!(not(windows)));
    }

    #[test]
    fn refuses_pixels_of_the_wrong_size() {
        assert!(Frame::from_rgba(2, 2, vec![0; 15]).is_err());
        assert!(Frame::from_rgba(0, 2, vec![]).is_err());
        assert!(Frame::from_rgba(2, 2, vec![0; 16]).is_ok());
    }

    #[test]
    fn joins_frames_left_to_right() {
        let red = solid(2, 3, [255, 0, 0, 255]);
        let blue = solid(3, 2, [0, 0, 255, 255]);
        let joined = stitch(&[red, blue]).unwrap();

        assert_eq!((joined.width(), joined.height()), (5, 3));
        assert_eq!(pixel(&joined, 1, 2), [255, 0, 0, 255]);
        assert_eq!(pixel(&joined, 2, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&joined, 4, 1), [0, 0, 255, 255]);
        assert_eq!(
            pixel(&joined, 4, 2),
            [0, 0, 0, 255],
            "padding below the shorter frame"
        );
        assert!(stitch(&[]).is_err());
    }

    #[test]
    fn scales_down_keeping_proportions() {
        let frame = solid(400, 200, [10, 200, 30, 255]);
        let small = frame.clone().fit_width(100).unwrap();
        assert_eq!((small.width(), small.height()), (100, 50));
        assert_eq!(pixel(&small, 50, 25), [10, 200, 30, 255]);

        for (width, height, expected) in [
            (100, 100, (100, 50)),
            (100, 20, (40, 20)),
            (1000, 1000, (400, 200)),
            (u32::MAX, 77, (154, 77)),
            (33, 16, (32, 16)),
        ] {
            let fits = frame.clone().fit(width, height).unwrap();
            assert_eq!((fits.width(), fits.height()), expected);
        }
        let upright = solid(1080, 1920, [1, 2, 3, 255]).fit(1280, 720).unwrap();
        assert_eq!((upright.width(), upright.height()), (405, 720));
        assert!(frame.clone().fit(10, 0).is_err() && frame.clone().fit(0, 10).is_err());

        let same = frame.clone().fit_width(400).unwrap();
        assert_eq!(same, frame);
        assert!(frame.resize(0, 10).is_err());
    }

    #[test]
    fn encodes_jpeg_and_png() {
        let frame = solid(64, 48, [200, 100, 50, 255]);
        let jpeg = frame.encode_jpeg(85).unwrap();
        assert_eq!(&jpeg[..3], [0xFF, 0xD8, 0xFF]);
        let png = frame.encode_png().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn a_png_keeps_every_pixel() {
        let decode = |bytes: Vec<u8>| {
            let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
                .read_info()
                .unwrap();
            let mut data = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut data).unwrap();
            data.truncate(info.buffer_size());
            (info.color_type, data)
        };
        let colors: Vec<u8> = (0..30 * 20)
            .flat_map(|i| [i as u8, (i / 7) as u8, 9])
            .collect();
        let with_alpha = |alpha: u8| -> Vec<u8> {
            let pixels = colors.as_chunks::<3>().0;
            pixels
                .iter()
                .flat_map(|c| [c[0], c[1], c[2], alpha])
                .collect()
        };
        let opaque = Frame::from_rgba(30, 20, with_alpha(255)).unwrap();
        for bytes in [opaque.encode_png(), opaque.encode_small_png()] {
            assert_eq!(
                decode(bytes.unwrap()),
                (png::ColorType::Rgb, colors.clone())
            );
        }
        let clear = Frame::from_rgba(30, 20, with_alpha(100)).unwrap();
        let expected = (png::ColorType::Rgba, with_alpha(100));
        assert_eq!(decode(clear.encode_small_png().unwrap()), expected);
    }

    #[test]
    fn captures_each_monitor_at_its_size() {
        if crate::tests::expect_no_desktop(monitors()) {
            return;
        }
        let monitors = match monitors() {
            Ok(monitors) => monitors,
            // A build machine may have no screen, or no permission to look at it.
            Err(_) if std::env::var_os("CI").is_some() => return,
            Err(error) => panic!("{error}"),
        };
        for monitor in monitors {
            assert!(monitor.screens >= 1);
            // On some desktops a screenshot would ask whoever runs the tests.
            if cfg!(target_os = "linux") && !has_permission() {
                continue;
            }
            match monitor.capture() {
                Ok(frame) => {
                    assert_eq!(
                        (frame.width(), frame.height()),
                        (monitor.width, monitor.height)
                    );
                }
                Err(_) if std::env::var_os("CI").is_some() => {}
                Err(error) => panic!("{error}"),
            }
        }
    }
}
