//! The session window's own keys, which the person can change ("Hotkeys..." in the session menu): full screen, game
//! mouse, and the boss key (hides the session window and its sound at once, from anywhere; again to bring it back).
//! A key is Ctrl and/or Alt (Shift may be added) with one other key, written as "Ctrl+Alt+F"; it is never sent to
//! the other PC. Kept in `%APPDATA%\Queqiao\viewer_settings.json` (Linux: `~/.config/queqiao`); the session window reads
//! them as it opens, the main window's Settings (Keyboard) shows and changes them.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Scancodes (set 1) of Ctrl, Alt and Shift, left and right (right Ctrl and Alt carry the extended flag).
const CTRL: u16 = 0x1D;
const ALT: u16 = 0x38;
const LEFT_SHIFT: u16 = 0x2A;
const RIGHT_SHIFT: u16 = 0x36;

/// Keys by name: (name, scancode, extended).
const KEYS: &[(&str, u16, bool)] = &[
    ("Enter", 0x1C, false),
    ("Space", 0x39, false),
    ("Tab", 0x0F, false),
    ("Backspace", 0x0E, false),
    ("Insert", 0x52, true),
    ("Delete", 0x53, true),
    ("Home", 0x47, true),
    ("End", 0x4F, true),
    ("PageUp", 0x49, true),
    ("PageDown", 0x51, true),
    ("Up", 0x48, true),
    ("Down", 0x50, true),
    ("Left", 0x4B, true),
    ("Right", 0x4D, true),
    ("F1", 0x3B, false),
    ("F2", 0x3C, false),
    ("F3", 0x3D, false),
    ("F4", 0x3E, false),
    ("F5", 0x3F, false),
    ("F6", 0x40, false),
    ("F7", 0x41, false),
    ("F8", 0x42, false),
    ("F9", 0x43, false),
    ("F10", 0x44, false),
    ("F11", 0x57, false),
    ("F12", 0x58, false),
    ("1", 0x02, false),
    ("2", 0x03, false),
    ("3", 0x04, false),
    ("4", 0x05, false),
    ("5", 0x06, false),
    ("6", 0x07, false),
    ("7", 0x08, false),
    ("8", 0x09, false),
    ("9", 0x0A, false),
    ("0", 0x0B, false),
    ("Q", 0x10, false),
    ("W", 0x11, false),
    ("E", 0x12, false),
    ("R", 0x13, false),
    ("T", 0x14, false),
    ("Y", 0x15, false),
    ("U", 0x16, false),
    ("I", 0x17, false),
    ("O", 0x18, false),
    ("P", 0x19, false),
    ("A", 0x1E, false),
    ("S", 0x1F, false),
    ("D", 0x20, false),
    ("F", 0x21, false),
    ("G", 0x22, false),
    ("H", 0x23, false),
    ("J", 0x24, false),
    ("K", 0x25, false),
    ("L", 0x26, false),
    ("Z", 0x2C, false),
    ("X", 0x2D, false),
    ("C", 0x2E, false),
    ("V", 0x2F, false),
    ("B", 0x30, false),
    ("N", 0x31, false),
    ("M", 0x32, false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub scancode: u16,
    pub extended: bool,
}

impl Hotkey {
    /// "Ctrl+Alt+Enter" and the like (case does not matter); None unless it has Ctrl or Alt and one known key.
    pub fn parse(text: &str) -> Option<Hotkey> {
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        let mut key: Option<(u16, bool)> = None;
        for part in text.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                name => {
                    let found = KEYS
                        .iter()
                        .find(|(known, _, _)| known.eq_ignore_ascii_case(name))?;
                    if key.replace((found.1, found.2)).is_some() {
                        return None;
                    }
                }
            }
        }
        let (scancode, extended) = key?;
        (ctrl || alt).then_some(Hotkey {
            ctrl,
            alt,
            shift,
            scancode,
            extended,
        })
    }

    pub fn text(&self) -> String {
        let name = KEYS
            .iter()
            .find(|(_, scancode, extended)| {
                *scancode == self.scancode && *extended == self.extended
            })
            .map_or("?", |(name, _, _)| name);
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        parts.push(name);
        parts.join("+")
    }

    /// Whether this key going down (with these keys held) is this hotkey. Enter is either Enter.
    pub fn matches(&self, scancode: u16, extended: bool, held: &HashSet<(u16, bool)>) -> bool {
        let held_code = |code: u16| held.iter().any(|(held, _)| *held == code);
        let same_key = scancode == self.scancode && (extended == self.extended || scancode == 0x1C);
        same_key
            && held_code(CTRL) == self.ctrl
            && held_code(ALT) == self.alt
            && (held_code(LEFT_SHIFT) || held_code(RIGHT_SHIFT)) == self.shift
    }
}

