//! Keys between the protocol and Linux (docs/LINUX.md): the protocol carries Windows' hardware scancodes (set 1,
//! with the E0 "extended" flag), so the controlled PC's keyboard layout decides the characters on both systems.
//! Linux names keys by evdev code (`KEY_*` in linux/input-event-codes.h): for the keys of the original XT keyboard
//! (scancodes 0x01-0x58 without E0) the evdev code is the scancode itself; the extended keys and the later ones
//! (F13-F24, the 102nd key, the Japanese and Korean keys) go through the table below. X11's key codes are evdev + 8.
//!
//! macOS names keys by virtual key code (`kVK_*` in HIToolbox's Events.h), which follow the key's place, not the
//! layout, as scancodes do: [`MAC_TABLE`] pairs them by the USB HID usage both stand for. The agent on a Mac posts
//! them, the viewer on a Mac reads them from its key events.

/// (scancode, extended, evdev code) for every key that does not map to itself.
const TABLE: &[(u16, bool, u16)] = &[
    // Extended (E0) keys.
    (0x1C, true, 96),  // keypad Enter: KEY_KPENTER
    (0x1D, true, 97),  // right Ctrl: KEY_RIGHTCTRL
    (0x35, true, 98),  // keypad /: KEY_KPSLASH
    (0x37, true, 99),  // Print Screen: KEY_SYSRQ
    (0x38, true, 100), // right Alt (AltGr): KEY_RIGHTALT
    (0x47, true, 102), // Home
    (0x48, true, 103), // Up
    (0x49, true, 104), // Page Up
    (0x4B, true, 105), // Left
    (0x4D, true, 106), // Right
    (0x4F, true, 107), // End
    (0x50, true, 108), // Down
    (0x51, true, 109), // Page Down
    (0x52, true, 110), // Insert
    (0x53, true, 111), // Delete
    (0x5B, true, 125), // left Windows: KEY_LEFTMETA
    (0x5C, true, 126), // right Windows: KEY_RIGHTMETA
    (0x5D, true, 127), // Menu: KEY_COMPOSE
    (0x5E, true, 116), // Power
    (0x5F, true, 142), // Sleep
    (0x63, true, 143), // Wake
    (0x20, true, 113), // Mute
    (0x2E, true, 114), // Volume Down
    (0x30, true, 115), // Volume Up
    (0x22, true, 164), // Play/Pause
    (0x24, true, 166), // Stop
    (0x10, true, 165), // Previous track
    (0x19, true, 163), // Next track
    (0x45, false, 69), // Num Lock (Pause is E1 1D 45; Windows sends Num Lock as 0x45)
    // Later keys without E0.
    (0x46, true, 119), // Pause/Break as Windows sends it (E0 46, Ctrl+Pause): KEY_PAUSE
    (0x56, false, 86), // the 102nd key (< > | on European keyboards): KEY_102ND
    (0x57, false, 87), // F11
    (0x58, false, 88), // F12
    (0x64, false, 183), // F13
    (0x65, false, 184), // F14
    (0x66, false, 185), // F15
    (0x67, false, 186), // F16
    (0x68, false, 187), // F17
    (0x69, false, 188), // F18
    (0x6A, false, 189), // F19
    (0x6B, false, 190), // F20
    (0x6C, false, 191), // F21
    (0x6D, false, 192), // F22
    (0x6E, false, 193), // F23
    (0x76, false, 194), // F24 (the agent's input test key)
    (0x70, false, 93), // Katakana/Hiragana: KEY_KATAKANAHIRAGANA
    (0x73, false, 89), // Ro: KEY_RO
    (0x79, false, 92), // Henkan: KEY_HENKAN
    (0x7B, false, 94), // Muhenkan: KEY_MUHENKAN
    (0x7D, false, 124), // Yen: KEY_YEN
    (0x72, false, 122), // Hangul/English (Korean): KEY_HANGEUL
    (0x71, false, 123), // Hanja (Korean): KEY_HANJA
];

