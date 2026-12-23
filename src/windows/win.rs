//! Windows through Win32. The rules for which windows count as open follow get-windows.

use std::path::PathBuf;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow,
    GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_sys::core::BOOL;

use super::{Bounds, Window};
use crate::Result;

/// The process that hosts the frame of every Universal Windows Platform application.
const FRAME_HOST: &str = "ApplicationFrameHost.exe";

pub fn active() -> Result<Option<Window>> {
    // SAFETY: the call takes no arguments.
    let hwnd = unsafe { GetForegroundWindow() };
    Ok(describe(hwnd))
}

pub fn open() -> Result<Vec<Window>> {
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only uses `lparam` as the vector it points to, during this call.
    unsafe { EnumWindows(Some(collect), (&raw mut handles) as LPARAM) };
    Ok(handles
        .into_iter()
        .filter(|&hwnd| is_open(hwnd))
        .filter_map(describe)
        .collect())
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the vector that `open` passed.
    let handles = unsafe { &mut *(lparam as *mut Vec<HWND>) };
    handles.push(hwnd);
    1
}

/// Whether the user can see the window and switch to it.
fn is_open(hwnd: HWND) -> bool {
    // SAFETY: every call accepts any window handle and fails cleanly on a stale one.
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let owned = !GetWindow(hwnd, GW_OWNER).is_null();

        let has_frame = style & WS_CAPTION == WS_CAPTION || style & WS_POPUP != 0;
        let in_task_switcher = !owned || ex_style & WS_EX_APPWINDOW != 0;
        if ex_style & WS_EX_TOOLWINDOW != 0
            || style & WS_CHILD != 0
            || !has_frame
            || !in_task_switcher
        {
            return false;
        }

        // Windows keeps the windows of suspended store applications and of other virtual
        // desktops "cloaked": they exist and are visible, but are not drawn.
        let mut cloaked = 0u32;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        cloaked == 0
    }
}

/// Reads everything deskwing reports about a window. Returns `None` if the window is gone.
pub(crate) fn describe(hwnd: HWND) -> Option<Window> {
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid place to write the identifier.
    if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 || pid == 0 {
        return None;
    }

    let mut path = process_path(pid);
    if path
        .as_deref()
        .is_some_and(|path| file_name(path).eq_ignore_ascii_case(FRAME_HOST))
    {
        // The frame belongs to the host; the application is the process of a child window.
        if let Some(app_pid) = hosted_process(hwnd, pid) {
            pid = app_pid;
            path = process_path(pid);
        }
    }

    Some(Window {
        id: hwnd as usize as u64,
        title: title(hwnd),
        pid,
        process_name: path.as_deref().map(file_name).unwrap_or_default(),
        path,
        bounds: bounds(hwnd),
    })
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn title(hwnd: HWND) -> String {
    // SAFETY: the buffer is one longer than the length that the system reports.
    unsafe {
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; length as usize + 1];
        let written = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        String::from_utf16_lossy(&buffer[..written.max(0) as usize])
    }
}

fn bounds(hwnd: HWND) -> Bounds {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` is a valid RECT of the size given.
    unsafe {
        // The frame bounds leave out the invisible resize border that GetWindowRect includes.
        let status = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        );
        if status != 0 && GetWindowRect(hwnd, &mut rect) == 0 {
            return Bounds::default();
        }
    }
    Bounds {
        x: rect.left,
        y: rect.top,
        width: (rect.right - rect.left).max(0) as u32,
        height: (rect.bottom - rect.top).max(0) as u32,
    }
}

/// The path of a process's executable, when the system lets this process ask.
pub(crate) fn process_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: the handle is checked, used for one query and closed.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        // Long paths go up to 32767 characters.
        let mut buffer = vec![0u16; 1024];
        let path = loop {
            let mut length = buffer.len() as u32;
            if QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) != 0 {
                break Some(PathBuf::from(String::from_utf16_lossy(
                    &buffer[..length as usize],
                )));
            }
            if buffer.len() >= 32768 {
                break None;
            }
            buffer.resize(32768, 0);
        };
        CloseHandle(process);
        path
    }
}

/// Finds the application behind a frame-host window: the first child of another process.
fn hosted_process(hwnd: HWND, host_pid: u32) -> Option<u32> {
    struct Search {
        host_pid: u32,
        found: Option<u32>,
    }

    unsafe extern "system" fn visit(child: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the search that `hosted_process` passed.
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        // SAFETY: `pid` is a valid place to write the identifier.
        unsafe { GetWindowThreadProcessId(child, &mut pid) };
        if pid != 0 && pid != search.host_pid {
            search.found = Some(pid);
            return 0;
        }
        1
    }

    let mut search = Search {
        host_pid,
        found: None,
    };
    // SAFETY: `visit` only uses `lparam` as the search it points to, during this call.
    unsafe { EnumChildWindows(hwnd, Some(visit), (&raw mut search) as LPARAM) };
    search.found
}
