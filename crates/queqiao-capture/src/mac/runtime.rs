//! What is looked up while running instead of linked: functions and constants newer than the oldest macOS Queqiao
//! runs on (11), or deprecated ones that a later macOS may drop. A program that links a symbol the system lacks does
//! not start at all; looked up here, a missing one only turns its feature off. Also the clock conversions.

use std::ffi::{CStr, c_void};
use std::sync::OnceLock;

use objc2_core_foundation::CFString;

/// The address of `name` in the frameworks this process has loaded, if any.
pub(crate) fn symbol(name: &CStr) -> Option<*mut c_void> {
    let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!address.is_null()).then_some(address)
}

/// A framework's constant string (a `CFStringRef` or `NSString *` global): None where this macOS has none.
pub(crate) fn constant_string(name: &CStr) -> Option<&'static CFString> {
    let address = symbol(name)?;
    // The symbol is a pointer to the constant; the constant lives as long as the framework, which is never unloaded.
    let string = unsafe { *(address as *const *const CFString) };
    unsafe { string.as_ref() }
}

/// Loads a system framework by its path (ScreenCaptureKit is not linked: on macOS 11 it does not exist).
pub(crate) fn load_framework(path: &CStr) -> bool {
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL) };
    !handle.is_null()
}

/// mach_timebase_info_data_t.
#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> i32;
    fn mach_absolute_time() -> u64;
}

/// Nanoseconds per tick of `mach_absolute_time` (1 on Intel, 125/3 on Apple silicon), as numerator and denominator.
fn timebase() -> (u64, u64) {
    static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = Timebase { numer: 0, denom: 0 };
        let status = unsafe { mach_timebase_info(&mut info) };
        if status != 0 || info.numer == 0 || info.denom == 0 {
            (1, 1)
        } else {
            (u64::from(info.numer), u64::from(info.denom))
        }
    })
}

/// The `mach_absolute_time` clock now.
pub(crate) fn mach_now() -> u64 {
    unsafe { mach_absolute_time() }
}

/// How long ago `mach_time` (a time stamp the window server gave) was, in nanoseconds (0 if it lies ahead).
pub(crate) fn nanos_since(mach_time: u64) -> u64 {
    let (numer, denom) = timebase();
    let ticks = mach_now().saturating_sub(mach_time);
    (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64
}
