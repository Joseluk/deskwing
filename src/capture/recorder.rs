//! Screenshots only when the screen changed.

use super::{Frame, capture_each, parallel};
use crate::{Error, Result};

/// The side of the squares that a frame is compared in, in pixels.
const TILE: usize = 32;

/// What a frame looked like, in 8 bytes for every 32 by 32 pixels.
///
/// It tells how much of the screen changed between two frames without keeping the first one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    width: u32,
    height: u32,
    tiles: Vec<u64>,
}

impl Fingerprint {
    /// How much of the frame is different from what it was in `earlier`, from 0 (nothing) to 1
    /// (everything). A square of 32 by 32 pixels counts as changed when any of its pixels did.
    /// Frames of different sizes are different in everything.
    pub fn changed_since(&self, earlier: &Self) -> f64 {
        if (self.width, self.height) != (earlier.width, earlier.height) {
            return 1.0;
        }
        self.count_changes(earlier) as f64 / self.tiles.len() as f64
    }

    fn count_changes(&self, earlier: &Self) -> usize {
        let tiles = self.tiles.iter().zip(&earlier.tiles);
        tiles.filter(|(now, before)| now != before).count()
    }
}

impl Frame {
    /// Summarizes the frame, to compare it later with another.
    pub fn fingerprint(&self) -> Fingerprint {
        let row_bytes = self.width as usize * 4;
        let columns = (self.width as usize).div_ceil(TILE);
        let mut tiles = Vec::with_capacity(columns * (self.height as usize).div_ceil(TILE));
        for rows in self.data.chunks(row_bytes * TILE) {
            let start = tiles.len();
            tiles.resize(start + columns, 0);
            for row in rows.chunks_exact(row_bytes) {
                for (tile, bytes) in tiles[start..].iter_mut().zip(row.chunks(TILE * 4)) {
                    *tile = mix(*tile, bytes);
                }
            }
        }
        Fingerprint {
            width: self.width,
            height: self.height,
            tiles,
        }
    }
}

/// Adds pixels to a hash. Any change of one pair of pixels gives another result for sure, and any
/// other change does so except by a chance of one in 2^64.
fn mix(hash: u64, bytes: &[u8]) -> u64 {
    // Odd, so that multiplying by it loses nothing.
    const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;
    let (pairs, rest) = bytes.as_chunks::<8>();
    let hash = pairs.iter().fold(hash, |hash, pair| {
        (hash.rotate_left(5) ^ u64::from_ne_bytes(*pair)).wrapping_mul(FACTOR)
    });
    // One pixel is left over when the width is odd.
    rest.as_chunks::<4>().0.iter().fold(hash, |hash, pixel| {
        (hash.rotate_left(5) ^ u64::from(u32::from_ne_bytes(*pixel))).wrapping_mul(FACTOR)
    })
}

/// Takes screenshots of the whole desktop, and leaves out those that show nothing new.
///
/// ```no_run
/// use deskwing::capture::{self, Recorder};
///
/// # fn main() -> deskwing::Result<()> {
/// // On a 1920x1080 screen this is 10 squares of 32 by 32 pixels. A clock covers fewer.
/// let mut recorder = Recorder::new(0.005)?;
/// loop {
///     if let Some(frames) = recorder.next_change()? {
///         let jpeg = capture::stitch(&frames)?.encode_jpeg(85)?;
///         println!("{} bytes to send", jpeg.len());
///     }
///     std::thread::sleep(std::time::Duration::from_secs(5));
/// }
/// # }
/// ```
///
/// On Windows it reads the screens through the graphics card, which takes about a tenth of the time
/// and of the processor that a screenshot takes. It starts with the second screenshot. While that
/// does not work, as in Remote Desktop, it takes screenshots as [`capture_all`](super::capture_all)
/// does. One process can do it only once for each monitor, so use one recorder, and expect the
/// slower way while something else in the process captures the screen.
#[derive(Debug)]
pub struct Recorder {
    least_change: f64,
    last: Vec<Fingerprint>,
    #[cfg(windows)]
    card: super::duplication::Card,
    /// What the graphics card showed the last time, monitor by monitor.
    #[cfg(windows)]
    shown: Vec<Fingerprint>,
}

impl Recorder {
    /// `least_change` is how much of the desktop has to change to count, from 0 to 1. With 0, any
    /// pixel counts, and that includes the clock.
    pub fn new(least_change: f64) -> Result<Self> {
        if !(0.0..=1.0).contains(&least_change) {
            return Err(Error::Invalid(format!(
                "the least change goes from 0 to 1, and {least_change} does not"
            )));
        }
        Ok(Self {
            least_change,
            last: Vec::new(),
            #[cfg(windows)]
            card: Default::default(),
            #[cfg(windows)]
            shown: Vec::new(),
        })
    }

    /// Takes a screenshot of every monitor. Returns `None` if the desktop looks like in the last
    /// screenshot that this returned. The first one is always returned.
    ///
    /// Small changes add up: each screenshot is compared with the last one that was returned, not
    /// with the last one that was taken.
    pub fn next_change(&mut self) -> Result<Option<Vec<Frame>>> {
        self.next_change_with(Ok)
    }

    /// Like [`Recorder::next_change`], with each frame scaled down so that it is at most
    /// `max_width` wide. Nothing is scaled when nothing changed.
    pub fn next_change_fitting(&mut self, max_width: u32) -> Result<Option<Vec<Frame>>> {
        self.next_change_with(|frame| frame.fit_width(max_width))
    }

