//! Clipboard and foreground notifications through a message-only window.

use std::cell::RefCell;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, IsClipboardFormatAvailable, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_NAMECHANGE,
    EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    HWND_MESSAGE, KillTimer, MSG, PostThreadMessageW, RegisterClassW, SetTimer,
    WINEVENT_OUTOFCONTEXT, WM_CLIPBOARDUPDATE, WM_QUIT, WM_TIMER, WNDCLASSW,
};

use super::{ClipboardContent, Event, Handler, Options};
use crate::Error;
use crate::listener::Ready;
use crate::windows::platform::describe;

/// Standard clipboard formats.
const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

/// The object identifier of a window itself, as opposed to its parts.
const OBJID_WINDOW: i32 = 0;

/// An application often writes the clipboard several times for one copy. The event is sent
/// once the clipboard has been quiet for this long.
const CLIPBOARD_SETTLE_MS: u32 = 50;
const CLIPBOARD_TIMER: usize = 1;

struct State {
    handler: Handler,
    /// The identifier and title last reported, to report each change once.
    last_window: Option<(u64, String)>,
    /// The hook on title changes, which follows the process of the window in front.
    title_hook: HWINEVENTHOOK,
}

thread_local! {
    /// The state of the listener that runs on this thread. The window procedure and the
    /// event hooks are called on the thread that created them.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub fn run(options: Options, handler: Handler, ready: Ready) {
    // SAFETY: the window and the hooks are created, used and destroyed on this thread, which
    // pumps messages for as long as they exist.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class_name: Vec<u16> = "deskwing.events\0".encode_utf16().collect();
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: instance,
            lpszClassName: class_name.as_ptr(),
            ..std::mem::zeroed()
        };
        // Registering twice fails harmlessly; the class of the first listener is reused.
        RegisterClassW(&class);

        let window = CreateWindowExW(
            0,
            class_name.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            let _ = ready.send(Err(Error::last_os("create the message window")));
            return;
        }

        if options.clipboard && AddClipboardFormatListener(window) == 0 {
            let _ = ready.send(Err(Error::last_os("listen to the clipboard")));
            DestroyWindow(window);
            return;
        }

        let mut foreground_hook: HWINEVENTHOOK = std::ptr::null_mut();
        let mut state = State {
            handler,
            last_window: None,
            title_hook: std::ptr::null_mut(),
        };
        if options.active_window {
            foreground_hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                std::ptr::null_mut(),
                Some(window_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            if foreground_hook.is_null() {
                let _ = ready.send(Err(Error::last_os("listen for the active window")));
                if options.clipboard {
                    RemoveClipboardFormatListener(window);
                }
                DestroyWindow(window);
                return;
            }
            // Start from the window that is in front now, so that only changes are reported.
            let current = GetForegroundWindow();
            state.last_window = describe(current).map(|window| (window.id, window.title));
            state.title_hook = hook_titles_of(current);
        }
        STATE.set(Some(state));

        let thread = GetCurrentThreadId();
        let stop = Box::new(move || {
            PostThreadMessageW(thread, WM_QUIT, 0, 0);
        });
        if ready.send(Ok(stop)).is_ok() {
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }

        if let Some(state) = STATE.take()
            && !state.title_hook.is_null()
        {
            UnhookWinEvent(state.title_hook);
        }
        if !foreground_hook.is_null() {
            UnhookWinEvent(foreground_hook);
        }
        if options.clipboard {
            RemoveClipboardFormatListener(window);
        }
        DestroyWindow(window);
    }
}

fn emit(event: Event) {
    STATE.with(|state| {
        // A handler that pumps messages could re-enter here; skip rather than panic.
        if let Ok(mut state) = state.try_borrow_mut()
            && let Some(state) = state.as_mut()
        {
            (state.handler)(event);
        }
    });
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLIPBOARDUPDATE => {
            // SAFETY: `window` is this thread's window. Setting the timer again restarts it.
            unsafe { SetTimer(window, CLIPBOARD_TIMER, CLIPBOARD_SETTLE_MS, None) };
            0
        }
        WM_TIMER if wparam == CLIPBOARD_TIMER => {
            // SAFETY: the timer belongs to `window`.
            unsafe { KillTimer(window, CLIPBOARD_TIMER) };
            emit(Event::Clipboard(clipboard_content()));
            0
        }
        // SAFETY: every other message goes to the default procedure unchanged.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

fn clipboard_content() -> ClipboardContent {
    // SAFETY: the call accepts any format and does not need the clipboard to be open.
    let has = |format: u32| unsafe { IsClipboardFormatAvailable(format) } != 0;
    ClipboardContent {
        text: has(CF_UNICODETEXT) || has(CF_TEXT),
        image: has(CF_BITMAP) || has(CF_DIB) || has(CF_DIBV5),
        files: has(CF_HDROP),
    }
}

/// Listens for title changes in the process that owns `window` only. Listening to every
/// process would wake this thread for each label that changes anywhere on the desktop.
fn hook_titles_of(window: HWND) -> HWINEVENTHOOK {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid place to write, and the hook procedure is a plain function.
    unsafe {
        if window.is_null() || GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
            return std::ptr::null_mut();
        }
        SetWinEventHook(
            EVENT_OBJECT_NAMECHANGE,
            EVENT_OBJECT_NAMECHANGE,
            std::ptr::null_mut(),
            Some(window_event),
            pid,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    }
}

unsafe extern "system" fn window_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW || child != 0 || window.is_null() {
        return;
    }
    // SAFETY: the call takes no arguments.
    if event == EVENT_OBJECT_NAMECHANGE && window != unsafe { GetForegroundWindow() } {
        return;
    }

    let Some(described) = describe(window) else {
        return;
    };
    let changed = STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return false;
        };
        let Some(state) = state.as_mut() else {
            return false;
        };

        if event == EVENT_SYSTEM_FOREGROUND {
            if !state.title_hook.is_null() {
                // SAFETY: the hook was installed by this thread and is replaced right away.
                unsafe { UnhookWinEvent(state.title_hook) };
            }
            state.title_hook = hook_titles_of(window);
        }

        let current = (described.id, described.title.clone());
        if state.last_window.as_ref() == Some(&current) {
            return false;
        }
        state.last_window = Some(current);
        true
    });
    if changed {
        emit(Event::ActiveWindow(described));
    }
}
