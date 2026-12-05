//! Caps Lock on the controlled PC made the viewer's (`Message::CapsLock`; the user, 2026-12-06: with Caps Lock on at a
//! Windows PC, M typed on the Mac it controlled came as a lowercase m). The viewer tells its state; the agent turns its
//! own over only where it differs, so the Caps Lock key itself (which still goes as a key and turns it over on both
//! sides) and the state told after it never turn it over twice. Windows and X11 turn it over with the key's press and
//! release ([`caps_lock_keys`]); macOS sets the HID system's state (mac.rs: a posted Caps Lock key would not change
//! it). Each system's `caps_lock_state` reads this PC's own state (win.rs, mac.rs, x11.rs). The parts here are plain
//! logic, tested on every system.

use queqiao_core::protocol::InputEvent;

/// Caps Lock's scancode (set 1, not extended).
pub const CAPS_LOCK_SCANCODE: u16 = 0x3A;

/// The keys that make Caps Lock `wanted` where it is `now`: its press and release where they differ, none where they
/// agree.
pub fn caps_lock_keys(now: bool, wanted: bool) -> Vec<InputEvent> {
    if now == wanted {
        return Vec::new();
    }
    [true, false]
        .into_iter()
        .map(|down| InputEvent::Key {
            scancode: CAPS_LOCK_SCANCODE,
            extended: false,
            down,
        })
        .collect()
}

/// Whether a key event turns Caps Lock over: its key's first press, not one repeated while the key is held (Windows
/// repeats a held key's press, Caps Lock's too, and turns it over only at the first). `held`: whether Caps Lock's key
/// is down, kept up to date here; other keys leave it alone.
pub fn turns_caps_lock_over(scancode: u16, extended: bool, down: bool, held: &mut bool) -> bool {
    if scancode != CAPS_LOCK_SCANCODE || extended {
        return false;
    }
    let turns = down && !*held;
    *held = down;
    turns
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_lock_is_turned_over_only_where_it_differs() {
        assert!(caps_lock_keys(true, true).is_empty());
        assert!(caps_lock_keys(false, false).is_empty());
        let key = |down| InputEvent::Key {
            scancode: 0x3A,
            extended: false,
            down,
        };
        assert_eq!(caps_lock_keys(false, true), [key(true), key(false)]);
        assert_eq!(caps_lock_keys(true, false), [key(true), key(false)]);
    }

    #[test]
    fn only_caps_locks_first_press_turns_it_over() {
        let mut held = false;
        assert!(turns_caps_lock_over(0x3A, false, true, &mut held));
        // Repeated while held, then let go: nothing more.
        assert!(!turns_caps_lock_over(0x3A, false, true, &mut held));
        assert!(!turns_caps_lock_over(0x3A, false, true, &mut held));
        assert!(!turns_caps_lock_over(0x3A, false, false, &mut held));
        assert!(!held);
        assert!(turns_caps_lock_over(0x3A, false, true, &mut held));
        // Other keys (an extended 0x3A is none of Caps Lock's) neither turn it over nor let it go.
        assert!(!turns_caps_lock_over(0x1E, false, true, &mut held));
        assert!(!turns_caps_lock_over(0x3A, true, false, &mut held));
        assert!(held);
    }
}