/// The keys as kept: names, so the file reads as the menu does. An empty boss key: none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    #[serde(default = "default_full_screen")]
    pub full_screen: String,
    #[serde(default = "default_game_mouse")]
    pub game_mouse: String,
    #[serde(default)]
    pub boss_key: String,
    /// That PC's previous and next screen (the user, 2026-12-01: as other remote-control software, Ctrl+Alt+Left
    /// and Ctrl+Alt+Right).
    #[serde(default = "default_previous_screen")]
    pub previous_screen: String,
    #[serde(default = "default_next_screen")]
    pub next_screen: String,
    /// Which defaults the keys were kept with: none (0) before full screen became Ctrl+Alt+F (the user, 2026-12-02:
    /// "Ctrl+Alt+F should toggle fullscreen on/off"); [`Keys::migrate`] moves such a file on.
    #[serde(default)]
    pub version: u8,
}

/// [`Keys::version`] of this program's defaults.
pub const KEYS_VERSION: u8 = 1;

/// Full screen's key before [`KEYS_VERSION`] 1, kept in every file a viewer wrote since (the file keeps all keys).
const OLD_FULL_SCREEN: &str = "Ctrl+Alt+Enter";

fn default_full_screen() -> String {
    "Ctrl+Alt+F".into()
}

fn default_game_mouse() -> String {
    "Ctrl+Alt+M".into()
}

fn default_previous_screen() -> String {
    "Ctrl+Alt+Left".into()
}

fn default_next_screen() -> String {
    "Ctrl+Alt+Right".into()
}

impl Default for Keys {
    fn default() -> Keys {
        Keys {
            full_screen: default_full_screen(),
            game_mouse: default_game_mouse(),
            boss_key: String::new(),
            previous_screen: default_previous_screen(),
            next_screen: default_next_screen(),
            version: KEYS_VERSION,
        }
    }
}

impl Keys {
    /// Keys kept before full screen became Ctrl+Alt+F: the old default goes over to the new one (a key the person
    /// chose stays theirs). Then marked as of this version, so a Ctrl+Alt+Enter chosen later stays too.
    pub fn migrate(&mut self) {
        if self.version < 1 && self.full_screen == OLD_FULL_SCREEN {
            self.full_screen = default_full_screen();
        }
        self.version = self.version.max(KEYS_VERSION);
    }

    pub fn load() -> Keys {
        crate::viewer_settings::load().keys
    }

    /// Kept in the settings file with its other parts as they were (the relay choice, crate::viewer_settings).
    pub fn save(&self) -> Result<(), String> {
        crate::viewer_settings::change(|stored| stored.keys = self.clone())
    }

    pub fn full_screen(&self) -> Hotkey {
        Hotkey::parse(&self.full_screen)
            .or_else(|| Hotkey::parse(&default_full_screen()))
            .expect("the default parses")
    }

    pub fn game_mouse(&self) -> Hotkey {
        Hotkey::parse(&self.game_mouse)
            .or_else(|| Hotkey::parse(&default_game_mouse()))
            .expect("the default parses")
    }

    pub fn boss_key(&self) -> Option<Hotkey> {
        Hotkey::parse(&self.boss_key)
    }

    pub fn previous_screen(&self) -> Hotkey {
        Hotkey::parse(&self.previous_screen)
            .or_else(|| Hotkey::parse(&default_previous_screen()))
            .expect("the default parses")
    }

