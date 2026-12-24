//! JPEG encoding on several threads.
//!
//! A JPEG may have restart markers, after which nothing depends on what came before. So the image
//! is cut into horizontal strips, each is encoded apart as an image of its own, and their data is
//! joined with those markers in between. The result is an ordinary baseline JPEG, with the same
//! pixels as if it had been encoded in one go.

use std::thread;

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

use super::{Frame, parallel};
use crate::{Error, Result};

/// More threads than this gain little, and the rest of the machine has work to do too.
const MOST_THREADS: usize = 8;
/// A strip with fewer pixels than this is not worth a thread.
const FEWEST_PIXELS: usize = 200_000;

const START_OF_FRAME: u8 = 0xC0;
const START_OF_SCAN: u8 = 0xDA;
const RESTART_INTERVAL: u8 = 0xDD;
const FIRST_RESTART: u8 = 0xD0;
const END_OF_IMAGE: [u8; 2] = [0xFF, 0xD9];

/// Encodes `frame`. `quality` goes from 1 to 100.
pub fn encode(frame: &Frame, quality: u8) -> Result<Vec<u8>> {
    let pixels = frame.width as usize * frame.height as usize;
    let threads = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MOST_THREADS)
        .min(pixels / FEWEST_PIXELS);
    encode_in(frame, quality, threads.max(1))
}

/// Encodes `frame` in about as many strips as `wanted`.
fn encode_in(frame: &Frame, quality: u8, wanted: usize) -> Result<Vec<u8>> {
    let (Ok(width), Ok(height)) = (u16::try_from(frame.width), u16::try_from(frame.height)) else {
        return Err(Error::Invalid(format!(
            "a JPEG holds at most 65535 pixels per side, and the frame is {}x{}",
            frame.width, frame.height
        )));
    };
    // Below this quality, blocks of four pixels share a color, which nobody notices.
    let (sampling, block) = if quality < 90 {
        (SamplingFactor::F_2_2, 16)
    } else {
        (SamplingFactor::F_1_1, 8)
    };

    // A strip has whole rows of blocks, and at most as many blocks as a restart interval holds.
    let blocks_per_row = usize::from(width).div_ceil(block);
    let rows = usize::from(height)
        .div_ceil(block)
        .div_ceil(wanted)
        .min(usize::from(u16::MAX) / blocks_per_row);
    let row_bytes = usize::from(width) * 4;
    let strips: Vec<&[u8]> = frame.data.chunks(rows * block * row_bytes).collect();
    let encoded = parallel::each(&strips, |strip| {
        let mut bytes = Vec::with_capacity(strip.len() / 8);
        let mut encoder = Encoder::new(&mut bytes, quality);
        encoder.set_sampling_factor(sampling);
        let strip_height = (strip.len() / row_bytes) as u16;
        encoder
            .encode(strip, width, strip_height, ColorType::Rgba)
            .map_err(Error::other)?;
        Ok(bytes)
    });
    let mut encoded = encoded.into_iter().collect::<Result<Vec<_>>>()?;
    if encoded.len() == 1 {
        return Ok(encoded.remove(0));
    }
    join(&encoded, height, (rows * blocks_per_row) as u16)
        .ok_or_else(|| Error::Other("the JPEG encoder gave an unexpected file".into()))
}

/// Joins strips of `interval` blocks into one image of `height` rows of pixels. All have the same
/// tables, because they depend only on the quality.
fn join(strips: &[Vec<u8>], height: u16, interval: u16) -> Option<Vec<u8>> {
    let first = strips.first()?;
    let (frame, _) = segment(first, START_OF_FRAME)?;
    let (scan, _) = segment(first, START_OF_SCAN)?;

    let mut image = Vec::with_capacity(strips.iter().map(Vec::len).sum());
    image.extend_from_slice(&first[..scan]);
    // The height comes after the marker, the length of the segment and the bits per color.
    image
        .get_mut(frame + 5..frame + 7)?
        .copy_from_slice(&height.to_be_bytes());
    image.extend_from_slice(&[0xFF, RESTART_INTERVAL, 0, 4]);
    image.extend_from_slice(&interval.to_be_bytes());

    for (index, strip) in strips.iter().enumerate() {
        let (start, data) = segment(strip, START_OF_SCAN)?;
        if index == 0 {
            image.extend_from_slice(&strip[start..data]);
        } else {
            image.extend_from_slice(&[0xFF, FIRST_RESTART + ((index - 1) % 8) as u8]);
        }
        image.extend_from_slice(strip.get(data..)?.strip_suffix(&END_OF_IMAGE)?);
    }
    image.extend_from_slice(&END_OF_IMAGE);
    Some(image)
}

/// Where the segment with `marker` starts, and where what follows it does.
fn segment(jpeg: &[u8], marker: u8) -> Option<(usize, usize)> {
    // The marker that starts the file has no length.
    let mut start = 2;
    loop {
        let &[0xFF, found, high, low] = jpeg.get(start..start + 4)? else {
            return None;
        };
        let end = start + 2 + usize::from(u16::from_be_bytes([high, low]));
        if found == marker {
            return Some((start, end));
        }
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something with edges, colors and noise, so that every strip is different.
    fn picture(width: u32, height: u32) -> Frame {
        let mut noise = 1u32;
        let data = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let edge = if (x / 7 + y / 5) % 2 == 0 { 200 } else { 30 };
                [edge, (x + y) as u8, (noise >> 24) as u8, 255]
            })
            .collect();
        Frame::from_rgba(width, height, data).unwrap()
    }

    fn decode(jpeg: &[u8]) -> ((usize, usize), Vec<u8>) {
        let source = zune_jpeg::zune_core::bytestream::ZCursor::new(jpeg);
        let mut decoder = zune_jpeg::JpegDecoder::new(source);
        let pixels = decoder.decode().unwrap();
        (decoder.dimensions().unwrap(), pixels)
    }

    #[test]
    fn strips_give_the_same_pixels() {
        // Sizes that are a whole number of blocks, and sizes that are not.
        for (width, height) in [(64, 160), (61, 157), (16, 17), (1, 40)] {
            let frame = picture(width, height);
            for quality in [40, 85, 95] {
                let whole = decode(&encode_in(&frame, quality, 1).unwrap());
                assert_eq!(whole.0, (width as usize, height as usize));
                for strips in [2, 3, 8, 12, 100] {
                    let joined = encode_in(&frame, quality, strips).unwrap();
                    assert!(decode(&joined) == whole, "{width}x{height} in {strips}");
                }
            }
        }
    }

    #[test]
    fn an_interval_never_has_too_many_blocks() {
        // At this quality, one strip would have more than 65535 blocks.
        let frame = picture(8000, 640);
        let jpeg = encode_in(&frame, 95, 1).unwrap();
        assert_eq!(decode(&jpeg).0, (8000, 640));
        assert!(segment(&jpeg, RESTART_INTERVAL).is_some());
        assert!(
            segment(
                &encode_in(&picture(80, 64), 95, 1).unwrap(),
                RESTART_INTERVAL
            )
            .is_none()
        );
    }

    #[test]
    fn refuses_what_does_not_fit() {
        let frame = Frame::from_rgba(70_000, 1, vec![0; 280_000]).unwrap();
        assert!(matches!(encode(&frame, 85), Err(Error::Invalid(_))));
    }
}
