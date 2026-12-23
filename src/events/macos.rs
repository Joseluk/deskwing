//! The clipboard's change counter and the window in front, looked at a few times per second.
//!
//! macOS does not notify of clipboard changes. Reading the counter is one cheap call, and
//! the content is only looked at when the counter has moved.

use std::ffi::{CStr, c_char};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};

use super::{ClipboardContent, Event, Handler, Options};
use crate::listener::{Ready, Stop};
use crate::windows;

// NSPasteboard lives in AppKit.
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

/// How often the counter and the window in front are looked at.
const INTERVAL: Duration = Duration::from_millis(250);

pub fn run(options: Options, mut handler: Handler, ready: Ready) {
    let stopped = Arc::new(AtomicBool::new(false));
    let stop: Stop = {
        let stopped = Arc::clone(&stopped);
        let thread = std::thread::current();
        Box::new(move || {
            stopped.store(true, Ordering::SeqCst);
            thread.unpark();
        })
    };

    // Start from what is there now, so that only changes are reported.
    let mut last_count = options.clipboard.then(change_count);
    let front = || windows::active().ok().flatten();
    let mut last_window = options
        .active_window
        .then(front)
        .flatten()
        .map(|window| (window.id, window.title));

    if ready.send(Ok(stop)).is_err() {
        return;
    }

    while !stopped.load(Ordering::SeqCst) {
        if options.clipboard {
            let count = change_count();
            if last_count != Some(count) {
                last_count = Some(count);
                handler(Event::Clipboard(content()));
            }
        }
        if options.active_window
            && let Some(window) = front()
        {
            let current = (window.id, window.title.clone());
            if last_window.as_ref() != Some(&current) {
                last_window = Some(current);
                handler(Event::ActiveWindow(window));
            }
        }
        std::thread::park_timeout(INTERVAL);
    }
}

/// The number that the system increases each time the clipboard changes.
fn change_count() -> isize {
    autoreleasepool(|_| {
        // SAFETY: both messages take no arguments and return what is declared here.
        unsafe {
            let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            if pasteboard.is_null() {
                0
            } else {
                msg_send![pasteboard, changeCount]
            }
        }
    })
}

fn content() -> ClipboardContent {
    let mut content = ClipboardContent::default();
    autoreleasepool(|_| {
        // SAFETY: `types` is an array of strings; each is read before the pool is drained.
        unsafe {
            let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            if pasteboard.is_null() {
                return;
            }
            let types: *mut AnyObject = msg_send![pasteboard, types];
            if types.is_null() {
                return;
            }
            let count: usize = msg_send![types, count];
            for index in 0..count {
                let item: *mut AnyObject = msg_send![types, objectAtIndex: index];
                if item.is_null() {
                    continue;
                }
                let name: *const c_char = msg_send![item, UTF8String];
                if name.is_null() {
                    continue;
                }
                match CStr::from_ptr(name).to_bytes() {
                    b"public.utf8-plain-text"
                    | b"public.utf16-external-plain-text"
                    | b"NSStringPboardType" => content.text = true,
                    b"public.png" | b"public.tiff" | b"public.jpeg" => content.image = true,
                    b"public.file-url" | b"NSFilenamesPboardType" => content.files = true,
                    _ => {}
                }
            }
        }
    });
    content
}