    pub fn next_screen(&self) -> Hotkey {
        Hotkey::parse(&self.next_screen)
            .or_else(|| Hotkey::parse(&default_next_screen()))
            .expect("the default parses")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_read_back() {
        for text in [
            "Ctrl+Alt+Enter",
            "Ctrl+Alt+M",
            "Ctrl+Shift+F12",
            "Alt+Home",
            "Ctrl+Alt+Shift+9",
        ] {
            assert_eq!(Hotkey::parse(text).unwrap().text(), text);
        }
        assert_eq!(
            Hotkey::parse(" ctrl + alt + m ").unwrap().text(),
            "Ctrl+Alt+M"
        );
        let home = Hotkey::parse("Alt+Home").unwrap();
        assert!(home.extended && home.scancode == 0x47);
    }

    #[test]
    fn plain_or_unknown_keys_are_refused() {
        for text in [
            "",
            "M",
            "Shift+M",
            "Ctrl+Alt",
            "Ctrl+Alt+M+N",
            "Ctrl+Alt+Foo",
            "Ctrl+Win+M",
        ] {
            assert_eq!(Hotkey::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn matches_with_exactly_its_modifiers() {
        let key = Hotkey::parse("Ctrl+Alt+M").unwrap();
        let held = |codes: &[(u16, bool)]| codes.iter().copied().collect::<HashSet<_>>();
        assert!(key.matches(0x32, false, &held(&[(CTRL, false), (ALT, false)])));
        // Right Ctrl and right Alt count too.
        assert!(key.matches(0x32, false, &held(&[(CTRL, true), (ALT, true)])));
        assert!(!key.matches(0x32, false, &held(&[(CTRL, false)])));
        assert!(!key.matches(
            0x32,
            false,
            &held(&[(CTRL, false), (ALT, false), (LEFT_SHIFT, false)])
        ));
        assert!(!key.matches(0x31, false, &held(&[(CTRL, false), (ALT, false)])));
        // Either Enter.
        let enter = Hotkey::parse("Ctrl+Alt+Enter").unwrap();
        assert!(enter.matches(0x1C, true, &held(&[(CTRL, false), (ALT, false)])));
    }

    #[test]
    fn missing_or_broken_settings_fall_back() {
        let mut keys: Keys = serde_json::from_str("{}").unwrap();
        keys.migrate();
        assert_eq!(keys, Keys::default());
        let broken = Keys {
            full_screen: "nonsense".into(),
            game_mouse: "M".into(),
            boss_key: "also nonsense".into(),
            previous_screen: "Left".into(),
            next_screen: String::new(),
            version: KEYS_VERSION,
        };
        assert_eq!(broken.full_screen().text(), "Ctrl+Alt+F");
        assert_eq!(broken.game_mouse().text(), "Ctrl+Alt+M");
        assert_eq!(broken.boss_key(), None);
        assert_eq!(broken.previous_screen().text(), "Ctrl+Alt+Left");
        assert_eq!(broken.next_screen().text(), "Ctrl+Alt+Right");
        // Keys kept before the screen keys existed: theirs, and the screen keys' defaults.
        let older: Keys = serde_json::from_str(
            r#"{"full_screen":"Ctrl+Alt+F","game_mouse":"Ctrl+Alt+G","boss_key":""}"#,
        )
        .unwrap();
        assert_eq!(older.full_screen().text(), "Ctrl+Alt+F");
        assert_eq!(older.previous_screen().text(), "Ctrl+Alt+Left");
        assert_eq!(older.next_screen().text(), "Ctrl+Alt+Right");
    }

    /// A file kept with the old full-screen default (Ctrl+Alt+Enter) gets Ctrl+Alt+F; a key the person chose, or a
    /// Ctrl+Alt+Enter chosen once the file is of this version, stays.
    #[test]
    fn the_old_full_screen_default_becomes_ctrl_alt_f() {
        let mut old: Keys = serde_json::from_str(
            r#"{"full_screen":"Ctrl+Alt+Enter","game_mouse":"Ctrl+Alt+M","boss_key":""}"#,
        )
        .unwrap();
        assert_eq!(old.version, 0);
        old.migrate();
        assert_eq!(old.full_screen().text(), "Ctrl+Alt+F");
        assert_eq!(old.version, KEYS_VERSION);
        let mut chosen: Keys = serde_json::from_str(r#"{"full_screen":"Ctrl+Shift+F12"}"#).unwrap();
        chosen.migrate();
        assert_eq!(chosen.full_screen().text(), "Ctrl+Shift+F12");
        let mut kept: Keys = serde_json::from_str(&format!(
            r#"{{"full_screen":"Ctrl+Alt+Enter","version":{KEYS_VERSION}}}"#
        ))
        .unwrap();
        kept.migrate();
        assert_eq!(kept.full_screen().text(), "Ctrl+Alt+Enter");
        // No file: this version's defaults.
        assert_eq!(Keys::default().full_screen().text(), "Ctrl+Alt+F");
        let fresh: Keys = serde_json::from_str("{}").unwrap();
        assert_eq!(fresh.version, 0);
    }

    /// The screen keys are the arrow keys (extended), not the number pad's 4 and 6 with Num Lock off.
    #[test]
    fn the_screen_keys_are_the_arrows() {
        let keys = Keys::default();
        let held: HashSet<(u16, bool)> = [(CTRL, false), (ALT, false)].into_iter().collect();
        assert!(keys.previous_screen().matches(0x4B, true, &held));
        assert!(keys.next_screen().matches(0x4D, true, &held));
        assert!(!keys.previous_screen().matches(0x4B, false, &held));
        assert!(!keys.next_screen().matches(0x4B, true, &held));
        let ctrl_only: HashSet<(u16, bool)> = [(CTRL, false)].into_iter().collect();
        assert!(!keys.next_screen().matches(0x4D, true, &ctrl_only));
    }
}
