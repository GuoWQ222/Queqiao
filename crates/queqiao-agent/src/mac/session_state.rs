//! The Mac's session as the agent sees it (docs/MACOS.md): whether its screen is locked, who is at the console, whether
//! this is the login window.
//!
//! - Locked: the window server's session dictionary (`CGSessionCopyCurrentDictionary`, its `CGSSessionScreenIsLocked`),
//!   and its changes as they come: the system's `com.apple.screenIsLocked` / `com.apple.screenIsUnlocked`
//!   distributed notifications, heard on a thread of their own (`watch`): the session's report counts the changes,
//!   and they stand in for the window server where it gives no answer.
//! - The console user: the owner of `/dev/console` (as the system's own console-user lookup gives it: root at the
//!   login window).

use std::os::unix::fs::MetadataExt;
use std::sync::Once;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNotificationCenter, CFRetained, CFString};

/// The lock as the notifications last said: 0 not heard yet, 1 unlocked, 2 locked.
static HEARD: AtomicU8 = AtomicU8::new(0);
/// How often the lock changed since the watch began.
static CHANGES: AtomicU64 = AtomicU64::new(0);
static WATCH: Once = Once::new();

/// Whether this Mac's screen is locked now (also while its screen saver asks for the password); None when there is
/// no window server session to ask (the login window, a process outside any session).
pub fn screen_locked() -> Option<bool> {
    // The window server's answer is the truth; the notifications stand in where it gives none.
    locked_by_window_server().or(match HEARD.load(Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    })
}

/// How often the lock changed since [`watch`] began.
#[allow(dead_code)]
pub fn lock_changes() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

fn locked_by_window_server() -> Option<bool> {
    let session = objc2_core_graphics::CGSessionCopyCurrentDictionary()?;
    let session: CFRetained<CFDictionary<CFString, objc2_core_foundation::CFType>> =
        unsafe { CFRetained::cast_unchecked(session) };
    let key = CFString::from_str("CGSSessionScreenIsLocked");
    // The key is there only while the screen is locked.
    Some(
        session
            .get(&key)
            .and_then(|value| value.downcast::<CFBoolean>().ok())
            .is_some_and(|value| value.as_bool()),
    )
}

/// Starts hearing the lock's notifications (once per process): a thread with a run loop of its own.
pub fn watch() {
    WATCH.call_once(|| {
        let started = std::thread::Builder::new()
            .name("queqiao-lock-watch".into())
            .spawn(|| {
                let Some(center) = CFNotificationCenter::distributed_center() else {
                    return;
                };
                for name in ["com.apple.screenIsLocked", "com.apple.screenIsUnlocked"] {
                    let name = CFString::from_str(name);
                    unsafe {
                        center.add_observer(
                            std::ptr::null(),
                            Some(heard),
                            Some(&name),
                            std::ptr::null(),
                            objc2_core_foundation::CFNotificationSuspensionBehavior::DeliverImmediately,
                        )
                    };
                }
                objc2_core_foundation::CFRunLoop::run();
            });
        drop(started);
    });
}

unsafe extern "C-unwind" fn heard(
    _center: *mut CFNotificationCenter,
    _observer: *mut std::ffi::c_void,
    name: *const CFString,
    _object: *const std::ffi::c_void,
    _info: *const CFDictionary,
) {
    let Some(name) = (unsafe { name.as_ref() }) else {
        return;
    };
    let locked = name.to_string() == "com.apple.screenIsLocked";
    let now = if locked { 2 } else { 1 };
    if HEARD.swap(now, Ordering::Relaxed) != now {
        CHANGES.fetch_add(1, Ordering::Relaxed);
    }
}

/// The user at the Mac's screen (its number and name): the owner of the console, root at the login window.
pub fn console_user() -> Option<(u32, String)> {
    let uid = std::fs::metadata("/dev/console").ok()?.uid();
    Some((uid, account_name(uid)?))
}

/// Whether nobody is signed in at the screen (the login window).
pub fn at_login_window() -> bool {
    console_user().is_none_or(|(uid, _)| uid == 0)
}

/// The account name of `uid`, from the user database.
pub fn account_name(uid: u32) -> Option<String> {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as libc::c_char; 16384];
    let mut found = std::ptr::null_mut();
    unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    (!found.is_null() && !entry.pw_name.is_null()).then(|| {
        unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }
            .to_string_lossy()
            .into_owned()
    })
}
