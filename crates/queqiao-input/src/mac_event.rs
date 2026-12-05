//! The parts of posting input on macOS (mac.rs) that are plain arithmetic, kept apart so they are tested on every
//! system: click counting, the modifier flags each event carries, and the wheel's units.

use std::time::{Duration, Instant};

/// The flag bits of Quartz events (CGEventFlags; the low bits tell the left key from the right one, as a real
/// keyboard's events do: NX_DEVICE*KEYMASK in IOKit's IOLLEvent.h).
pub(crate) mod flags {
    pub const CAPS_LOCK: u64 = 0x0001_0000;
    pub const SHIFT: u64 = 0x0002_0000;
    pub const CONTROL: u64 = 0x0004_0000;
    pub const OPTION: u64 = 0x0008_0000;
    pub const COMMAND: u64 = 0x0010_0000;
    pub const NUMERIC_PAD: u64 = 0x0020_0000;
    pub const FUNCTION: u64 = 0x0080_0000;
    pub const NON_COALESCED: u64 = 0x0000_0100;
    pub const LEFT_CONTROL: u64 = 0x0000_0001;
    pub const LEFT_SHIFT: u64 = 0x0000_0002;
    pub const RIGHT_SHIFT: u64 = 0x0000_0004;
    pub const LEFT_COMMAND: u64 = 0x0000_0008;
    pub const RIGHT_COMMAND: u64 = 0x0000_0010;
    pub const LEFT_OPTION: u64 = 0x0000_0020;
    pub const RIGHT_OPTION: u64 = 0x0000_0040;
    pub const RIGHT_CONTROL: u64 = 0x0000_2000;
}

/// The flags a modifier key (virtual key code) sets while it is down; None for other keys.
pub(crate) fn modifier_flags(code: u16) -> Option<u64> {
    use flags::*;
    Some(match code {
        0x38 => SHIFT | LEFT_SHIFT,
        0x3C => SHIFT | RIGHT_SHIFT,
        0x3B => CONTROL | LEFT_CONTROL,
        0x3E => CONTROL | RIGHT_CONTROL,
        0x3A => OPTION | LEFT_OPTION,
        0x3D => OPTION | RIGHT_OPTION,
        0x37 => COMMAND | LEFT_COMMAND,
        0x36 => COMMAND | RIGHT_COMMAND,
        0x3F => FUNCTION,
        _ => return None,
    })
}

/// The flags a key's own events carry on a real Mac keyboard: the keypad's keys are marked as such, the arrows also
/// as function-layer keys, the function and navigation keys as function-layer keys. Some programs look at them.
pub(crate) fn key_flags(code: u16) -> u64 {
    use flags::*;
    match code {
        0x7B..=0x7E => NUMERIC_PAD | FUNCTION,
        0x41 | 0x43 | 0x45 | 0x47 | 0x4B | 0x4C | 0x4E | 0x51..=0x59 | 0x5B | 0x5C | 0x5F => {
            NUMERIC_PAD
        }
        // F1-F20, Help, Home, Page Up, forward delete, End, Page Down.
        0x40
        | 0x4F
        | 0x50
        | 0x5A
        | 0x60..=0x65
        | 0x67
        | 0x69..=0x6B
        | 0x6D
        | 0x6F
        | 0x71..=0x79
        | 0x7A => FUNCTION,
        _ => 0,
    }
}

/// The flags of every modifier in `held` (virtual key codes), with Caps Lock's when it is on.
pub(crate) fn held_flags(held: &[u16], caps_lock: bool) -> u64 {
    let modifiers = held
        .iter()
        .filter_map(|&code| modifier_flags(code))
        .fold(0, |all, one| all | one);
    modifiers | if caps_lock { flags::CAPS_LOCK } else { 0 } | flags::NON_COALESCED
}

/// Whether the events posted carry Caps Lock's flag: the viewer's state where it told it (`Message::CapsLock`, turned
/// over by its Caps Lock presses since), so letters come out as at the viewer even where the HID system's state could
/// not be set; else this Mac's own (`here`, read only then).
pub(crate) fn caps_lock_flag(viewer: Option<bool>, here: impl FnOnce() -> bool) -> bool {
    viewer.unwrap_or_else(here)
}

/// Counts clicks for the click state that a Mac's programs read double and triple clicks from: posted events must
/// carry it themselves.
#[derive(Debug, Default)]
pub(crate) struct ClickCounter {
    /// The last press: its button, when and where.
    last: Option<(u32, Instant, (f64, f64))>,
    count: i64,
}

impl ClickCounter {
    /// How far (points) the next press may be from the last one and still count with it.
    const SLOP: f64 = 4.0;

    /// A press of `button` at `at`: its click count. The same button again within `interval` (the person's
    /// double-click speed) and near the same place is the next click.
    pub(crate) fn press(
        &mut self,
        button: u32,
        at: (f64, f64),
        now: Instant,
        interval: Duration,
    ) -> i64 {
        let follows = self.last.is_some_and(|(last, when, place)| {
            last == button
                && now.saturating_duration_since(when) <= interval
                && (place.0 - at.0).abs() <= Self::SLOP
                && (place.1 - at.1).abs() <= Self::SLOP
        });
        self.count = if follows { self.count + 1 } else { 1 };
        self.last = Some((button, now, at));
        self.count
    }