/// The evdev key code for a scancode, if Linux has the key.
pub fn evdev_from_scancode(scancode: u16, extended: bool) -> Option<u16> {
    if let Some((_, _, code)) = TABLE
        .iter()
        .find(|(s, e, _)| *s == scancode && *e == extended)
    {
        return Some(*code);
    }
    // The original XT keys: the evdev code is the scancode (Esc 1 ... F10 68, keypad 71-83).
    (!extended && (0x01..=0x53).contains(&scancode)).then_some(scancode)
}

/// The scancode (and E0 flag) for an evdev key code, if the protocol has the key.
pub fn scancode_from_evdev(code: u16) -> Option<(u16, bool)> {
    if let Some((scancode, extended, _)) = TABLE.iter().find(|(_, _, c)| *c == code) {
        return Some((*scancode, *extended));
    }
    (0x01..=0x53).contains(&code).then_some((code, false))
}

/// X11's key code for a scancode (evdev + 8).
pub fn x11_keycode(scancode: u16, extended: bool) -> Option<u8> {
    evdev_from_scancode(scancode, extended).and_then(|code| u8::try_from(code + 8).ok())
}

/// The scancode of a Windows virtual-key code, for the keys the tests ask about: F1-F24, letters, digits.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn scancode_of_virtual_key(virtual_key: u16) -> Option<(u16, bool)> {
    const LETTERS: [u16; 26] = [
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18,
        0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
    ];
    const FUNCTION: [u16; 24] = [
        0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58, 0x64, 0x65, 0x66,
        0x67, 0x68, 0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x76,
    ];
    let scancode = match virtual_key {
        0x30 => 0x0B,
        0x31..=0x39 => virtual_key - 0x31 + 0x02,
        0x41..=0x5A => LETTERS[usize::from(virtual_key - 0x41)],
        0x70..=0x87 => FUNCTION[usize::from(virtual_key - 0x70)],
        _ => return None,
    };
    Some((scancode, false))
}

