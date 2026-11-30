//! CoreFoundation helpers for VideoToolbox on macOS: settings dictionaries, numbers, and constants looked up while
//! running (those newer than macOS 11, the oldest Queqiao runs on: a linked constant the system lacks would keep the
//! program from starting).

use std::ffi::CStr;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_video_toolbox::{VTSession, VTSessionSetProperty};

/// A dictionary of settings.
pub(crate) fn dictionary(
    pairs: &[(&CFString, &CFType)],
) -> CFRetained<CFDictionary<CFString, CFType>> {
    let keys: Vec<&CFString> = pairs.iter().map(|(key, _)| *key).collect();
    let values: Vec<&CFType> = pairs.iter().map(|(_, value)| *value).collect();
    CFDictionary::from_slices(&keys, &values)
}

pub(crate) fn boolean(value: bool) -> &'static CFType {
    CFBoolean::new(value).as_ref()
}

pub(crate) fn number(value: i64) -> CFRetained<CFNumber> {
    CFNumber::new_i64(value)
}

pub(crate) fn float(value: f64) -> CFRetained<CFNumber> {
    CFNumber::new_f64(value)
}

/// A framework's constant string, None where this macOS has none.
pub(crate) fn constant(name: &CStr) -> Option<&'static CFString> {
    let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    if address.is_null() {
        return None;
    }
    // The symbol is a pointer to the constant, which lives as long as the framework (never unloaded).
    unsafe { (*(address as *const *const CFString)).as_ref() }
}

/// Sets one property of a VideoToolbox session; the status (0: taken).
pub(crate) fn set_property(session: &VTSession, key: &CFString, value: &CFType) -> i32 {
    unsafe { VTSessionSetProperty(session, key, Some(value)) }
}
