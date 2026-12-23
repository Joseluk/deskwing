//! Screenshots of every monitor, and what is usually done with them next: scale them down,
//! join them and encode them.
//!
//! All of it happens in memory and in native code. No screenshot tool is started and no
//! temporary file is written.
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
//! - **Linux** needs an X11 session.

use fast_image_resize as fir;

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

/// A monitor that shows part of the desktop.
#[derive(Clone, Debug, PartialEq)]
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
    /// Whether this is the main monitor.
    pub is_primary: bool,
}

impl Monitor {
    /// Takes a screenshot of this monitor.
    pub fn capture(&self) -> Result<Frame> {
        platform::capture(self)
    }
}

/// Lists the monitors, left to right and then top to bottom.
pub fn monitors() -> Result<Vec<Monitor>> {
    let mut monitors = platform::monitors()?;
    monitors.sort_by_key(|monitor| (monitor.x, monitor.y));
    for (index, monitor) in monitors.iter_mut().enumerate() {
        monitor.id = index as u32;
    }
    Ok(monitors)
}

/// Takes a screenshot of every monitor, in the order of [`monitors`].
pub fn capture_all() -> Result<Vec<Frame>> {
    monitors()?.iter().map(Monitor::capture).collect()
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

    /// Encodes the frame as a JPEG. `quality` goes from 1 (smallest) to 100 (best).
    pub fn encode_jpeg(&self, quality: u8) -> Result<Vec<u8>> {
        let (Ok(width), Ok(height)) = (u16::try_from(self.width), u16::try_from(self.height))
        else {
            return Err(Error::Invalid(format!(
                "a JPEG holds at most 65535 pixels per side, and the frame is {}x{}",
                self.width, self.height
            )));
        };
        let mut bytes = Vec::with_capacity(self.data.len() / 8);
        jpeg_encoder::Encoder::new(&mut bytes, quality.clamp(1, 100))
            .encode(&self.data, width, height, jpeg_encoder::ColorType::Rgba)
            .map_err(Error::other)?;
        Ok(bytes)
    }

    /// Encodes the frame as a PNG, favoring speed over size.
    pub fn encode_png(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.data.len() / 4);
        let mut encoder = png::Encoder::new(&mut bytes, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(Error::other)?;
        writer.write_image_data(&self.data).map_err(Error::other)?;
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
    fn captures_each_monitor_at_its_size() {
        if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let monitors = match monitors() {
            Ok(monitors) => monitors,
            // A build machine may have no screen, or no permission to look at it.
            Err(_) if std::env::var_os("CI").is_some() => return,
            Err(error) => panic!("{error}"),
        };
        for monitor in monitors {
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