/// (scancode, extended, macOS virtual key code) for every key a Mac knows, both ways. Keys are paired by their USB
/// HID usage: Command is the Windows key (both are the HID "GUI" keys), Option is Alt, the Mac's Delete is Backspace
/// and its forward delete (Fn+Delete) is Delete; Help is where a PC keyboard has Insert, keypad Clear where it has
/// Num Lock. Fn (0x3F) is a layer inside the keyboard on a PC and has no scancode.
pub const MAC_TABLE: &[(u16, bool, u16)] = &[
    // Letters.
    (0x1E, false, 0x00), // A
    (0x1F, false, 0x01), // S
    (0x20, false, 0x02), // D
    (0x21, false, 0x03), // F
    (0x23, false, 0x04), // H
    (0x22, false, 0x05), // G
    (0x2C, false, 0x06), // Z
    (0x2D, false, 0x07), // X
    (0x2E, false, 0x08), // C
    (0x2F, false, 0x09), // V
    (0x30, false, 0x0B), // B
    (0x10, false, 0x0C), // Q
    (0x11, false, 0x0D), // W
    (0x12, false, 0x0E), // E
    (0x13, false, 0x0F), // R
    (0x15, false, 0x10), // Y
    (0x14, false, 0x11), // T
    (0x18, false, 0x1F), // O
    (0x16, false, 0x20), // U
    (0x17, false, 0x22), // I
    (0x19, false, 0x23), // P
    (0x26, false, 0x25), // L
    (0x24, false, 0x26), // J
    (0x25, false, 0x28), // K
    (0x31, false, 0x2D), // N
    (0x32, false, 0x2E), // M
    // Digits and punctuation.
    (0x02, false, 0x12), // 1
    (0x03, false, 0x13), // 2
    (0x04, false, 0x14), // 3
    (0x05, false, 0x15), // 4
    (0x07, false, 0x16), // 6
    (0x06, false, 0x17), // 5
    (0x0D, false, 0x18), // =
    (0x0A, false, 0x19), // 9
    (0x08, false, 0x1A), // 7
    (0x0C, false, 0x1B), // -
    (0x09, false, 0x1C), // 8
    (0x0B, false, 0x1D), // 0
    (0x1B, false, 0x1E), // ]
    (0x1A, false, 0x21), // [
    (0x28, false, 0x27), // '
    (0x27, false, 0x29), // ;
    (0x2B, false, 0x2A), // \ (also the ISO key left of Return)
    (0x33, false, 0x2B), // ,
    (0x35, false, 0x2C), // /
    (0x34, false, 0x2F), // .
    (0x29, false, 0x32), // ` (Hankaku/Zenkaku on Japanese PC keyboards)
    (0x56, false, 0x0A), // the 102nd key, ISO: kVK_ISO_Section
    // Editing and whitespace.
    (0x1C, false, 0x24), // Return
    (0x0F, false, 0x30), // Tab
    (0x39, false, 0x31), // Space
    (0x0E, false, 0x33), // Backspace: the Mac's Delete
    (0x01, false, 0x35), // Escape
    // Modifiers.
    (0x5C, true, 0x36),  // right Windows: right Command
    (0x5B, true, 0x37),  // left Windows: Command
    (0x2A, false, 0x38), // left Shift
    (0x3A, false, 0x39), // Caps Lock
    (0x38, false, 0x3A), // left Alt: Option
    (0x1D, false, 0x3B), // left Ctrl: Control
    (0x36, false, 0x3C), // right Shift
    (0x38, true, 0x3D),  // right Alt (AltGr): right Option
    (0x1D, true, 0x3E),  // right Ctrl
    (0x5D, true, 0x6E),  // Menu: kVK_ContextualMenu (a PC keyboard's Menu key on a Mac)
    // Function keys.
    (0x3B, false, 0x7A), // F1
    (0x3C, false, 0x78), // F2
    (0x3D, false, 0x63), // F3
    (0x3E, false, 0x76), // F4
    (0x3F, false, 0x60), // F5
    (0x40, false, 0x61), // F6
    (0x41, false, 0x62), // F7
    (0x42, false, 0x64), // F8
    (0x43, false, 0x65), // F9
    (0x44, false, 0x6D), // F10
    (0x57, false, 0x67), // F11
    (0x58, false, 0x6F), // F12
    (0x64, false, 0x69), // F13
    (0x65, false, 0x6B), // F14
    (0x66, false, 0x71), // F15
    (0x67, false, 0x6A), // F16
    (0x68, false, 0x40), // F17
    (0x69, false, 0x4F), // F18
    (0x6A, false, 0x50), // F19
    (0x6B, false, 0x5A), // F20
    // Navigation.
    (0x52, true, 0x72), // Insert: Help
    (0x47, true, 0x73), // Home
    (0x49, true, 0x74), // Page Up
    (0x53, true, 0x75), // Delete: forward delete (Fn+Delete on a Mac laptop)
    (0x4F, true, 0x77), // End
    (0x51, true, 0x79), // Page Down
    (0x4B, true, 0x7B), // Left
    (0x4D, true, 0x7C), // Right
    (0x50, true, 0x7D), // Down
    (0x48, true, 0x7E), // Up
    // Keypad.
    (0x45, false, 0x47), // Num Lock: keypad Clear
    (0x35, true, 0x4B),  // keypad /
    (0x37, false, 0x43), // keypad *
    (0x4A, false, 0x4E), // keypad -
    (0x4E, false, 0x45), // keypad +
    (0x1C, true, 0x4C),  // keypad Enter
    (0x53, false, 0x41), // keypad .
    (0x59, false, 0x51), // keypad =
    (0x7E, false, 0x5F), // keypad , (Japanese and Brazilian keyboards): kVK_JIS_KeypadComma
    (0x52, false, 0x52), // keypad 0
    (0x4F, false, 0x53), // keypad 1
    (0x50, false, 0x54), // keypad 2
    (0x51, false, 0x55), // keypad 3
    (0x4B, false, 0x56), // keypad 4
    (0x4C, false, 0x57), // keypad 5
    (0x4D, false, 0x58), // keypad 6
    (0x47, false, 0x59), // keypad 7
    (0x48, false, 0x5B), // keypad 8
    (0x49, false, 0x5C), // keypad 9
    // Japanese keys of a Mac (JIS) keyboard, as their HID usages: Yen (International3), Ro (International1),
    // Eisu (LANG2, as Hanja in the evdev table), Kana (LANG1, as Hangul).
    (0x7D, false, 0x5D), // Yen: kVK_JIS_Yen
    (0x73, false, 0x5E), // Ro: kVK_JIS_Underscore
    (0x71, false, 0x66), // kVK_JIS_Eisu
    (0x72, false, 0x68), // kVK_JIS_Kana
    // Sound keys (the viewer reads them; the agent sends them as system keys, see [`mac_system_key`]).
    (0x30, true, 0x48), // Volume Up
    (0x2E, true, 0x49), // Volume Down
    (0x20, true, 0x4A), // Mute
];

