//! Checks the clipboard events on Windows without touching the clipboard of whoever runs
//! the tests.
//!
//! A clipboard belongs to a window station. The test creates a window station of its own,
//! and runs itself again inside it as a child process. The child listens, writes to the
//! clipboard of that station, and reports the events it got.

#![cfg(all(windows, feature = "events"))]

use std::sync::mpsc;
use std::time::Duration;

use deskwing::events::{self, ClipboardContent, Event, Options};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CloseWindowStation, CreateDesktopW, CreateWindowStationW,
    GetProcessWindowStation, GetUserObjectInformationW, SetProcessWindowStation, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, GetExitCodeProcess, PROCESS_INFORMATION, STARTUPINFOW,
    WaitForSingleObject,
};

/// When set, this process is the child, and the value is where to write its report.
const REPORT_VARIABLE: &str = "DESKWING_CLIPBOARD_REPORT";

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Replaces the content of the clipboard with `bytes` in the given format.
fn set_clipboard(format: u32, bytes: &[u8]) {
    // SAFETY: the memory is allocated with the size of `bytes`, and the clipboard takes
    // ownership of it.
    unsafe {
        assert_ne!(OpenClipboard(std::ptr::null_mut()), 0, "open the clipboard");
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        let target = GlobalLock(memory) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
        GlobalUnlock(memory);
        assert!(
            !SetClipboardData(format, memory).is_null(),
            "write the clipboard"
        );
        CloseClipboard();
    }
}

/// Runs inside the window station of the test, and writes what it observed.
fn child(report: &str) {
    let (sender, events) = mpsc::channel();
    let options = Options {
        clipboard: true,
        active_window: false,
    };
    let listener = events::listen(options, move |event| {
        if let Event::Clipboard(content) = event {
            let _ = sender.send(content);
        }
    })
    .expect("listen to the clipboard");
    let next = |wait: u64| events.recv_timeout(Duration::from_millis(wait)).ok();

    let text: Vec<u8> = wide("deskwing")
        .iter()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    set_clipboard(CF_UNICODETEXT, &text);
    let after_text = next(3000);

    // A bitmap of one pixel: a 40-byte header and one 32-bit pixel.
    let mut bitmap = vec![0u8; 44];
    (bitmap[0], bitmap[4], bitmap[8], bitmap[12], bitmap[14]) = (40, 1, 1, 1, 32);
    set_clipboard(CF_DIB, &bitmap);
    let after_image = next(3000);

    // An application often writes several times for one copy. That is one event.
    for _ in 0..3 {
        set_clipboard(CF_UNICODETEXT, &text);
    }
    let mut after_burst = 0;
    while next(800).is_some() {
        after_burst += 1;
    }
    listener.stop();

    let flags = |content: Option<ClipboardContent>| match content {
        Some(content) => format!("{} {} {}", content.text, content.image, content.files),
        None => "none".to_owned(),
    };
    let lines = [
        flags(after_text),
        flags(after_image),
        after_burst.to_string(),
    ];
    std::fs::write(report, lines.join("\n")).expect("write the report");
}

#[test]
fn clipboard_events_arrive_once_per_copy() {
    if let Ok(report) = std::env::var(REPORT_VARIABLE) {
        return child(&report);
    }

    let report =
        std::env::temp_dir().join(format!("deskwing-clipboard-{}.txt", std::process::id()));
    let executable = std::env::current_exe().unwrap();

    // SAFETY: every handle created here is closed, and the buffers outlive the calls.
    let exit_code = unsafe {
        // Only administrators may name a window station; the system names this one.
        let station = CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null());
        assert!(!station.is_null(), "create a window station");
        let mut name = [0u16; 256];
        let mut needed = 0u32;
        GetUserObjectInformationW(
            station,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            512,
            &mut needed,
        );
        let length = name.iter().position(|&unit| unit == 0).unwrap_or(0);
        let station_name = String::from_utf16_lossy(&name[..length]);

        // A desktop is created in the window station that the process is attached to.
        let original = GetProcessWindowStation();
        SetProcessWindowStation(station);
        let desktop = CreateDesktopW(
            wide("deskwing").as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0x1000_0000,
            std::ptr::null(),
        );
        SetProcessWindowStation(original);
        assert!(!desktop.is_null(), "create a desktop");

        let mut home = wide(&format!("{station_name}\\deskwing"));
        let mut command = wide(&format!(
            "\"{}\" --exact clipboard_events_arrive_once_per_copy --nocapture",
            executable.display()
        ));
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = home.as_mut_ptr();
        let mut process: PROCESS_INFORMATION = std::mem::zeroed();

        // The child inherits the environment, so the variable is set only around its start.
        std::env::set_var(REPORT_VARIABLE, &report);
        let started = CreateProcessW(
            std::ptr::null(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        );
        std::env::remove_var(REPORT_VARIABLE);
        assert_ne!(started, 0, "start the child process");

        WaitForSingleObject(process.hProcess, 60_000);
        let mut exit_code = 1u32;
        GetExitCodeProcess(process.hProcess, &mut exit_code);
        CloseHandle(process.hProcess);
        CloseHandle(process.hThread);
        CloseDesktop(desktop);
        CloseWindowStation(station);
        exit_code
    };

    let observed = std::fs::read_to_string(&report).unwrap_or_default();
    let _ = std::fs::remove_file(&report);
    assert_eq!(exit_code, 0, "the child failed");
    assert_eq!(
        observed.lines().collect::<Vec<_>>(),
        ["true false false", "false true false", "1"],
        "text, then an image, then one event for three quick writes"
    );
}
