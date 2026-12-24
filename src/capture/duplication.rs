//! The screens of Windows read through the graphics card, with what the system calls desktop
//! duplication.
//!
//! It takes long to start and little to use: each look costs a few milliseconds, and nothing when
//! the screen did not change, because the system says so. So it pays off for a program that looks
//! again and again, as [`Recorder`](super::Recorder) does, and not for a single screenshot.
//!
//! It is not always there. The system ends it when the resolution changes or when it asks for
//! permission on its secure desktop, it does not work in Remote Desktop, and a process can have
//! only one for each monitor. Whoever uses it has to be able to do without.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE90,
    DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1,
    IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::core::Interface;

use super::{Frame, Monitor, parallel};

/// How long to do without after it could not start, because trying costs time too.
const PAUSE: Duration = Duration::from_secs(30);
/// How often, and how many milliseconds each time, to wait for the first image of a screen.
const FIRST_IMAGE: (u32, u32) = (6, 50);

/// Reads the screens through the graphics card while that works.
#[derive(Default)]
pub(super) struct Card {
    screens: Option<Duplication>,
    /// When to try again after a failure.
    paused_until: Option<Instant>,
}

impl Card {
    /// Looks at every monitor. Gives the image of those that changed since the last time, and
    /// `None` for the others. The answer itself is `None` when this does not work now.
    pub fn look(&mut self, monitors: &[Monitor]) -> Option<Vec<Option<Frame>>> {
        if self
            .screens
            .as_ref()
            .is_some_and(|screens| !screens.shows(monitors))
        {
            self.screens = None;
        }
        if self.screens.is_none() {
            if self.paused_until.is_some_and(|end| Instant::now() < end) {
                return None;
            }
            self.screens = Duplication::start(monitors);
        }
        let looked = self.screens.as_mut().and_then(Duplication::look);
        if looked.is_none() {
            // What worked before may work again at once: often only the resolution changed.
            let worked = self.screens.take().is_some_and(|screens| screens.worked);
            self.paused_until = (!worked).then(|| Instant::now() + PAUSE);
        }
        looked
    }

    /// Fills in the images that [`Card::look`] left out, because they had not changed.
    pub fn complete(&mut self, mut images: Vec<Option<Frame>>) -> Option<Vec<Frame>> {
        let missing: Vec<bool> = images.iter().map(Option::is_none).collect();
        let rest = self.screens.as_mut()?.read(&missing)?;
        for (image, found) in images.iter_mut().zip(rest) {
            if image.is_none() {
                *image = found;
            }
        }
        images.into_iter().collect()
    }
}

impl std::fmt::Debug for Card {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Card")
            .field("running", &self.screens.is_some())
            .finish()
    }
}

struct Duplication {
    screens: Vec<Screen>,
    /// Whether it gave images.
    worked: bool,
}

// SAFETY: the objects of Direct3D 11 can be used from any thread, one at a time for a context.
// Everything here that calls them takes `&mut self`, so there is one at a time.
unsafe impl Send for Duplication {}
// SAFETY: as above. Nothing calls them through `&self`.
unsafe impl Sync for Duplication {}

struct Screen {
    monitor: Monitor,
    output: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    /// The last image, in memory that the processor can read.
    image: ID3D11Texture2D,
    has_image: bool,
    /// The size of the image, before it is turned.
    size: (usize, usize),
    rotation: DXGI_MODE_ROTATION,
}

impl Duplication {
    /// Starts for all of `monitors`, or for none.
    fn start(monitors: &[Monitor]) -> Option<Self> {
        let mut found: Vec<Option<Screen>> = monitors.iter().map(|_| None).collect();
        // SAFETY: the calls have no conditions besides the types of their arguments.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            for adapter in (0..).map_while(|index| factory.EnumAdapters1(index).ok()) {
                // Most of the time to start goes to the device, so an adapter has one for all.
                let mut device = None;
                for output in (0..).map_while(|index| adapter.EnumOutputs(index).ok()) {
                    let name = output.GetDesc().ok()?.DeviceName;
                    let length = name.iter().position(|&unit| unit == 0)?;
                    let name = String::from_utf16_lossy(&name[..length]);
                    let place = monitors.iter().position(|monitor| monitor.name == name);
                    let Some(place) = place.filter(|&place| found[place].is_none()) else {
                        continue;
                    };
                    if device.is_none() {
                        device = Some(open_device(&adapter)?);
                    }
                    let (device, context) = device.as_ref()?;
                    let output = output.cast::<IDXGIOutput1>().ok()?;
                    let output = output.DuplicateOutput(device).ok()?;
                    let monitor = monitors[place].clone();
                    found[place] = Some(Screen::new(monitor, output, device, context)?);
                }
            }
        }
        Some(Self {
            screens: found.into_iter().collect::<Option<_>>()?,
            worked: false,
        })
    }

    /// Whether these are still the monitors that there are, in the same place.
    fn shows(&self, monitors: &[Monitor]) -> bool {
        let known = self.screens.iter().map(|screen| &screen.monitor);
        known.eq(monitors)
    }

    /// Gives the images that are new, or `None` if the system ended this.
    fn look(&mut self) -> Option<Vec<Option<Frame>>> {
        let new: Vec<bool> = self
            .screens
            .iter_mut()
            .map(Screen::update)
            .collect::<Option<_>>()?;
        let images = self.read(&new)?;
        self.worked = true;
        Some(images)
    }

    /// Reads the last image of the screens that are `wanted`.
    fn read(&mut self, wanted: &[bool]) -> Option<Vec<Option<Frame>>> {
        let mut mapped = Vec::with_capacity(self.screens.len());
        for (screen, wanted) in self.screens.iter().zip(wanted) {
            mapped.push(match wanted {
                true => Some(screen.map()?),
                false => None,
            });
        }
        // The calls to Direct3D are done, and the rest is work for the processor.
        let images = parallel::each(&mapped, |image| image.as_ref().map(Mapped::upright));
        Some(images)
    }
}

