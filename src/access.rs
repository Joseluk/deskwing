//! The permissions of macOS. They came with version 10.15, and so did the functions that ask
//! about them, so they are looked up by name instead of being needed to load the program.

use std::ffi::CStr;

#[cfg(any(feature = "capture", feature = "windows", test))]
pub(crate) const SEE_THE_SCREEN: Permission = Permission {
    preflight: c"CGPreflightScreenCaptureAccess",
    request: c"CGRequestScreenCaptureAccess",
};
#[cfg(feature = "input")]
pub(crate) const HEAR_THE_KEYBOARD: Permission = Permission {
    preflight: c"CGPreflightListenEventAccess",
    request: c"CGRequestListenEventAccess",
};

/// A permission, by the names of its two functions in Core Graphics.
pub(crate) struct Permission {
    preflight: &'static CStr,
    request: &'static CStr,
}

impl Permission {
    /// Whether the user has granted it. It does not ask.
    pub fn is_granted(&self) -> bool {
        call(self.preflight).unwrap_or(true)
    }

    /// Asks the user, if the system has not done it before.
    pub fn request(&self) -> bool {
        call(self.request).unwrap_or(true)
    }
}

/// Calls a function of the system, or returns `None` where there is no such function. Those
/// systems let every program do what the permission is about.
fn call(name: &CStr) -> Option<bool> {
    // SAFETY: the name is a valid C string. All of the functions above take nothing and return a
    // `bool`, and Core Graphics, which has them, stays loaded.
    unsafe {
        let function = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
        if function.is_null() {
            return None;
        }
        let function: extern "C" fn() -> bool = std::mem::transmute(function);
        Some(function())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_what_the_system_has() {
        assert!(call(SEE_THE_SCREEN.preflight).is_some());
        assert_eq!(call(c"CGThereIsNoSuchFunction"), None);
    }
}
