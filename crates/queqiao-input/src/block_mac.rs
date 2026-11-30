//! The Mac's own keyboard and mouse off while its screen is dark (the privacy screen), as block.rs does on Windows:
//! an event tap at the HID level, on a thread of its own, swallows every event that does not carry Queqiao's mark
//! ([`crate::INJECTED_MARK`], set by mac.rs on what it posts), so the person at the Mac cannot type or click unseen
//! while the viewer's input goes through.
//!
//! Why it is safe: macOS switches off a tap that does not answer within about a second, and only this tap's own
//! thread switches it on again, so a stuck agent gives the keyboard and mouse back by itself; the tap goes with the
//! process and with the block; the power button is never an event. It needs the Accessibility permission, as the
//! injection does. A secure text field (a password) hides the keys from every tap, so while one has the keyboard the
//! Mac's own keys are not blocked.

use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::thread::JoinHandle;

use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};

use crate::mac::{INJECTED_MARK, accessibility_trusted};

/// Events swallowed by this process's tap (the callback has no other way to count).
static SWALLOWED: AtomicU64 = AtomicU64::new(0);
/// The tap while a block runs, for the callback to switch it on again.
static TAP: AtomicPtr<CFMachPort> = AtomicPtr::new(null_mut());

/// The kinds of event swallowed: the mouse's (buttons, moves, drags, wheel, tablet), the keyboard's (keys,
/// modifiers, media keys) and the touchpad's gestures.
const BLOCKED: [u32; 23] = [
    1, 2, 3, 4, 5, 6, 7, // left and right buttons, moves, drags
    25, 26, 27, // other buttons and their drags
    22, 23, 24, // wheel, tablet
    10, 11, 12, // keys and modifiers
    14, // system-defined: media and sound keys
    18, 19, 20, 29, 30, 31, // gestures: rotate, begin, end, gesture, magnify, swipe
];

/// Whether an event stays (true) or is swallowed: only Queqiao's own stay.
pub fn keeps(user_data: i64) -> bool {
    user_data == INJECTED_MARK
}

/// The run loop the tap's thread waits in: CFRunLoopStop may be called from any thread.
struct RunLoop(CFRetained<CFRunLoop>);

unsafe impl Send for RunLoop {}

pub struct LocalInputBlock {
    run_loop: RunLoop,
    thread: Option<JoinHandle<()>>,
    start: u64,
}

impl LocalInputBlock {
    /// The tap set (an error without the Accessibility permission, or if macOS refused it, or while another block
    /// runs).
    pub fn start() -> Result<LocalInputBlock, String> {
        if !accessibility_trusted(false) {
            return Err(
                "blocking this Mac's keyboard and mouse needs the Accessibility permission".into(),
            );
        }
        if !TAP.load(Ordering::Acquire).is_null() {
            return Err("blocking this Mac's keyboard and mouse: already blocked".into());
        }
        let (ready_sender, ready) = std::sync::mpsc::channel::<Result<RunLoop, String>>();
        let thread = std::thread::Builder::new()
            .name("queqiao-block-input".into())
            .spawn(move || {
                let mask: CGEventMask = BLOCKED.iter().fold(0, |mask, kind| mask | (1 << kind));
                let tap = unsafe {
                    CGEvent::tap_create(
                        CGEventTapLocation::HIDEventTap,
                        CGEventTapPlacement::HeadInsertEventTap,
                        CGEventTapOptions::Default,
                        mask,
                        Some(swallow),
                        null_mut(),
                    )
                };
                let Some(tap) = tap else {
                    let _ = ready_sender.send(Err(
                        "blocking this Mac's keyboard and mouse: macOS refused the event tap"
                            .into(),
                    ));
                    return;
                };
                let (Some(source), Some(run_loop)) = (
                    CFMachPort::new_run_loop_source(None, Some(&tap), 0),
                    CFRunLoop::current(),
                ) else {
                    tap.invalidate();
                    let _ = ready_sender.send(Err(
                        "blocking this Mac's keyboard and mouse: no run loop for the tap".into(),
                    ));
                    return;
                };
                TAP.store(CFRetained::as_ptr(&tap).as_ptr(), Ordering::Release);
                run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
                CGEvent::tap_enable(&tap, true);
                let _ = ready_sender.send(Ok(RunLoop(run_loop.clone())));
                // The tap's callback runs while this thread waits here; the block's drop stops it.
                CFRunLoop::run();
                CGEvent::tap_enable(&tap, false);
                TAP.store(null_mut(), Ordering::Release);
                tap.invalidate();
            })
            .map_err(|e| e.to_string())?;
        match ready.recv() {
            Ok(Ok(run_loop)) => Ok(LocalInputBlock {
                run_loop,
                thread: Some(thread),
                start: SWALLOWED.load(Ordering::Relaxed),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => Err("the input block's thread ended".into()),
        }
    }

    /// Local events swallowed since this block started.
    pub fn swallowed(&self) -> u64 {
        SWALLOWED.load(Ordering::Relaxed) - self.start
    }
}

impl Drop for LocalInputBlock {
    fn drop(&mut self) {
        self.run_loop.0.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

unsafe extern "C-unwind" fn swallow(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    _context: *mut c_void,
) -> *mut CGEvent {
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        // Switched off for answering late (or by the system): on again, as this thread is evidently alive.
        let tap = TAP.load(Ordering::Acquire);
        if !tap.is_null() {
            CGEvent::tap_enable(unsafe { &*tap }, true);
        }
        return event.as_ptr();
    }
    let user_data = CGEvent::integer_value_field(
        Some(unsafe { event.as_ref() }),
        CGEventField::EventSourceUserData,
    );
    if keeps(user_data) {
        return event.as_ptr();
    }
    SWALLOWED.fetch_add(1, Ordering::Relaxed);
    null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The tap itself is not set here: on a developer's Mac it would take the keyboard and mouse for the test's
    // length. The macOS probe (examples/mac_input_probe.rs) sets it on the CI runner.
    #[test]
    fn only_marked_input_goes_through() {
        assert!(keeps(INJECTED_MARK));
        assert!(!keeps(0));
    }
}
