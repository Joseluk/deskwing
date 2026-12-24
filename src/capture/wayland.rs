//! Screen capture in a Wayland session.
//!
//! Compositors such as Sway give the pixels of a screen to any application. GNOME and KDE Plasma
//! do not: there, the desktop portal takes the screenshot, after asking the user once.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, FromRawFd};
use std::os::unix::fs::FileExt;

use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, Transform, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_protocols_plasma::output_order::v1::client::kde_output_order_v1::{
    self, KdeOutputOrderV1,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use super::portal;
use super::{Frame, Monitor};
use crate::wayland::connect;
use crate::x11::OrOther;
use crate::{Error, Result};

/// A screen, as the compositor describes it.
#[derive(Default)]
struct Output {
    /// What the compositor calls it in the registry.
    global: u32,
    proxy: Option<WlOutput>,
    name: String,
    /// Where it is on the desktop, and how large, in the units of the desktop.
    position: (i32, i32),
    logical_size: Option<(i32, i32)>,
    /// How many pixels it has, before it is turned.
    mode: (i32, i32),
    scale: i32,
    transform: Option<Transform>,
}

impl Output {
    fn monitor(&self, primary: Option<&str>) -> Monitor {
        let turned = self.transform.is_some_and(is_sideways);
        let (width, height) = match self.mode {
            (width, height) if turned => (height, width),
            size => size,
        };
        // The size on the desktop tells fractional scales, which the protocol rounds up.
        let scale_factor = match self.logical_size {
            Some((logical, _)) if logical > 0 => width as f32 / logical as f32,
            _ => self.scale.max(1) as f32,
        };
        Monitor {
            id: 0,
            name: self.name.clone(),
            x: self.position.0,
            y: self.position.1,
            width: width.max(0) as u32,
            height: height.max(0) as u32,
            scale_factor,
            is_primary: primary == Some(self.name.as_str()),
            screens: 1,
        }
    }
}

/// The pixels that a compositor wants to write, and how.
#[derive(Clone, Copy)]
struct Layout {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

/// How far a screenshot has come.
#[derive(Default)]
struct Shot {
    layouts: Vec<Layout>,
    /// The compositor has said everything that it needs to say before the copy.
    described: bool,
    size: (u32, u32),
    upside_down: bool,
    transform: Option<Transform>,
    finished: Option<bool>,
}

#[derive(Default)]
struct State {
    outputs: Vec<Output>,
    /// The name of the main monitor, which only KDE Plasma tells over this connection.
    primary: Option<String>,
    shot: Shot,
}

struct Desktop {
    globals: GlobalList,
    queue: EventQueue<State>,
    state: State,
}

impl Desktop {
    fn open() -> Result<Self> {
        let conn = connect()?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).or_other()?;
        let handle = queue.handle();
        let mut state = State::default();
        let sizes: Option<ZxdgOutputManagerV1> = globals.bind(&handle, 1..=3, ()).ok();
        for global in globals.contents().clone_list() {
            if global.interface != WlOutput::interface().name {
                continue;
            }
            let version = global.version.min(4);
            let proxy: WlOutput =
                globals
                    .registry()
                    .bind(global.name, version, &handle, global.name);
            if let Some(sizes) = &sizes {
                sizes.get_xdg_output(&proxy, &handle, global.name);
            }
            state.outputs.push(Output {
                global: global.name,
                proxy: Some(proxy),
                ..Output::default()
            });
        }
        let _order: Option<KdeOutputOrderV1> = globals.bind(&handle, 1..=1, ()).ok();
        // One round trip for the answers of the outputs, one for those of their sizes.
        queue.roundtrip(&mut state).or_other()?;
        queue.roundtrip(&mut state).or_other()?;
        Ok(Self {
            globals,
            queue,
            state,
        })
    }

    /// Waits until `done` says so.
    fn wait(&mut self, done: impl Fn(&Shot) -> bool) -> Result<()> {
        while !done(&self.state.shot) {
            self.queue.blocking_dispatch(&mut self.state).or_other()?;
        }
        Ok(())
    }

    /// Whether the compositor itself gives pixels to applications.
    fn gives_pixels(&self) -> bool {
        self.globals.contents().with_list(|list| {
            list.iter().any(|global| {
                global.interface == ZwlrScreencopyManagerV1::interface().name
                    || global.interface == ExtImageCopyCaptureManagerV1::interface().name
            })
        })
    }

    /// Asks the compositor for the pixels of an output.
    fn copy(&mut self, output: &WlOutput) -> Result<Frame> {
        let handle = self.queue.handle();
        let shm: WlShm = self.globals.bind(&handle, 1..=1, ()).or_other()?;
        self.state.shot = Shot::default();

        let wlr: Option<ZwlrScreencopyManagerV1> = self.globals.bind(&handle, 1..=3, ()).ok();
        let (layout, buffer) = if let Some(manager) = wlr {
            let version = manager.version();
            let frame = manager.capture_output(0, output, &handle, ());
            // Before version 3 there is one description, and nothing says that it is the last.
            self.wait(|shot| {
                shot.described
                    || shot.finished.is_some()
                    || (version < 3 && !shot.layouts.is_empty())
            })?;
            let layout = self.layout()?;
            let buffer = Buffer::new(&shm, layout, &handle)?;
            frame.copy(&buffer.proxy);
            self.wait(|shot| shot.finished.is_some())?;
            frame.destroy();
            // This protocol gives the pixels as the screen has them, before it is turned.
            self.state.shot.transform = self
                .state
                .outputs
                .iter()
                .find(|listed| listed.proxy.as_ref() == Some(output))
                .and_then(|listed| listed.transform);
            (layout, buffer)
        } else {
            let sources: ExtOutputImageCaptureSourceManagerV1 = self
                .globals
                .bind(&handle, 1..=1, ())
                .map_err(|_| Error::Unsupported("this compositor does not give its pixels"))?;
            let manager: ExtImageCopyCaptureManagerV1 = self
                .globals
                .bind(&handle, 1..=1, ())
                .map_err(|_| Error::Unsupported("this compositor does not give its pixels"))?;
            let source = sources.create_source(output, &handle, ());
            let session = manager.create_session(&source, Options::empty(), &handle, ());
            self.wait(|shot| shot.described || shot.finished.is_some())?;
            let layout = self.layout()?;
            let buffer = Buffer::new(&shm, layout, &handle)?;
            let frame = session.create_frame(&handle, ());
            frame.attach_buffer(&buffer.proxy);
            frame.damage_buffer(0, 0, layout.width as i32, layout.height as i32);
            frame.capture();
            self.wait(|shot| shot.finished.is_some())?;
            frame.destroy();
            session.destroy();
            (layout, buffer)
        };

        let shot = &self.state.shot;
        if shot.finished != Some(true) {
            return Err(Error::Other(
                "the compositor could not copy the screen".into(),
            ));
        }
        let pixels = to_rgba(&buffer.read()?, layout, shot.upside_down).ok_or(
            Error::Unsupported("the compositor uses an unknown color format"),
        )?;
        let frame = Frame::from_rgba(layout.width, layout.height, pixels)?;
        Ok(match shot.transform {
            Some(transform) => turn(frame, transform),
            None => frame,
        })
    }

    /// The first layout that the compositor offers and that deskwing understands.
    fn layout(&self) -> Result<Layout> {
        let shot = &self.state.shot;
        shot.layouts
            .iter()
            .copied()
            .map(|mut layout| {
                if layout.width == 0 {
                    (layout.width, layout.height) = shot.size;
                    layout.stride = layout.width * bytes_per_pixel(layout.format);
                }
                layout
            })
            .find(|layout| known(layout.format) && layout.width > 0 && layout.height > 0)
            .ok_or(Error::Unsupported(
                "the compositor uses an unknown color format",
            ))
    }
}

/// Memory that the compositor writes to.
struct Buffer {
    file: File,
    size: usize,
    proxy: WlBuffer,
}

impl Buffer {
    fn new(shm: &WlShm, layout: Layout, handle: &QueueHandle<State>) -> Result<Self> {
        let size = layout.stride as usize * layout.height as usize;
        let Ok(shared_size) = i32::try_from(size) else {
            return Err(Error::Invalid("the screen is too large".into()));
        };
        // The function of the C library is newer than the oldest one that deskwing supports.
        // SAFETY: the name is a valid C string, and the result is checked before it is owned.
        let file = unsafe {
            let descriptor = libc::syscall(
                libc::SYS_memfd_create,
                c"deskwing-screenshot".as_ptr(),
                libc::MFD_CLOEXEC,
            );
            if descriptor < 0 {
                return Err(Error::last_os("reserve memory for a screenshot"));
            }
            File::from_raw_fd(descriptor as i32)
        };
        let failed = |source: io::Error| Error::Os {
            context: "reserve memory for a screenshot",
            source,
        };
        file.set_len(size as u64).map_err(failed)?;
        let pool = shm.create_pool(file.as_fd(), shared_size, handle, ());
        let (width, height) = (layout.width as i32, layout.height as i32);
        let stride = layout.stride as i32;
        let proxy = pool.create_buffer(0, width, height, stride, layout.format, handle, ());
        pool.destroy();
        Ok(Self { file, size, proxy })
    }

    fn read(&self) -> Result<Vec<u8>> {
        let mut bytes = vec![0; self.size];
        self.file
            .read_exact_at(&mut bytes, 0)
            .map_err(|source| Error::Os {
                context: "read a screenshot",
                source,
            })?;
        Ok(bytes)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

fn known(format: wl_shm::Format) -> bool {
    use wl_shm::Format as F;
    matches!(
        format,
        F::Argb8888
            | F::Xrgb8888
            | F::Abgr8888
            | F::Xbgr8888
            | F::Argb2101010
            | F::Xrgb2101010
            | F::Abgr2101010
            | F::Xbgr2101010
            | F::Bgr888
            | F::Rgb888
    )
}

fn bytes_per_pixel(format: wl_shm::Format) -> u32 {
    match format {
        wl_shm::Format::Bgr888 | wl_shm::Format::Rgb888 => 3,
        _ => 4,
    }
}

/// Converts rows of pixels to opaque red, green, blue and alpha. The names of the formats go
/// from the high bits to the low ones of a little-endian number.
fn to_rgba(bytes: &[u8], layout: Layout, upside_down: bool) -> Option<Vec<u8>> {
    use wl_shm::Format as F;

    let size = bytes_per_pixel(layout.format) as usize;
    let (width, height) = (layout.width as usize, layout.height as usize);
    let stride = layout.stride as usize;
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        let row = if upside_down { height - 1 - row } else { row };
        let row = bytes.get(row * stride..row * stride + width * size)?;
        // Eight of the ten bits of a color, counting from bit `low`.
        let ten =
            |p: &[u8], low: u32| (u32::from_le_bytes([p[0], p[1], p[2], p[3]]) >> (low + 2)) as u8;
        for p in row.chunks_exact(size) {
            pixels.extend_from_slice(&match layout.format {
                F::Argb8888 | F::Xrgb8888 | F::Rgb888 => [p[2], p[1], p[0], 255],
                F::Abgr8888 | F::Xbgr8888 | F::Bgr888 => [p[0], p[1], p[2], 255],
                F::Argb2101010 | F::Xrgb2101010 => [ten(p, 20), ten(p, 10), ten(p, 0), 255],
                F::Abgr2101010 | F::Xbgr2101010 => [ten(p, 0), ten(p, 10), ten(p, 20), 255],
                _ => return None,
            });
        }
    }
    Some(pixels)
}

fn is_sideways(transform: Transform) -> bool {
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}

/// Turns the pixels of a screen the way that the user looks at it.
fn turn(frame: Frame, transform: Transform) -> Frame {
    let (width, height) = (frame.width as usize, frame.height as usize);
    // Where in the screen the pixel at (x, y) of the result comes from.
    let source = |x: usize, y: usize| match transform {
        Transform::_90 => (y, height - 1 - x),
        Transform::_180 => (width - 1 - x, height - 1 - y),
        Transform::_270 => (width - 1 - y, x),
        Transform::Flipped => (width - 1 - x, y),
        Transform::Flipped90 => (y, x),
        Transform::Flipped180 => (x, height - 1 - y),
        Transform::Flipped270 => (width - 1 - y, height - 1 - x),
        _ => (x, y),
    };
    if transform == Transform::Normal {
        return frame;
    }
    let (new_width, new_height) = match is_sideways(transform) {
        true => (height, width),
        false => (width, height),
    };
    let mut data = Vec::with_capacity(frame.data.len());
    for y in 0..new_height {
        for x in 0..new_width {
            let (x, y) = source(x, y);
            let start = (y * width + x) * 4;
            data.extend_from_slice(&frame.data[start..start + 4]);
        }
    }
    Frame {
        width: new_width as u32,
        height: new_height as u32,
        data,
    }
}

pub fn monitors() -> Result<Vec<Monitor>> {
    let desktop = Desktop::open()?;
    let primary = desktop.state.primary.clone();
    let primary = primary.or_else(portal::primary_monitor);
    Ok(desktop
        .state
        .outputs
        .iter()
        .filter(|output| output.mode.0 > 0)
        .map(|output| output.monitor(primary.as_deref()))
        .collect())
}

pub fn capture(monitor: &Monitor) -> Result<Frame> {
    let frames = capture_all(std::slice::from_ref(monitor))?;
    frames
        .into_iter()
        .next()
        .ok_or_else(|| Error::Other("the desktop gave no screenshot".into()))
}

pub fn capture_all(monitors: &[Monitor]) -> Result<Vec<Frame>> {
    let mut desktop = Desktop::open()?;
    if !desktop.gives_pixels() {
        let everything: Vec<Monitor> = desktop
            .state
            .outputs
            .iter()
            .map(|output| output.monitor(None))
            .collect();
        return portal::capture(monitors, &everything);
    }
    monitors
        .iter()
        .map(|monitor| {
            let output = desktop
                .state
                .outputs
                .iter()
                .find(|output| {
                    output.name == monitor.name && output.position == (monitor.x, monitor.y)
                })
                .and_then(|output| output.proxy.clone())
                .ok_or_else(|| Error::Invalid(format!("there is no monitor {}", monitor.name)))?;
            desktop.copy(&output)
        })
        .collect()
}

/// Whether screenshots work without asking the user.
pub fn has_permission() -> bool {
    Desktop::open().is_ok_and(|desktop| desktop.gives_pixels()) || portal::has_permission()
}

pub fn request_permission() -> bool {
    has_permission() || portal::request_permission()
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl State {
    fn output(&mut self, global: u32) -> Option<&mut Output> {
        self.outputs
            .iter_mut()
            .find(|output| output.global == global)
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.output(*global) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                if output.logical_size.is_none() {
                    output.position = (x, y);
                }
                output.transform = transform.into_result().ok();
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => output.mode = (width, height),
            wl_output::Event::Scale { factor } => output.scale = factor,
            wl_output::Event::Name { name } => output.name = name,
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.output(*global) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.position = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.logical_size = Some((width, height));
            }
            // For compositors whose own outputs have no name yet.
            zxdg_output_v1::Event::Name { name } if output.name.is_empty() => output.name = name,
            _ => {}
        }
    }
}

impl Dispatch<KdeOutputOrderV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &KdeOutputOrderV1,
        event: kde_output_order_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The main monitor comes first.
        if let kde_output_order_v1::Event::Output { output_name } = event {
            state.primary.get_or_insert(output_name);
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::{Event, Flags};
        let shot = &mut state.shot;
        match event {
            Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => shot.layouts.push(Layout {
                format,
                width,
                height,
                stride,
            }),
            Event::BufferDone => shot.described = true,
            Event::Flags {
                flags: WEnum::Value(flags),
            } => shot.upside_down = flags.contains(Flags::YInvert),
            Event::Ready { .. } => shot.finished = Some(true),
            Event::Failed => shot.finished = Some(false),
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        let shot = &mut state.shot;
        match event {
            Event::BufferSize { width, height } => shot.size = (width, height),
            Event::ShmFormat {
                format: WEnum::Value(format),
            } => shot.layouts.push(Layout {
                format,
                // The size comes apart, before or after this.
                width: 0,
                height: 0,
                stride: 0,
            }),
            Event::Done => shot.described = true,
            Event::Stopped => shot.finished = Some(false),
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        let shot = &mut state.shot;
        match event {
            Event::Transform { transform } => shot.transform = transform.into_result().ok(),
            Event::Ready => shot.finished = Some(true),
            Event::Failed { .. } => shot.finished = Some(false),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ZxdgOutputManagerV1);
delegate_noop!(State: ZwlrScreencopyManagerV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCaptureSourceV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_color_formats() {
        let layout = |format, stride| Layout {
            format,
            width: 1,
            height: 2,
            stride,
        };
        // Two rows of one pixel, with padding between them.
        let bytes = [3, 2, 1, 0, 9, 9, 9, 9, 6, 5, 4, 0, 9, 9, 9, 9];
        assert_eq!(
            to_rgba(&bytes, layout(wl_shm::Format::Xrgb8888, 8), false).unwrap(),
            [1, 2, 3, 255, 4, 5, 6, 255]
        );
        assert_eq!(
            to_rgba(&bytes, layout(wl_shm::Format::Xbgr8888, 8), true).unwrap(),
            [6, 5, 4, 255, 3, 2, 1, 255]
        );
        assert_eq!(
            to_rgba(&bytes[..6], layout(wl_shm::Format::Bgr888, 3), false).unwrap(),
            [3, 2, 1, 255, 0, 9, 9, 255]
        );
        let ten_bits = ((1023u32 << 20) | (512 << 10) | 4).to_le_bytes();
        let one = Layout {
            height: 1,
            ..layout(wl_shm::Format::Xrgb2101010, 4)
        };
        assert_eq!(to_rgba(&ten_bits, one, false).unwrap(), [255, 128, 1, 255]);
        assert!(to_rgba(&bytes, layout(wl_shm::Format::Nv12, 8), false).is_none());
        assert!(to_rgba(&bytes[..4], layout(wl_shm::Format::Xrgb8888, 8), false).is_none());
    }

    #[test]
    fn turns_a_screen_and_back() {
        let data: Vec<u8> = (0u8..6).flat_map(|value| [value, 0, 0, 255]).collect();
        let frame = Frame::from_rgba(3, 2, data).unwrap();
        let reds = |frame: &Frame| -> Vec<u8> {
            frame.data.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
        };
        // 0 1 2
        // 3 4 5
        let quarter = turn(frame.clone(), Transform::_90);
        assert_eq!((quarter.width, quarter.height), (2, 3));
        assert_eq!(reds(&quarter), [3, 0, 4, 1, 5, 2]);
        assert_eq!(turn(quarter, Transform::_270), frame);
        assert_eq!(
            reds(&turn(frame.clone(), Transform::_180)),
            [5, 4, 3, 2, 1, 0]
        );
        assert_eq!(
            reds(&turn(frame.clone(), Transform::Flipped)),
            [2, 1, 0, 5, 4, 3]
        );
        for transform in [Transform::Flipped90, Transform::Flipped270] {
            let turned = turn(frame.clone(), transform);
            assert_eq!((turned.width, turned.height), (2, 3));
            assert_eq!(turn(turned, transform), frame, "{transform:?}");
        }
    }
}