/// PC keys a Mac has no key for, sent one way as the key macOS itself makes of them on a PC keyboard (Print Screen,
/// Scroll Lock and Pause become F13-F15) or the nearest Japanese input key.
const MAC_ALIASES: &[(u16, bool, u16)] = &[
    (0x37, true, 0x69),  // Print Screen: F13
    (0x46, false, 0x6B), // Scroll Lock: F14
    (0x46, true, 0x71),  // Pause (E0 46, as Windows sends it): F15
    (0x79, false, 0x68), // Henkan: Kana
    (0x70, false, 0x68), // Katakana/Hiragana: Kana
    (0x7B, false, 0x66), // Muhenkan: Eisu
];

/// The macOS virtual key code for a scancode, if a Mac has the key (or one standing in for it).
pub fn mac_keycode_from_scancode(scancode: u16, extended: bool) -> Option<u16> {
    MAC_TABLE
        .iter()
        .chain(MAC_ALIASES)
        .find(|(s, e, _)| *s == scancode && *e == extended)
        .map(|(_, _, code)| *code)
}

/// The scancode (and E0 flag) for a macOS virtual key code, if the protocol has the key (Fn has none).
pub fn scancode_from_mac_keycode(code: u16) -> Option<(u16, bool)> {
    MAC_TABLE
        .iter()
        .find(|(_, _, c)| *c == code)
        .map(|(scancode, extended, _)| (*scancode, *extended))
}

/// The media and sound keys as macOS's system-defined key events carry them (`NX_KEYTYPE_*` in IOKit's
/// ev_keymap.h): (scancode, extended, key type). Posting their virtual key codes would not reach the system: a Mac
/// handles these keys as their own kind of event.
const MAC_SYSTEM_KEYS: &[(u16, bool, u8)] = &[
    (0x30, true, 0),  // Volume Up: NX_KEYTYPE_SOUND_UP
    (0x2E, true, 1),  // Volume Down: NX_KEYTYPE_SOUND_DOWN
    (0x20, true, 7),  // Mute: NX_KEYTYPE_MUTE
    (0x22, true, 16), // Play/Pause: NX_KEYTYPE_PLAY
    (0x19, true, 17), // Next track: NX_KEYTYPE_NEXT
    (0x10, true, 18), // Previous track: NX_KEYTYPE_PREVIOUS
];

/// The system key type (`NX_KEYTYPE_*`) a scancode stands for on a Mac, if it is a media or sound key.
pub fn mac_system_key(scancode: u16, extended: bool) -> Option<u8> {
    MAC_SYSTEM_KEYS
        .iter()
        .find(|(s, e, _)| *s == scancode && *e == extended)
        .map(|(_, _, kind)| *kind)
}

/// The scancode for a Mac's system key event (the viewer: a media key pressed on the Mac).
pub fn scancode_from_mac_system_key(kind: u8) -> Option<(u16, bool)> {
    MAC_SYSTEM_KEYS
        .iter()
        .find(|(_, _, k)| *k == kind)
        .map(|(scancode, extended, _)| (*scancode, *extended))
}

/// How a character is typed on a keyboard layout: its key (scancode, set 1, and whether it is extended), and whether it
/// takes Shift or AltGr; letters, whose Shift Caps Lock turns round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyFor {
    pub scancode: u16,
    pub extended: bool,
    pub shift: bool,
    pub alt_gr: bool,
    pub letter: bool,
}

