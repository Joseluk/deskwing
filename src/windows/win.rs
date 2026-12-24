//! Windows through Win32. The rules for which windows count as open follow get-windows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow,
    GetWindow, GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WDA_NONE, WS_CAPTION, WS_CHILD,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_POPUP,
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
    Ok(all()
        .into_iter()
        .filter(|&hwnd| is_open(hwnd))
        .filter_map(describe)
        .collect())
}

pub fn hidden_from_capture() -> Result<Vec<Window>> {
    Ok(all()
        .into_iter()
        .filter(|&hwnd| hides_from_capture(hwnd) && is_on_screen(hwnd))
        .filter_map(describe)
        .filter(|window| window.bounds.width > 0 && window.bounds.height > 0)
        .collect())
}

/// Every window of the desktop, front to back.
fn all() -> Vec<HWND> {
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only uses `lparam` as the vector it points to, during this call.
    unsafe { EnumWindows(Some(collect), (&raw mut handles) as LPARAM) };
    handles
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the vector that `all` passed.
    let handles = unsafe { &mut *(lparam as *mut Vec<HWND>) };
    handles.push(hwnd);
    1
}

/// Whether the window asks the system to leave it out of screenshots.
fn hides_from_capture(hwnd: HWND) -> bool {
    let mut affinity = WDA_NONE;
    // SAFETY: `affinity` is a valid place to write. A stale handle leaves it as it is.
    unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) };
    affinity != WDA_NONE
}

/// Whether the system draws the window. Windows keeps those of suspended store applications and
/// of other virtual desktops "cloaked": they exist and are visible, but are not drawn.
fn is_on_screen(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: every call accepts any window handle and fails cleanly on a stale one, and
    // `cloaked` has the size given.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        IsWindowVisible(hwnd) != 0 && cloaked == 0
    }
}

/// Whether the user can see the window and switch to it.
fn is_open(hwnd: HWND) -> bool {
    // SAFETY: every call accepts any window handle and fails cleanly on a stale one.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let owned = !GetWindow(hwnd, GW_OWNER).is_null();

        let has_frame = style & WS_CAPTION == WS_CAPTION || style & WS_POPUP != 0;
        let in_task_switcher = !owned || ex_style & WS_EX_APPWINDOW != 0;
        ex_style & WS_EX_TOOLWINDOW == 0
            && style & WS_CHILD == 0
            && has_frame
            && in_task_switcher
            && is_on_screen(hwnd)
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
        app_name: path.as_deref().and_then(app_name),
        path,
        bounds: bounds(hwnd),
        hides_from_capture: hides_from_capture(hwnd),
    })
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The description that an executable gives of itself. Reading it opens the file, so each path
/// is read once.
fn app_name(path: &Path) -> Option<String> {
    static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Option<String>>>> = LazyLock::new(Mutex::default);

    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = known.get(path) {
        return name.clone();
    }
    let name = file_description(path);
    known.insert(path.to_owned(), name.clone());
    name
}

fn file_description(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;

    /// US English in the Windows code page, for files that do not say what they use.
    const DEFAULT_LANGUAGE: (u16, u16) = (0x0409, 0x04E4);

    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the path ends in a null, and the buffer has the size that the system asks for.
    let block = unsafe {
        let size = GetFileVersionInfoSizeW(file.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        // Numbers of four bytes keep the block aligned, as the system expects.
        let mut block = vec![0u32; (size as usize).div_ceil(4)];
        if GetFileVersionInfoW(file.as_ptr(), 0, size, block.as_mut_ptr().cast()) == 0 {
            return None;
        }
        block
    };
    // Finds a value of the block: where it starts, and its length in bytes or characters.
    let query = |name: &str| -> Option<(*const u16, usize)> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut value = std::ptr::null_mut();
        let mut length = 0u32;
        // SAFETY: the block came from the system, and the value points into it.
        let found = unsafe {
            VerQueryValueW(
                block.as_ptr().cast(),
                name.as_ptr(),
                &mut value,
                &mut length,
            )
        };
        (found != 0 && !value.is_null()).then_some((value as *const u16, length as usize))
    };

    let (language, code_page) = query(r"\VarFileInfo\Translation")
        .filter(|&(_, bytes)| bytes >= 4)
        // SAFETY: the list has at least one pair of 16-bit numbers.
        .map_or(DEFAULT_LANGUAGE, |(pair, _)| unsafe {
            (pair.read_unaligned(), pair.add(1).read_unaligned())
        });
    let (text, length) = query(&format!(
        r"\StringFileInfo\{language:04x}{code_page:04x}\FileDescription"
    ))?;
    // SAFETY: the system says how many characters the text has, and `block` is still alive.
    let text = unsafe { std::slice::from_raw_parts(text, length) };
    let end = text.iter().position(|&unit| unit == 0).unwrap_or(length);
    let text = String::from_utf16_lossy(&text[..end]);
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_windows_that_hide_from_capture() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
            WDA_MONITOR, WS_EX_NOACTIVATE, WS_VISIBLE,
        };

        // Like an overlay that does not want to be noticed: no frame and not in the task
        // switcher. It is far from every monitor, so that nobody sees the test.
        let class: Vec<u16> = "Static\0".encode_utf16().collect();
        let title: Vec<u16> = "deskwing overlay\0".encode_utf16().collect();
        // SAFETY: the texts end in a null and are alive during the call.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                -30_000,
                -30_000,
                40,
                30,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        let find = |windows: Vec<Window>| windows.into_iter().find(|w| w.id == hwnd as u64);

        assert_eq!(find(hidden_from_capture().unwrap()), None);
        for affinity in [WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR] {
            // SAFETY: the window belongs to this thread.
            if unsafe { SetWindowDisplayAffinity(hwnd, affinity) } == 0 {
                // A build machine may not draw its desktop.
                assert!(std::env::var_os("CI").is_some());
                eprintln!("skipped, because this desktop cannot hide windows");
                break;
            }
            let found = find(hidden_from_capture().unwrap()).unwrap();
            assert!(found.hides_from_capture);
            assert_eq!(found.pid, std::process::id());
            assert_eq!(found.title, "deskwing overlay");
            assert_eq!((found.bounds.width, found.bounds.height), (40, 30));
            assert_eq!(
                find(open().unwrap()),
                None,
                "it is not in the task switcher"
            );
        }
        // SAFETY: the window belongs to this thread.
        unsafe { DestroyWindow(hwnd) };
        assert_eq!(find(hidden_from_capture().unwrap()), None);
    }

    #[test]
    fn reads_the_description_of_an_executable() {
        let system = std::env::var_os("SystemRoot").unwrap();
        let explorer = Path::new(&system).join("explorer.exe");
        // The text depends on the language of the system.
        assert!(app_name(&explorer).is_some_and(|name| name.contains("Windows")));
        assert_eq!(app_name(&explorer), app_name(&explorer));
        assert_eq!(app_name(Path::new(r"C:\missing.exe")), None);
    }
}
