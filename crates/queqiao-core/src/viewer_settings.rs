//! The viewer's settings file, `%APPDATA%\Queqiao\viewer_settings.json` (Linux: `~/.config/queqiao`): the session
//! window's keys ([`crate::hotkeys::Keys`]) and how its sessions reach the other PC ([`RelayChoice`]). Each part is
//! changed on its own: the rest of the file stays as it was, fields of a later version too.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How the viewer's sessions reach the other PC (the user, 2026-11-29: "I suggest add a relay server toggle and a
/// server option in the control panel"). The session window's control center (its Network group) changes it for the
/// session at once and keeps it for the next ones. The test switches `network:relay` and `relay:<name or IP>`
/// (QUEQIAO_FORCE, `--force`) go over it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayChoice {
    /// Always through a relay server: this PC offers no direct path. Off: direct when possible, a relay when not.
    #[serde(default)]
    pub always: bool,
    /// The relay server asked for first, by the name the account server gives it ("los-angeles-1"). Empty:
    /// automatic, the account server's choice (the one nearest to both PCs with room).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
}

impl RelayChoice {
    /// As kept (automatic, without a settings file).
    pub fn load() -> RelayChoice {
        load().relay
    }

    pub fn save(&self) -> Result<(), String> {
        change(|stored| stored.relay = self.clone())
    }
}

/// A Mac viewer's keyboard (used on macOS only; Settings > Keyboard there changes it, a session window reads it as it
/// opens). The keys themselves go by their place (Command is the Windows key, Option Alt); these change that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacKeyboard {
    /// The system's shortcuts (Cmd+Tab, Cmd+Space, Mission Control's keys) go to the other PC while the session window
    /// is in front, through an event tap (Accessibility and Input Monitoring). Off: they work on the Mac.
    #[serde(default)]
    pub system_shortcuts: bool,
    /// Cmd+C, V, X, Z, A and F are Ctrl+C... on the other PC; Command with other keys, or alone, the Windows key.
    #[serde(default = "mac_shortcuts_default")]
    pub mac_shortcuts: bool,
    /// The Command key is Ctrl on the other PC, always.
    #[serde(default)]
    pub command_as_ctrl: bool,
}

fn mac_shortcuts_default() -> bool {
    true
}

impl Default for MacKeyboard {
    fn default() -> MacKeyboard {
        MacKeyboard {
            system_shortcuts: false,
            mac_shortcuts: mac_shortcuts_default(),
            command_as_ctrl: false,
        }
    }
}

impl MacKeyboard {
    pub fn load() -> MacKeyboard {
        load().mac_keyboard
    }

    pub fn save(&self) -> Result<(), String> {
        change(|stored| stored.mac_keyboard = *self)
    }

    fn is_default(&self) -> bool {
        *self == MacKeyboard::default()
    }
}

/// The file's parts. What this version does not know is kept as it was (a later version's settings).
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Stored {
    #[serde(default)]
    pub(crate) keys: crate::hotkeys::Keys,
    #[serde(default)]
    pub(crate) relay: RelayChoice,
    /// Written only once changed: the file of a Windows or Linux viewer stays as it was.
    #[serde(default, skip_serializing_if = "MacKeyboard::is_default")]
    pub(crate) mac_keyboard: MacKeyboard,
    #[serde(flatten)]
    others: serde_json::Map<String, serde_json::Value>,
}

fn file() -> Option<PathBuf> {
    crate::config_folder()
        .ok()
        .map(|folder| folder.join("viewer_settings.json"))
}

/// The settings as kept; the defaults where there is no file or it cannot be read.
pub(crate) fn load() -> Stored {
    file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Stored>(&text).ok())
        .unwrap_or_default()
}

/// Changes one part (`change`) and writes the file again with the others as they were.
pub(crate) fn change(change: impl FnOnce(&mut Stored)) -> Result<(), String> {
    let path = file().ok_or("no settings folder")?;
    let mut stored = load();
    change(&mut stored);
    let text = serde_json::to_string_pretty(&stored).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file from before the relay choice (keys only) reads as automatic; each part is written with the other kept,
    /// and a later version's fields survive.
    #[test]
    fn each_part_keeps_the_others() {
        let earlier: Stored = serde_json::from_str(
            r#"{"keys":{"full_screen":"Ctrl+Alt+F","game_mouse":"Ctrl+Alt+M"}}"#,
        )
        .unwrap();
        assert_eq!(earlier.relay, RelayChoice::default());
        assert_eq!(earlier.keys.full_screen, "Ctrl+Alt+F");
        let mut stored: Stored = serde_json::from_str(
            r#"{"keys":{"boss_key":"Ctrl+Alt+H"},"relay":{"always":true,"server":"los-angeles-2"},"later":{"x":1}}"#,
        )
        .unwrap();
        assert_eq!(
            stored.relay,
            RelayChoice {
                always: true,
                server: "los-angeles-2".into()
            }
        );
        stored.relay = RelayChoice::default();
        let text = serde_json::to_string(&stored).unwrap();
        let again: Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(again.keys.boss_key, "Ctrl+Alt+H");
        assert_eq!(again.relay, RelayChoice::default());
        assert!(text.contains(r#""later":{"x":1}"#), "{text}");
        // Automatic is kept without a server name.
        assert!(!text.contains("server"), "{text}");
        // A Mac's keyboard options: the defaults where the file has none, and not written while they are.
        assert_eq!(again.mac_keyboard, MacKeyboard::default());
        assert!(again.mac_keyboard.mac_shortcuts && !again.mac_keyboard.system_shortcuts);
        assert!(!text.contains("mac_keyboard"), "{text}");
        let changed = Stored {
            mac_keyboard: MacKeyboard {
                system_shortcuts: true,
                ..MacKeyboard::default()
            },
            ..again
        };
        let text = serde_json::to_string(&changed).unwrap();
        let read: Stored = serde_json::from_str(&text).unwrap();
        assert!(read.mac_keyboard.system_shortcuts && read.mac_keyboard.mac_shortcuts);
    }
}