    /// The count a release carries: its press's (1 before any press).
    pub(crate) fn current(&self) -> i64 {
        self.count.max(1)
    }
}

/// Lines a Mac scrolls for one notch of a Windows wheel (120 units): Windows scrolls three lines a notch.
pub(crate) const LINES_PER_NOTCH: i32 = 3;
/// Pixels for one notch when the wheel moves in finer steps (a precise wheel or a touchpad on the viewer): three
/// lines of 10 pixels, macOS's own line.
pub(crate) const PIXELS_PER_NOTCH: f64 = 30.0;

/// How one wheel event goes on a Mac.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Scroll {
    /// Whole notches as lines, as a Mac's own mouse wheel sends them.
    Lines(i32),
    /// Finer movement as pixels, as a touchpad sends them.
    Pixels(i32),
}

/// A wheel movement in Windows units (positive: away from the person, or to the right) on a Mac; `pending` keeps the
/// pixels not sent yet. None when the movement is less than a pixel so far.
pub(crate) fn scroll(delta: i16, pending: &mut f64) -> Option<Scroll> {
    let delta = i32::from(delta);
    if delta != 0 && delta % 120 == 0 {
        return Some(Scroll::Lines(delta / 120 * LINES_PER_NOTCH));
    }
    let pixels = f64::from(delta) * PIXELS_PER_NOTCH / 120.0 + *pending;
    let whole = pixels.trunc();
    *pending = pixels - whole;
    (whole != 0.0).then_some(Scroll::Pixels(whole as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_count_up_when_quick_and_close() {
        let mut clicks = ClickCounter::default();
        let start = Instant::now();
        let interval = Duration::from_millis(500);
        let ms = |n| start + Duration::from_millis(n);
        assert_eq!(clicks.current(), 1);
        assert_eq!(clicks.press(0, (10.0, 10.0), ms(0), interval), 1);
        assert_eq!(clicks.press(0, (11.0, 12.0), ms(200), interval), 2);
        assert_eq!(clicks.current(), 2);
        assert_eq!(clicks.press(0, (11.0, 12.0), ms(400), interval), 3);
        // Too late, another button, too far: a first click again.
        assert_eq!(clicks.press(0, (11.0, 12.0), ms(1000), interval), 1);
        assert_eq!(clicks.press(1, (11.0, 12.0), ms(1100), interval), 1);
        assert_eq!(clicks.press(1, (40.0, 12.0), ms(1200), interval), 1);
    }

    #[test]
    fn modifiers_set_their_flags() {
        assert_eq!(held_flags(&[], false), flags::NON_COALESCED);
        let shift_command = held_flags(&[0x38, 0x36], false);
        assert_eq!(
            shift_command,
            flags::SHIFT
                | flags::LEFT_SHIFT
                | flags::COMMAND
                | flags::RIGHT_COMMAND
                | flags::NON_COALESCED
        );
        assert_ne!(held_flags(&[], true) & flags::CAPS_LOCK, 0);
        // Ordinary keys among the held ones add nothing.
        assert_eq!(held_flags(&[0x00], false), flags::NON_COALESCED);
        assert_eq!(modifier_flags(0x00), None);
        assert_eq!(key_flags(0x7E), flags::NUMERIC_PAD | flags::FUNCTION); // Up
        assert_eq!(key_flags(0x52), flags::NUMERIC_PAD); // keypad 0
        assert_eq!(key_flags(0x7A), flags::FUNCTION); // F1
        assert_eq!(key_flags(0x00), 0); // A
    }

    #[test]
    fn caps_lock_flag_is_the_viewers_where_told() {
        let not_asked = || -> bool { panic!("this Mac's state is not needed") };
        assert!(caps_lock_flag(Some(true), not_asked));
        assert!(!caps_lock_flag(Some(false), not_asked));
        assert!(caps_lock_flag(None, || true));
        assert!(!caps_lock_flag(None, || false));
    }

    #[test]
    fn notches_scroll_lines_and_finer_steps_pixels() {
        let mut pending = 0.0;
        assert_eq!(scroll(120, &mut pending), Some(Scroll::Lines(3)));
        assert_eq!(scroll(-240, &mut pending), Some(Scroll::Lines(-6)));
        // 40 units: 10 pixels; 2 units: half a pixel, kept until it adds up.
        assert_eq!(scroll(40, &mut pending), Some(Scroll::Pixels(10)));
        assert_eq!(scroll(2, &mut pending), None);
        assert_eq!(scroll(2, &mut pending), Some(Scroll::Pixels(1)));
        assert_eq!(scroll(-4, &mut pending), Some(Scroll::Pixels(-1)));
        assert_eq!(scroll(0, &mut pending), None);
    }
}