    /// Like [`Recorder::next_change`], with each frame scaled down so that it fits in `max_width`
    /// by `max_height`.
    pub fn next_change_within(
        &mut self,
        max_width: u32,
        max_height: u32,
    ) -> Result<Option<Vec<Frame>>> {
        self.next_change_with(|frame| frame.fit(max_width, max_height))
    }

    fn next_change_with(
        &mut self,
        finish: impl Fn(Frame) -> Result<Frame> + Sync,
    ) -> Result<Option<Vec<Frame>>> {
        #[cfg(windows)]
        if let Some(answer) = self.next_from_card() {
            return answer
                .map(|frames| parallel::each_owned(frames, finish).into_iter().collect())
                .transpose();
        }
        let (frames, seen): (Vec<Frame>, Vec<Fingerprint>) = capture_each(|frame| {
            let fingerprint = frame.fingerprint();
            Ok((frame, fingerprint))
        })?
        .into_iter()
        .unzip();
        if !self.accept(seen) {
            return Ok(None);
        }
        parallel::each_owned(frames, finish)
            .into_iter()
            .collect::<Result<_>>()
            .map(Some)
    }

    /// Asks the graphics card. The answer is `None` when it cannot tell, and otherwise the frames
    /// if there are any to give.
    #[cfg(windows)]
    fn next_from_card(&mut self) -> Option<Option<Vec<Frame>>> {
        // To start takes longer than a screenshot, and some programs take only one.
        if self.last.is_empty() {
            return None;
        }
        let images = self.card.look(&super::monitors().ok()?)?;
        if images.iter().all(Option::is_none) {
            // As the last time, and that was not new enough or was given already.
            return Some(None);
        }
        let new = parallel::each(&images, |image| image.as_ref().map(Frame::fingerprint));
        self.shown = if new.iter().all(Option::is_some) {
            new.into_iter().flatten().collect()
        } else {
            let before = self.shown.drain(..);
            new.into_iter()
                .zip(before)
                .map(|(new, before)| new.unwrap_or(before))
                .collect()
        };
        if !self.accept(self.shown.clone()) {
            return Some(None);
        }
        let frames = self.card.complete(images);
        if frames.is_none() {
            // It ended right now. Forget that this was given, so that the usual way gives it.
            self.last.clear();
        }
        frames.map(Some)
    }

    /// Whether `seen` is new enough. If so, it is what the next one is compared with.
    fn accept(&mut self, seen: Vec<Fingerprint>) -> bool {
        let same_monitors = self.last.len() == seen.len()
            && self
                .last
                .iter()
                .zip(&seen)
                .all(|(a, b)| (a.width, a.height) == (b.width, b.height));
        if same_monitors {
            let all: usize = seen.iter().map(|monitor| monitor.tiles.len()).sum();
            let changed: usize = seen
                .iter()
                .zip(&self.last)
                .map(|(now, before)| now.count_changes(before))
                .sum();
            if changed == 0 || (changed as f64) < self.least_change * all as f64 {
                return false;
            }
        }
        self.last = seen;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32) -> Frame {
        let data = (0..width * height * 4).map(|i| (i % 251) as u8).collect();
        Frame::from_rgba(width, height, data).unwrap()
    }

    #[test]
    fn notices_any_pixel() {
        // Neither side is a whole number of tiles, and the width is odd.
        let before = frame(67, 40);
        let seen = before.fingerprint();
        assert_eq!(seen.tiles.len(), 3 * 2);
        assert_eq!(seen.changed_since(&before.fingerprint()), 0.0);
        for (x, y) in [(0, 0), (31, 31), (32, 0), (66, 39), (66, 0), (0, 39)] {
            let mut after = before.clone();
            after.data[(y * 67 + x) * 4 + 1] ^= 1;
            let changed = after.fingerprint().changed_since(&seen);
            assert!((changed - 1.0 / 6.0).abs() < 1e-9, "{x},{y}: {changed}");
        }
        assert_eq!(frame(40, 67).fingerprint().changed_since(&seen), 1.0);
    }

    #[test]
    fn small_changes_add_up() {
        // 100 tiles, of which a tenth has to change.
        let mut screen = frame(320, 320);
        let mut recorder = Recorder::new(0.1).unwrap();
        let mut touch = |tile: usize| {
            screen.data[(tile / 10 * 32 * 320 + tile % 10 * 32) * 4] ^= 255;
            vec![screen.fingerprint()]
        };
        assert!(recorder.accept(touch(0)), "the first one is new");
        for tile in 1..10 {
            assert!(!recorder.accept(touch(tile)), "{tile} tiles changed");
        }
        assert!(recorder.accept(touch(10)));
        assert!(!recorder.accept(touch(11)));
    }

    #[test]
    fn a_new_monitor_is_a_change() {
        let seen = frame(64, 64).fingerprint();
        let mut recorder = Recorder::new(1.0).unwrap();
        assert!(recorder.accept(vec![seen.clone()]));
        assert!(!recorder.accept(vec![seen.clone()]));
        assert!(recorder.accept(vec![seen.clone(), seen.clone()]));
        assert!(recorder.accept(vec![seen.clone(), frame(32, 64).fingerprint()]));
        assert!(recorder.accept(vec![seen]));
    }

    #[test]
    fn refuses_what_is_not_a_share() {
        for least in [-0.1, 1.5, f64::NAN] {
            assert!(Recorder::new(least).is_err(), "{least}");
        }
    }
}