fn open_device(adapter: &IDXGIAdapter1) -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    // SAFETY: both places can be written. With an adapter, the type of the driver is "unknown".
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .ok()?;
    }
    Some((device?, context?))
}

impl Screen {
    fn new(
        monitor: Monitor,
        output: IDXGIOutputDuplication,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
    ) -> Option<Self> {
        // SAFETY: the call only reads.
        let shown = unsafe { output.GetDesc() };
        let sideways = matches!(
            shown.Rotation,
            DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270
        );
        // The image is as the screen draws it. The monitor is as the user looks at it.
        let (width, height) = match sideways {
            true => (monitor.height, monitor.width),
            false => (monitor.width, monitor.height),
        };
        let description = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut image = None;
        // SAFETY: the description is complete, and `image` can be written.
        unsafe {
            device
                .CreateTexture2D(&description, None, Some(&mut image))
                .ok()?;
        }
        Some(Self {
            monitor,
            output,
            context: context.clone(),
            image: image?,
            has_image: false,
            size: (width as usize, height as usize),
            rotation: shown.Rotation,
        })
    }

    /// Takes the image if it is new, and tells whether it is. `None` means that this ended.
    fn update(&mut self) -> Option<bool> {
        let (tries, wait) = if self.has_image { (1, 0) } else { FIRST_IMAGE };
        for _ in 0..tries {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            // SAFETY: both places can be written. A frame is released before the next is asked for.
            unsafe {
                match self.output.AcquireNextFrame(wait, &mut info, &mut resource) {
                    Ok(()) => {}
                    Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                    Err(_) => return None,
                }
                // Without a time, only the pointer moved.
                let is_new = info.LastPresentTime != 0;
                let copied = !is_new || self.keep(resource.and_then(|r| r.cast().ok()));
                self.output.ReleaseFrame().ok()?;
                if !copied {
                    return None;
                }
                if is_new {
                    self.has_image = true;
                    return Some(true);
                }
            }
        }
        self.has_image.then_some(false)
    }

    /// Copies an image of the graphics card, if it is as expected.
    fn keep(&self, image: Option<ID3D11Texture2D>) -> bool {
        let Some(image) = image else { return false };
        let mut found = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: the copy needs two images with the same size and format, which is checked.
        unsafe {
            image.GetDesc(&mut found);
            let expected = (self.size.0 as u32, self.size.1 as u32);
            if (found.Width, found.Height) != expected || found.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            {
                return false;
            }
            self.context.CopyResource(&self.image, &image);
        }
        true
    }

    /// Makes the image readable. It waits until the graphics card has copied it.
    fn map(&self) -> Option<Mapped<'_>> {
        let mut place = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the image was made to be read by the processor, and `place` can be written.
        unsafe {
            self.context
                .Map(&self.image, 0, D3D11_MAP_READ, 0, Some(&mut place))
                .ok()?;
        }
        let row_bytes = place.RowPitch as usize;
        // SAFETY: the image has that many rows of that many bytes, and stays there until
        // `Mapped` is dropped. The last row may end where its pixels do.
        let bytes = unsafe {
            let length = row_bytes * (self.size.1 - 1) + self.size.0 * 4;
            std::slice::from_raw_parts(place.pData.cast::<u8>(), length)
        };
        Some(Mapped {
            screen: ScreenRef(self),
            bytes,
            row_bytes,
        })
    }
}

/// An image that can be read until this is dropped.
struct Mapped<'a> {
    screen: ScreenRef<'a>,
    bytes: &'a [u8],
    row_bytes: usize,
}

struct ScreenRef<'a>(&'a Screen);

// SAFETY: other threads only read the size and the rotation. The one that made it drops it.
unsafe impl Sync for ScreenRef<'_> {}

