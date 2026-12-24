//! Windows through the window list of Core Graphics. The rules for which windows count
//! follow get-windows.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::geometry::CGRect;
use core_graphics::window::{
    copy_window_info, kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer,
    kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly, kCGWindowName,
    kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID, kCGWindowSharingState,
};

use super::{Bounds, Window};
use crate::Result;
use crate::access::SEE_THE_SCREEN;

/// What the system says about one window.
type Info = CFDictionary<CFString, CFType>;

/// Windows smaller than this on either side are status bars and hover labels, not windows
/// that the user switches to.
const SMALLEST_SIDE: u32 = 50;

/// Without this permission, the titles of other applications are missing.
pub fn has_permission() -> bool {
    SEE_THE_SCREEN.is_granted()
}

pub fn request_permission() -> bool {
    SEE_THE_SCREEN.request()
}

pub fn active() -> Result<Option<Window>> {
    // The list goes from front to back, so the first window is the one in front.
    Ok(list().into_iter().next())
}

pub fn open() -> Result<Vec<Window>> {
    Ok(list())
}

pub fn hidden_from_capture() -> Result<Vec<Window>> {
    // Those of the system itself, such as the light that tells that the camera is on.
    const OF_THE_SYSTEM: &str = "Window Server";
    Ok(on_screen(read)
        .into_iter()
        .filter(|(window, _)| window.hides_from_capture && window.process_name != OF_THE_SYSTEM)
        .map(|(window, _)| window)
        .collect())
}

fn list() -> Vec<Window> {
    on_screen(describe)
}

/// Passes each window on the screen to `describe`, front to back.
fn on_screen<T>(describe: impl Fn(&Info) -> Option<T>) -> Vec<T> {
    let options = kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements;
    let Some(windows) = copy_window_info(options, kCGNullWindowID) else {
        return Vec::new();
    };
    windows
        .iter()
        .filter_map(|item| {
            // SAFETY: every item of the window list is a dictionary, kept alive by the list.
            let info: Info = unsafe { CFDictionary::wrap_under_get_rule(*item as CFDictionaryRef) };
            describe(&info)
        })
        .collect()
}

fn number(info: &Info, key: CFStringRef) -> Option<f64> {
    info.find(key)?.downcast::<CFNumber>()?.to_f64()
}

fn text(info: &Info, key: CFStringRef) -> Option<String> {
    Some(info.find(key)?.downcast::<CFString>()?.to_string())
}

/// Describes a window of an application. Returns `None` for what is not one: the menu bar, the
/// Dock, overlays and small helpers.
fn describe(info: &Info) -> Option<Window> {
    let (window, layer) = read(info)?;
    // Layer 0 is where the windows of applications live.
    let is_window = layer == 0.0
        && window.bounds.width >= SMALLEST_SIDE
        && window.bounds.height >= SMALLEST_SIDE
        && window.process_name != "Dock";
    is_window.then_some(window)
}

/// Reads everything deskwing reports about anything on the screen, and the layer that it is in.
/// Returns `None` for what cannot be seen.
fn read(info: &Info) -> Option<(Window, f64)> {
    // SAFETY: the keys are constants of Core Graphics that live as long as the process.
    let (layer, alpha, id, pid, owner, title, area, sharing) = unsafe {
        (
            number(info, kCGWindowLayer)?,
            number(info, kCGWindowAlpha)?,
            number(info, kCGWindowNumber)?,
            number(info, kCGWindowOwnerPID)?,
            text(info, kCGWindowOwnerName),
            // Without the Screen Recording permission the system leaves the title out.
            text(info, kCGWindowName),
            info.find(kCGWindowBounds)?.downcast::<CFDictionary>()?,
            number(info, kCGWindowSharingState),
        )
    };
    let area = CGRect::from_dict_representation(&area)?;
    let owner = owner.unwrap_or_default();

    if alpha <= 0.0 || area.size.width < 1.0 || area.size.height < 1.0 {
        return None;
    }

    let pid = pid as i32;
    let window = Window {
        id: id as u64,
        title: title.unwrap_or_default(),
        pid: pid as u32,
        app_name: (!owner.is_empty()).then(|| owner.clone()),
        process_name: owner,
        path: executable(pid).map(|path| bundle_of(&path)),
        bounds: Bounds {
            x: area.origin.x.round() as i32,
            y: area.origin.y.round() as i32,
            width: area.size.width.round() as u32,
            height: area.size.height.round() as u32,
        },
        // 0 is `kCGWindowSharingNone`: no other program may read what the window shows.
        hides_from_capture: sharing == Some(0.0),
    };
    Some((window, layer))
}

fn executable(pid: i32) -> Option<PathBuf> {
    let mut buffer = [0u8; 4096];
    // SAFETY: the system writes at most the size given, and returns how much it wrote.
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    (length > 0).then(|| PathBuf::from(OsStr::from_bytes(&buffer[..length as usize])))
}

/// The application bundle that contains an executable, or the executable itself when it is
/// not inside one.
fn bundle_of(executable: &Path) -> PathBuf {
    executable
        .ancestors()
        .find(|ancestor| {
            ancestor
                .extension()
                .is_some_and(|extension| extension == "app")
        })
        .unwrap_or(executable)
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_bundle_of_an_executable() {
        let inside = Path::new("/Applications/Safari.app/Contents/MacOS/Safari");
        assert_eq!(bundle_of(inside), Path::new("/Applications/Safari.app"));

        let helper = Path::new("/Applications/A.app/Contents/Frameworks/B.app/Contents/MacOS/B");
        assert_eq!(
            bundle_of(helper),
            Path::new("/Applications/A.app/Contents/Frameworks/B.app")
        );

        let loose = Path::new("/usr/local/bin/tool");
        assert_eq!(bundle_of(loose), loose);
    }
}
