//! Unlocking the Mac with the password a viewer gave (docs/MACOS.md, "auto unlock"). The lock gate asks a viewer for
//! the Mac's password when the Mac is locked (the same prompt as Windows' and Linux'); Open Directory checks it there.
//! On macOS a right password is then typed at the lock screen as a person would (Accessibility: CGEvents posted to
//! the system's input stream), which unlocks it: the viewer, having shown it knows the password, could type it itself
//! now (the gate opened the picture and input to it), so nothing more is allowed than before. The viewer may keep the
//! password (encrypted, in its keychain) and answer the prompt by itself next time.

use std::time::Duration;

use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID, CGEventTapLocation};

/// The Return key (kVK_Return).
const RETURN: u16 = 36;
/// UTF-16 units one key event carries at most (the system takes up to 20).
const PER_EVENT: usize = 16;

/// Types `password` and Return at the lock screen, on a thread of its own (the session goes on meanwhile; the viewer
/// sees the screen unlock). An error at once when it cannot be typed.
pub fn start(mut password: String) -> Result<(), String> {
    if !super::permissions::accessibility() {
        return Err(
            "Accessibility is not allowed for Queqiao on that Mac, so it cannot type the password"
                .into(),
        );
    }
    std::thread::Builder::new()
        .name("queqiao-unlock".into())
        .spawn(move || {
            let _ = type_password(&password);
            // Not left in memory longer than needed.
            unsafe { password.as_bytes_mut().fill(0) };
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Wakes the display (the lock screen then shows its password field) and types `password` and Return.
fn type_password(password: &str) -> Result<(), String> {
    let _ = super::keep_awake::wake_display();
    std::thread::sleep(Duration::from_millis(700));
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
    let units: Vec<u16> = password.encode_utf16().collect();
    for chunk in units.chunks(PER_EVENT) {
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source.as_deref(), 0, down)
                .ok_or("the system made no key event")?;
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&event), chunk.len() as _, chunk.as_ptr())
            };
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(source.as_deref(), RETURN, down)
            .ok_or("the system made no key event")?;
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    Ok(())
}