/// Left Shift, left Ctrl and right Alt (AltGr is the two: what a layout's AltGr key sends).
const SHIFT: (u16, bool) = (0x2A, false);
const CTRL: (u16, bool) = (0x1D, false);
const RIGHT_ALT: (u16, bool) = (0x38, true);

/// `text` as the key presses that type it, for screens that take keys only (Windows' sign-in, lock and UAC screens,
/// through the desktop helper; the user, 2026-12-03: an Android phone's keyboard sends text, and nothing it typed
/// showed at a locked PC's sign-in screen). `key_for` tells each character's key on that PC's layout (a line break
/// is Enter, a tab Tab; None: no key types it); with `caps_lock` on, letters take Shift the other way round. Each
/// character is pressed and let go with its modifiers around it. Also the number of characters left out.
pub fn text_as_keys(
    text: &str,
    caps_lock: bool,
    key_for: impl Fn(char) -> Option<KeyFor>,
) -> (Vec<queqiao_core::protocol::InputEvent>, usize) {
    let mut keys = Vec::new();
    let mut left_out = 0;
    let mut press = |(scancode, extended): (u16, bool), down: bool| {
        keys.push(queqiao_core::protocol::InputEvent::Key {
            scancode,
            extended,
            down,
        })
    };
    for c in text.chars() {
        if c == '\r' {
            continue;
        }
        let Some(key) = key_for(c) else {
            left_out += 1;
            continue;
        };
        let shift = key.shift != (caps_lock && key.letter);
        let mut held = Vec::new();
        if key.alt_gr {
            held.extend([CTRL, RIGHT_ALT]);
        }
        if shift {
            held.push(SHIFT);
        }
        for modifier in &held {
            press(*modifier, true);
        }
        press((key.scancode, key.extended), true);
        press((key.scancode, key.extended), false);
        for modifier in held.iter().rev() {
            press(*modifier, false);
        }
    }
    (keys, left_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text on a key-only screen: each character its key with Shift or AltGr around it, Caps Lock turning letters'
    /// Shift round, a carriage return skipped, what no key types counted.
    #[test]
    fn text_becomes_keys() {
        // A little of the US layout, and AltGr+Q for @ as on a German one.
        let layout = |c: char| -> Option<KeyFor> {
            let (scancode, shift, alt_gr, letter) = match c {
                'a' => (0x1E, false, false, true),
                'A' => (0x1E, true, false, true),
                '1' => (0x02, false, false, false),
                '!' => (0x02, true, false, false),
                '@' => (0x10, false, true, false),
                '\n' => (0x1C, false, false, false),
                _ => return None,
            };
            Some(KeyFor {
                scancode,
                extended: false,
                shift,
                alt_gr,
                letter,
            })
        };
        let key =
            |scancode: u16, extended: bool, down: bool| queqiao_core::protocol::InputEvent::Key {
                scancode,
                extended,
                down,
            };
        let (keys, left_out) = text_as_keys("aA!\r\n中", false, layout);
        assert_eq!(left_out, 1);
        assert_eq!(
            keys,
            vec![
                key(0x1E, false, true),
                key(0x1E, false, false),
                key(0x2A, false, true),
                key(0x1E, false, true),
                key(0x1E, false, false),
                key(0x2A, false, false),
                key(0x2A, false, true),
                key(0x02, false, true),
                key(0x02, false, false),
                key(0x2A, false, false),
                key(0x1C, false, true),
                key(0x1C, false, false),
            ]
        );
        // Caps Lock on: a and A swap their Shift; ! keeps it.
        let (keys, _) = text_as_keys("aA!", true, layout);
        assert_eq!(
            &keys[..3],
            &[
                key(0x2A, false, true),
                key(0x1E, false, true),
                key(0x1E, false, false)
            ]
        );
        assert_eq!(
            &keys[4..6],
            &[key(0x1E, false, true), key(0x1E, false, false)]
        );
        assert_eq!(keys[6], key(0x2A, false, true));
        // AltGr: Ctrl and right Alt held, let go the other way round.
        let (keys, _) = text_as_keys("@", false, layout);
        assert_eq!(
            keys,
            vec![
                key(0x1D, false, true),
                key(0x38, true, true),
                key(0x10, false, true),
                key(0x10, false, false),
                key(0x38, true, false),
                key(0x1D, false, false),
            ]
        );
    }

    #[test]
    fn common_keys_map_to_themselves() {
        assert_eq!(evdev_from_scancode(0x01, false), Some(1)); // Esc
        assert_eq!(evdev_from_scancode(0x1E, false), Some(30)); // A
        assert_eq!(evdev_from_scancode(0x1C, false), Some(28)); // Enter
        assert_eq!(evdev_from_scancode(0x1D, false), Some(29)); // left Ctrl
        assert_eq!(evdev_from_scancode(0x44, false), Some(68)); // F10
        assert_eq!(x11_keycode(0x1E, false), Some(38)); // A is X key code 38
    }

    #[test]
    fn extended_keys_differ_from_their_keypad_twins() {
        // The arrows and the keypad's 8/4/6/2 share scancodes; E0 tells them apart.
        assert_eq!(evdev_from_scancode(0x48, true), Some(103));
        assert_eq!(evdev_from_scancode(0x48, false), Some(0x48));
        assert_eq!(evdev_from_scancode(0x1D, true), Some(97));
        assert_eq!(evdev_from_scancode(0x5B, true), Some(125));
        assert_eq!(evdev_from_scancode(0x76, false), Some(194)); // F24
        // An extended scancode Linux does not have.
        assert_eq!(evdev_from_scancode(0x01, true), None);
    }

    #[test]
    fn both_ways_agree() {
        for code in 1..=255u16 {
            if let Some((scancode, extended)) = scancode_from_evdev(code) {
                assert_eq!(
                    evdev_from_scancode(scancode, extended),
                    Some(code),
                    "{code}"
                );
            }
        }
        for scancode in 1..=0x7Fu16 {
            for extended in [false, true] {
                if let Some(code) = evdev_from_scancode(scancode, extended) {
                    assert_eq!(
                        scancode_from_evdev(code),
                        Some((scancode, extended)),
                        "{scancode:#x} {extended}"
                    );
                }
            }
        }
    }

    #[test]
    fn mac_keys_by_their_place() {
        assert_eq!(mac_keycode_from_scancode(0x1E, false), Some(0x00)); // A
        assert_eq!(mac_keycode_from_scancode(0x2C, false), Some(0x06)); // Z
        assert_eq!(mac_keycode_from_scancode(0x0E, false), Some(0x33)); // Backspace: Delete
        assert_eq!(mac_keycode_from_scancode(0x53, true), Some(0x75)); // Delete: forward delete
        assert_eq!(mac_keycode_from_scancode(0x5B, true), Some(0x37)); // Windows: Command
        assert_eq!(mac_keycode_from_scancode(0x38, false), Some(0x3A)); // Alt: Option
        assert_eq!(mac_keycode_from_scancode(0x48, true), Some(0x7E)); // Up
        assert_eq!(mac_keycode_from_scancode(0x48, false), Some(0x5B)); // keypad 8
        assert_eq!(mac_keycode_from_scancode(0x1C, true), Some(0x4C)); // keypad Enter
        assert_eq!(mac_keycode_from_scancode(0x45, false), Some(0x47)); // Num Lock: Clear
        // ISO and JIS keys.
        assert_eq!(mac_keycode_from_scancode(0x56, false), Some(0x0A));
        assert_eq!(mac_keycode_from_scancode(0x7D, false), Some(0x5D));
        assert_eq!(mac_keycode_from_scancode(0x73, false), Some(0x5E));
        assert_eq!(mac_keycode_from_scancode(0x7E, false), Some(0x5F));
        assert_eq!(scancode_from_mac_keycode(0x66), Some((0x71, false))); // Eisu
        assert_eq!(scancode_from_mac_keycode(0x68), Some((0x72, false))); // Kana
        // F13-F20, and nothing past F20 (no Mac key).
        let f13_to_f20 = [0x69, 0x6B, 0x71, 0x6A, 0x40, 0x4F, 0x50, 0x5A];
        for (index, code) in f13_to_f20.into_iter().enumerate() {
            assert_eq!(
                scancode_from_mac_keycode(code),
                Some((0x64 + index as u16, false))
            );
        }
        assert_eq!(mac_keycode_from_scancode(0x6C, false), None); // F21
        assert_eq!(mac_keycode_from_scancode(0x76, false), None); // F24
        // Fn has no scancode; nor has a code no Mac key makes.
        assert_eq!(scancode_from_mac_keycode(0x3F), None);
        assert_eq!(scancode_from_mac_keycode(0x34), None);
        // A PC key without a Mac key goes as the one macOS makes of it, one way only.
        assert_eq!(mac_keycode_from_scancode(0x37, true), Some(0x69)); // Print Screen: F13
        assert_eq!(scancode_from_mac_keycode(0x69), Some((0x64, false))); // F13 stays F13
        assert_eq!(mac_keycode_from_scancode(0x79, false), Some(0x68)); // Henkan: Kana
    }

    #[test]
    fn mac_table_both_ways_agree() {
        let mut seen_codes = std::collections::HashSet::new();
        let mut seen_keys = std::collections::HashSet::new();
        for &(scancode, extended, code) in MAC_TABLE {
            assert!(code < 0x80, "{code:#x}");
            assert!(seen_codes.insert(code), "virtual key {code:#x} twice");
            assert!(
                seen_keys.insert((scancode, extended)),
                "{scancode:#x} {extended} twice"
            );
        }
        for code in 0..0x80u16 {
            if let Some((scancode, extended)) = scancode_from_mac_keycode(code) {
                assert_eq!(
                    mac_keycode_from_scancode(scancode, extended),
                    Some(code),
                    "{code:#x}"
                );
            }
        }
        for scancode in 1..=0x7Fu16 {
            for extended in [false, true] {
                let Some(code) = mac_keycode_from_scancode(scancode, extended) else {
                    continue;
                };
                let alias = MAC_ALIASES
                    .iter()
                    .any(|(s, e, _)| *s == scancode && *e == extended);
                if !alias {
                    assert_eq!(
                        scancode_from_mac_keycode(code),
                        Some((scancode, extended)),
                        "{scancode:#x} {extended}"
                    );
                }
            }
        }
        // An alias never hides a key of the table.
        for &(scancode, extended, _) in MAC_ALIASES {
            assert!(!seen_keys.contains(&(scancode, extended)));
        }
    }

    #[test]
    fn every_key_linux_has_a_mac_has_too_but_the_listed_ones() {
        // The keys a Mac has no stand-in for: Power, Sleep, Wake, the media keys (system keys instead), F21-F24, the
        // Korean keys' Hanja and Hangul share LANG2/LANG1 with Eisu and Kana.
        let without = [
            (0x5E, true),
            (0x5F, true),
            (0x63, true),
            (0x22, true),
            (0x24, true),
            (0x10, true),
            (0x19, true),
            (0x6C, false),
            (0x6D, false),
            (0x6E, false),
            (0x76, false),
        ];
        for scancode in 1..=0x7Fu16 {
            for extended in [false, true] {
                if evdev_from_scancode(scancode, extended).is_some()
                    && !without.contains(&(scancode, extended))
                {
                    assert!(
                        mac_keycode_from_scancode(scancode, extended).is_some(),
                        "{scancode:#x} {extended}"
                    );
                }
            }
        }
    }

    #[test]
    fn media_keys_are_system_keys() {
        assert_eq!(mac_system_key(0x22, true), Some(16)); // Play/Pause
        assert_eq!(mac_system_key(0x30, true), Some(0)); // Volume Up
        assert_eq!(mac_system_key(0x30, false), None); // B
        for &(scancode, extended, kind) in MAC_SYSTEM_KEYS {
            assert_eq!(
                scancode_from_mac_system_key(kind),
                Some((scancode, extended))
            );
        }
        assert_eq!(scancode_from_mac_system_key(2), None); // brightness: no scancode
    }
}
