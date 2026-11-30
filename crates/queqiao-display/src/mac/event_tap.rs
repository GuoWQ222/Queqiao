//! The system's shortcuts to the other PC (Windows: the low-level keyboard hook; X11: the keyboard grab): while a
//! session window that sends them is in front, an event tap takes every key before macOS acts on it, Cmd+Tab,
//! Cmd+Space, Mission Control's keys and Command's shortcuts included, and gives it to that window instead. macOS
//! allows such a tap only to a program the person allowed in Accessibility (and Input Monitoring); without it the
//! keys stay the Mac's, and the session's menu item shows the shortcuts off.
//!
//! One tap for the process, made the first time it is needed, on the main thread's run loop, enabled only while a
//! window wants it.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, Weak};

use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};

use super::window::Shared;

/// The window that takes the keys now (its state; gone with it).
static TARGET: Mutex<Option<Weak<Shared>>> = Mutex::new(None);

thread_local! {
    /// The tap (on the main thread, the one that makes and enables it).
    static TAP: RefCell<Option<CFRetained<CFMachPort>>> = const { RefCell::new(None) };
}

/// Whether a tap can take keys: Accessibility allowed.
pub(super) fn possible() -> bool {
    // SAFETY: a plain query of this process's state.
    unsafe { objc2_application_services::AXIsProcessTrusted() }
}

/// The window's state changed (in front or not, shortcuts on or off): the tap follows it. On the main thread.
pub(super) fn follow(shared: &Arc<Shared>) {
    let wants = shared.wants_shortcuts() && possible();
    let mut target = TARGET
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let is_target = target
        .as_ref()
        .and_then(Weak::upgrade)
        .is_some_and(|current| Arc::ptr_eq(&current, shared));
    if wants {
        *target = Some(Arc::downgrade(shared));
        drop(target);
        enable(true);
    } else if is_target {
        *target = None;
        drop(target);
        enable(false);
    }
}

/// `follow` from another thread (the session's).
pub(super) fn follow_later(shared: &Arc<Shared>) {
    let shared = shared.clone();
    let _ = super::main_loop::on_main(move |_mtm| follow(&shared));
}

/// Turns the tap on (made the first time) or off.
fn enable(on: bool) {
    TAP.with(|tap| {
        let mut tap = tap.borrow_mut();
        if tap.is_none() && on {
            *tap = make();
        }
        if let Some(port) = tap.as_ref() {
            CGEvent::tap_enable(port, on);
        }
    });
}

/// The tap on the keys, its source on the main run loop; None where macOS refuses it (no Accessibility).
fn make() -> Option<CFRetained<CFMachPort>> {
    let mask = (1u64 << CGEventType::KeyDown.0)
        | (1u64 << CGEventType::KeyUp.0)
        | (1u64 << CGEventType::FlagsChanged.0);
    // The HID level sees the keys before the system's own shortcuts (the Dock's Cmd+Tab); the session level where
    // that is refused.
    let port = [
        CGEventTapLocation::HIDEventTap,
        CGEventTapLocation::SessionEventTap,
    ]
    .into_iter()
    .find_map(|location| {
        // SAFETY: `taken` has the callback's signature and uses no user data.
        unsafe {
            CGEvent::tap_create(
                location,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                mask,
                Some(taken),
                std::ptr::null_mut(),
            )
        }
    })?;
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)?;
    let main = CFRunLoop::main()?;
    // SAFETY: kCFRunLoopCommonModes is CoreFoundation's constant.
    main.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    Some(port)
}

/// Every key while the tap is on: given to the window that takes them, and kept from macOS (null). macOS turns a tap
/// off when it is slow or the person types a password; it is turned on again.
unsafe extern "C-unwind" fn taken(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    _user: *mut c_void,
) -> *mut CGEvent {
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        let on = TARGET
            .lock()
            .ok()
            .and_then(|target| target.as_ref()?.upgrade())
            .is_some();
        TAP.with(|tap| {
            if let Some(port) = tap.borrow().as_ref() {
                CGEvent::tap_enable(port, on);
            }
        });
        return event.as_ptr();
    }
    let Some(shared) = TARGET
        .lock()
        .ok()
        .and_then(|target| target.as_ref()?.upgrade())
    else {
        return event.as_ptr();
    };
    // SAFETY: the event is valid for the callback's duration.
    let event_ref = unsafe { event.as_ref() };
    let keycode =
        CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventKeycode) as u16;
    match kind {
        CGEventType::KeyDown => shared.key(keycode, true),
        CGEventType::KeyUp => shared.key(keycode, false),
        CGEventType::FlagsChanged => {
            shared.modifiers_changed(keycode, CGEvent::flags(Some(event_ref)).0)
        }
        _ => return event.as_ptr(),
    }
    std::ptr::null_mut()
}