impl Mapped<'_> {
    /// The image as the user looks at it.
    fn upright(&self) -> Frame {
        let ScreenRef(screen) = &self.screen;
        upright(self.bytes, self.row_bytes, screen.size, screen.rotation)
    }
}

impl Drop for Mapped<'_> {
    fn drop(&mut self) {
        let ScreenRef(screen) = &self.screen;
        // SAFETY: the image was mapped when this was made, and nothing keeps its bytes.
        unsafe { screen.context.Unmap(&screen.image, 0) };
    }
}

/// Turns rows of blue, green, red and an unused byte into a frame, the way up that `rotation`
/// tells.
fn upright(
    bytes: &[u8],
    row_bytes: usize,
    (width, height): (usize, usize),
    rotation: DXGI_MODE_ROTATION,
) -> Frame {
    let opaque = |&[blue, green, red, _]: &[u8; 4]| [red, green, blue, 255];
    let row = |y: usize| bytes[y * row_bytes..][..width * 4].as_chunks::<4>().0;

    let mut data = Vec::with_capacity(width * height * 4);
    match rotation {
        DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270 => {
            // A row of the result is a column of the image. Going down whole columns would read
            // memory in the slowest way, so it goes in squares.
            const SQUARE: usize = 32;
            data.resize(width * height * 4, 0);
            let pixels = data.as_chunks_mut::<4>().0;
            let clockwise = rotation == DXGI_MODE_ROTATION_ROTATE90;
            for top in (0..height).step_by(SQUARE) {
                for left in (0..width).step_by(SQUARE) {
                    for y in top..(top + SQUARE).min(height) {
                        let end = (left + SQUARE).min(width);
                        for (x, pixel) in (left..end).zip(&row(y)[left..end]) {
                            let (new_x, new_y) = match clockwise {
                                true => (height - 1 - y, x),
                                false => (y, width - 1 - x),
                            };
                            pixels[new_y * height + new_x] = opaque(pixel);
                        }
                    }
                }
            }
        }
        DXGI_MODE_ROTATION_ROTATE180 => {
            for y in (0..height).rev() {
                data.extend(row(y).iter().rev().flat_map(opaque));
            }
        }
        _ => {
            for y in 0..height {
                data.extend(row(y).iter().flat_map(opaque));
            }
        }
    }
    let (width, height) = match rotation {
        DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270 => (height, width),
        _ => (width, height),
    };
    Frame {
        width: width as u32,
        height: height as u32,
        data,
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_MODE_ROTATION_IDENTITY;

    use super::*;

    #[test]
    fn turns_the_image_the_way_up() {
        // 1 2 3
        // 4 5 6
        // With one pixel of padding after each row.
        let reds = [1, 2, 3, 99, 4, 5, 6];
        let bytes: Vec<u8> = reds.iter().flat_map(|&red| [7, 8, red, 0]).collect();
        for (rotation, size, expected) in [
            (DXGI_MODE_ROTATION_IDENTITY, (3, 2), [1, 2, 3, 4, 5, 6]),
            (DXGI_MODE_ROTATION_ROTATE90, (2, 3), [4, 1, 5, 2, 6, 3]),
            (DXGI_MODE_ROTATION_ROTATE180, (3, 2), [6, 5, 4, 3, 2, 1]),
            (DXGI_MODE_ROTATION_ROTATE270, (2, 3), [3, 6, 2, 5, 1, 4]),
        ] {
            let frame = upright(&bytes, 16, (3, 2), rotation);
            assert_eq!((frame.width(), frame.height()), size, "{rotation:?}");
            let pixels = frame.data().as_chunks::<4>().0;
            assert!(pixels.iter().all(|p| (p[1], p[2], p[3]) == (8, 7, 255)));
            let found: Vec<u8> = pixels.iter().map(|pixel| pixel[0]).collect();
            assert_eq!(found, expected, "{rotation:?}");
        }
    }

    #[test]
    fn turns_images_larger_than_a_square() {
        let (width, height) = (70, 45);
        let value = |x: usize, y: usize| (x * 3 + y * 5) as u8;
        let bytes: Vec<u8> = (0..height)
            .flat_map(|y| (0..width).flat_map(move |x| [0, 0, value(x, y), 0]))
            .collect();
        let turned = upright(
            &bytes,
            width * 4,
            (width, height),
            DXGI_MODE_ROTATION_ROTATE90,
        );
        for y in 0..width {
            for x in 0..height {
                let red = turned.data()[(y * height + x) * 4];
                assert_eq!(red, value(y, height - 1 - x));
            }
        }
    }

    #[test]
    fn pauses_after_it_could_not_start() {
        let mut nowhere = super::super::monitors().unwrap_or_default();
        nowhere.truncate(1);
        let Some(monitor) = nowhere.first_mut() else {
            return;
        };
        monitor.name = "no such monitor".to_owned();
        let mut card = Card::default();
        assert_eq!(card.look(&nowhere), None);
        assert!(card.paused_until.is_some());
        assert!(card.screens.is_none());
    }
}
