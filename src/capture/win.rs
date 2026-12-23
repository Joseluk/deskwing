//! Screen capture through GDI.

use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows_sys::core::BOOL;

use super::{Frame, Monitor};
use crate::{Error, Result};

/// The flag of the main monitor in `MONITORINFO`.
const MONITORINFOF_PRIMARY: u32 = 1;

pub fn monitors() -> Result<Vec<Monitor>> {
    in_physical_pixels(|| {
        let mut handles: Vec<HMONITOR> = Vec::new();
        // SAFETY: `collect` only uses `lparam` as the vector it points to, during this call.
        let listed = unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(collect),
                (&raw mut handles) as LPARAM,
            )
        };
        if listed == 0 {
            return Err(Error::last_os("list the monitors"));
        }
        let shown = names_by_screen();
        Ok(handles
            .into_iter()
            .filter_map(describe)
            .map(|mut monitor| {
                let screens = shown.iter().filter(|name| **name == monitor.name).count();
                monitor.screens = screens.max(1) as u32;
                monitor
            })
            .collect())
    })
}

/// The name of the monitor that each physical screen shows. Screens that are duplicated give
/// the same name. It is empty if the system does not answer, as in some remote sessions.
fn names_by_screen() -> Vec<String> {
    // The screens can change between asking how many there are and listing them.
    for _ in 0..3 {
        let (mut path_count, mut mode_count) = (0u32, 0u32);
        // SAFETY: both counts are valid places to write.
        let status = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if status != 0 {
            return Vec::new();
        }
        // SAFETY: both are plain data, for which zero is a valid value.
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> =
            vec![unsafe { std::mem::zeroed() }; path_count as usize];
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> =
            vec![unsafe { std::mem::zeroed() }; mode_count as usize];
        // SAFETY: the counts are those of the arrays, and are updated with what was written.
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if status != 0 {
            return Vec::new();
        }
        paths.truncate(path_count as usize);
        return paths.iter().filter_map(source_name).collect();
    }
    Vec::new()
}

fn source_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    // SAFETY: the header says what is asked and the size of the structure around it.
    unsafe {
        let mut request: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
        request.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        request.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        request.header.adapterId = path.sourceInfo.adapterId;
        request.header.id = path.sourceInfo.id;
        if DisplayConfigGetDeviceInfo(&mut request.header) != 0 {
            return None;
        }
        let name = &request.viewGdiDeviceName;
        let length = name.iter().position(|&unit| unit == 0)?;
        Some(String::from_utf16_lossy(&name[..length]))
    }
}

unsafe extern "system" fn collect(
    monitor: HMONITOR,
    _context: HDC,
    _area: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` is the vector that `monitors` passed.
    let handles = unsafe { &mut *(lparam as *mut Vec<HMONITOR>) };
    handles.push(monitor);
    1
}

fn describe(handle: HMONITOR) -> Option<Monitor> {
    // SAFETY: `info` has the size it declares, and the DPI values are valid places to write.
    unsafe {
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(handle, (&raw mut info).cast::<MONITORINFO>()) == 0 {
            return None;
        }
        let area = info.monitorInfo.rcMonitor;
        let name_length = info
            .szDevice
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(0);

        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

        Some(Monitor {
            id: 0,
            name: String::from_utf16_lossy(&info.szDevice[..name_length]),
            x: area.left,
            y: area.top,
            width: (area.right - area.left).max(0) as u32,
            height: (area.bottom - area.top).max(0) as u32,
            scale_factor: dpi_x as f32 / 96.0,
            is_primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            screens: 1,
        })
    }
}

pub fn capture(monitor: &Monitor) -> Result<Frame> {
    let (width, height) = (monitor.width as i32, monitor.height as i32);
    if width <= 0 || height <= 0 {
        return Err(Error::Invalid("the monitor has no area".into()));
    }
    let mut data = vec![0u8; monitor.width as usize * monitor.height as usize * 4];

    in_physical_pixels(|| {
        // SAFETY: every object created here is released before returning, and `data` holds
        // the `height` rows of `width` 32-bit pixels that GetDIBits is asked for.
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return Err(Error::last_os("open the screen"));
            }
            let memory = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, height);

            let previous = SelectObject(memory, bitmap);
            let copied = BitBlt(
                memory,
                0,
                0,
                width,
                height,
                screen,
                monitor.x,
                monitor.y,
                SRCCOPY | CAPTUREBLT,
            );
            let copy_error = (copied == 0).then(|| Error::last_os("copy the screen"));
            // GetDIBits needs the bitmap not to be selected into a device context.
            SelectObject(memory, previous);

            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // A negative height asks for rows from the top down.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let rows = GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                data.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            );

            DeleteObject(bitmap);
            DeleteDC(memory);
            ReleaseDC(std::ptr::null_mut(), screen);

            if let Some(error) = copy_error {
                return Err(error);
            }
            if rows != height {
                return Err(Error::Other("the screen could not be read".into()));
            }
            Ok(())
        }
    })?;

    // GDI gives blue, green, red and an unused byte. Frames are red, green, blue and alpha.
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    Frame::from_rgba(monitor.width, monitor.height, data)
}

/// Runs `work` with this thread aware of the scale of each monitor. A process that has not
/// declared that awareness sees scaled-down sizes and gets scaled-up, blurry captures.
fn in_physical_pixels<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: the call changes only this thread's setting, which is restored below.
    let previous =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let result = work();
    if !previous.is_null() {
        // SAFETY: `previous` is the context this thread had before.
        unsafe { SetThreadDpiAwarenessContext(previous) };
    }
    result
}
