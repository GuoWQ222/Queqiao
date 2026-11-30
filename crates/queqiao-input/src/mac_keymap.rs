//! A Mac's keyboard as the viewer sends it to the other PC: which key the Command keys stand for, and the Mac's own
//! shortcuts (Command+C copies there too). Pure data and a small state machine, so they are tested on every system;
//! the viewer on a Mac feeds it the virtual key codes of its key events ([`crate::scancode::MAC_TABLE`] gives the rest:
//! Option is Alt, Delete is Backspace, Fn+Delete is Delete).

use crate::scancode::scancode_from_mac_keycode;

/// What the Command keys send.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CommandKey {
    /// The Windows key (Super on Linux): Command is the key both keyboards have there by their HID usage.
    #[default]
    Windows,
    /// Ctrl, and the Mac's Control keys send the Windows key instead, so neither is lost.
    Control,
}

/// The viewer's choices for a Mac keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacKeyOptions {
    pub command: CommandKey,
    /// With `command` the Windows key: Command with one of [`MAC_SHORTCUT_KEYS`] goes as Ctrl with it, the
    /// shortcuts a Mac user's hands know (copy, paste, cut, select all, undo, find); Command alone or with any
    /// other key stays the Windows key.
    pub mac_shortcuts: bool,
}

impl Default for MacKeyOptions {
    fn default() -> Self {
        MacKeyOptions {
            command: CommandKey::Windows,
            mac_shortcuts: true,
        }
    }
}

/// The keys whose Command shortcut becomes a Ctrl shortcut (virtual key codes): C, V, X, A, Z, F.
pub const MAC_SHORTCUT_KEYS: [u16; 6] = [0x08, 0x09, 0x07, 0x00, 0x06, 0x03];

const COMMAND: u16 = 0x37;
const RIGHT_COMMAND: u16 = 0x36;
const CONTROL: u16 = 0x3B;
const RIGHT_CONTROL: u16 = 0x3E;
/// The virtual key code of Caps Lock.
pub const CAPS_LOCK: u16 = 0x39;

const CTRL: (u16, bool) = (0x1D, false);
const RIGHT_CTRL: (u16, bool) = (0x1D, true);
const WINDOWS: (u16, bool) = (0x5B, true);
const RIGHT_WINDOWS: (u16, bool) = (0x5C, true);

/// One key event for the other PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyOut {
    pub scancode: u16,
    pub extended: bool,
    pub down: bool,
}

impl KeyOut {
    fn new((scancode, extended): (u16, bool), down: bool) -> KeyOut {
        KeyOut {
            scancode,
            extended,
            down,
        }
    }
}

/// What a held Command key has become, with Mac shortcuts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    /// Down, nothing sent yet: the next key decides.
    Waiting,
    /// Sent as this key (Ctrl or the Windows key), down until Command goes up.
    Sent((u16, bool)),
}

/// Turns a Mac's key events into the other PC's key events.
#[derive(Debug)]
pub struct MacKeyMapper {
    options: MacKeyOptions,
    /// Each Mac key held down and the key sent for it (to let the same go).
    down: Vec<(u16, (u16, bool))>,
    /// A Command key held with Mac shortcuts on: which one, and what it became.
    command: Option<(u16, Held)>,
}

impl MacKeyMapper {
    pub fn new(options: MacKeyOptions) -> MacKeyMapper {
        MacKeyMapper {
            options,
            down: Vec::new(),
            command: None,
        }
    }

    pub fn options(&self) -> MacKeyOptions {
        self.options
    }

    /// A key of this Mac (its virtual key code) going down or up, as the events to send (none for a key the
    /// protocol has no scancode for, such as Fn). A key repeating while held goes again as a down.
    pub fn key(&mut self, code: u16, down: bool) -> Vec<KeyOut> {
        if !down {
            return self.up(code);
        }
        let is_command = matches!(code, COMMAND | RIGHT_COMMAND);
        if is_command && self.options.command == CommandKey::Windows && self.options.mac_shortcuts {
            // Held back until the next key shows what it is for.
            if self.command.is_none() {
                self.command = Some((code, Held::Waiting));
            }
            return Vec::new();
        }
        let Some(key) = self.translate(code) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some((command, Held::Waiting)) = self.command
            && !is_modifier(code)
        {
            let right = command == RIGHT_COMMAND;
            let sent = if MAC_SHORTCUT_KEYS.contains(&code) {
                if right { RIGHT_CTRL } else { CTRL }
            } else if right {
                RIGHT_WINDOWS
            } else {
                WINDOWS
            };
            out.push(KeyOut::new(sent, true));
            self.command = Some((command, Held::Sent(sent)));
        }
        if !self.down.iter().any(|(held, _)| *held == code) {
            self.down.push((code, key));
        }
        out.push(KeyOut::new(key, true));
        out
    }

    fn up(&mut self, code: u16) -> Vec<KeyOut> {
        if let Some((command, held)) = self.command
            && command == code
        {
            self.command = None;
            return match held {
                // Command pressed and let go alone: the Windows key tapped (the Start menu).
                Held::Waiting => {
                    let key = if code == RIGHT_COMMAND {
                        RIGHT_WINDOWS
                    } else {
                        WINDOWS
                    };
                    vec![KeyOut::new(key, true), KeyOut::new(key, false)]
                }
                Held::Sent(key) => vec![KeyOut::new(key, false)],
            };
        }
        match self.down.iter().position(|(held, _)| *held == code) {
            Some(at) => {
                let (_, key) = self.down.remove(at);
                vec![KeyOut::new(key, false)]
            }
            None => Vec::new(),
        }
    }

    /// Caps Lock: a Mac reports only that its state changed (one event per press), so each change is a press and
    /// release on the other PC.
    pub fn caps_lock_changed(&self) -> [KeyOut; 2] {
        let key = (0x3A, false);
        [KeyOut::new(key, true), KeyOut::new(key, false)]
    }

    /// Every key this mapper holds down on the other PC, let go (the window lost the keyboard).
    pub fn release_all(&mut self) -> Vec<KeyOut> {
        let mut out: Vec<KeyOut> = self
            .down
            .drain(..)
            .map(|(_, key)| KeyOut::new(key, false))
            .collect();
        if let Some((_, Held::Sent(key))) = self.command.take() {
            out.push(KeyOut::new(key, false));
        }
        out
    }

    /// The scancode a Mac key stands for under the options.
    fn translate(&self, code: u16) -> Option<(u16, bool)> {
        if self.options.command == CommandKey::Control {
            match code {
                COMMAND => return Some(CTRL),
                RIGHT_COMMAND => return Some(RIGHT_CTRL),
                CONTROL => return Some(WINDOWS),
                RIGHT_CONTROL => return Some(RIGHT_WINDOWS),
                _ => {}
            }
        }
        scancode_from_mac_keycode(code)
    }
}

/// Shift, Option, Control, Command, Caps Lock, Fn: keys that do not decide what a held Command is for.
fn is_modifier(code: u16) -> bool {
    (0x36..=0x3F).contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: u16 = 0x08;
    const TAB: u16 = 0x30;
    const SHIFT: u16 = 0x38;
    const OPTION: u16 = 0x3A;

    fn keys(out: &[KeyOut]) -> Vec<(u16, bool, bool)> {
        out.iter()
            .map(|k| (k.scancode, k.extended, k.down))
            .collect()
    }

    #[test]
    fn command_c_copies_as_ctrl_c() {
        let mut mapper = MacKeyMapper::new(MacKeyOptions::default());
        assert!(mapper.key(COMMAND, true).is_empty());
        assert_eq!(
            keys(&mapper.key(C, true)),
            [(0x1D, false, true), (0x2E, false, true)]
        );
        assert_eq!(keys(&mapper.key(C, false)), [(0x2E, false, false)]);
        // C again while Command is still held: Ctrl is still down.
        assert_eq!(keys(&mapper.key(C, true)), [(0x2E, false, true)]);
        assert_eq!(keys(&mapper.key(C, false)), [(0x2E, false, false)]);
        assert_eq!(keys(&mapper.key(COMMAND, false)), [(0x1D, false, false)]);
    }

    #[test]
    fn command_with_other_keys_is_the_windows_key() {
        let mut mapper = MacKeyMapper::new(MacKeyOptions::default());
        mapper.key(COMMAND, true);
        assert_eq!(
            keys(&mapper.key(TAB, true)),
            [(0x5B, true, true), (0x0F, false, true)]
        );
        mapper.key(TAB, false);
        assert_eq!(keys(&mapper.key(COMMAND, false)), [(0x5B, true, false)]);
        // Alone: the Windows key tapped.
        mapper.key(COMMAND, true);
        assert_eq!(
            keys(&mapper.key(COMMAND, false)),
            [(0x5B, true, true), (0x5B, true, false)]
        );
    }

    #[test]
    fn modifiers_wait_with_command() {
        // Command+Shift+Z (redo): Shift goes at once, Z decides.
        let mut mapper = MacKeyMapper::new(MacKeyOptions::default());
        mapper.key(COMMAND, true);
        assert_eq!(keys(&mapper.key(SHIFT, true)), [(0x2A, false, true)]);
        assert_eq!(
            keys(&mapper.key(0x06, true)),
            [(0x1D, false, true), (0x2C, false, true)]
        );
        // Option is Alt.
        assert_eq!(keys(&mapper.key(OPTION, true)), [(0x38, false, true)]);
        let released = keys(&mapper.release_all());
        assert_eq!(released.len(), 4);
        assert!(released.contains(&(0x1D, false, false)));
        assert!(mapper.release_all().is_empty());
    }

    #[test]
    fn without_mac_shortcuts_command_is_plainly_windows() {
        let mut mapper = MacKeyMapper::new(MacKeyOptions {
            command: CommandKey::Windows,
            mac_shortcuts: false,
        });
        assert_eq!(keys(&mapper.key(COMMAND, true)), [(0x5B, true, true)]);
        assert_eq!(keys(&mapper.key(C, true)), [(0x2E, false, true)]);
        assert_eq!(keys(&mapper.key(RIGHT_COMMAND, true)), [(0x5C, true, true)]);
    }

    #[test]
    fn command_as_control_swaps_the_two() {
        let mut mapper = MacKeyMapper::new(MacKeyOptions {
            command: CommandKey::Control,
            mac_shortcuts: true,
        });
        assert_eq!(keys(&mapper.key(COMMAND, true)), [(0x1D, false, true)]);
        assert_eq!(keys(&mapper.key(CONTROL, true)), [(0x5B, true, true)]);
        assert_eq!(keys(&mapper.key(RIGHT_COMMAND, true)), [(0x1D, true, true)]);
        assert_eq!(keys(&mapper.key(COMMAND, false)), [(0x1D, false, false)]);
    }

    #[test]
    fn mac_keys_by_their_meaning() {
        let mut mapper = MacKeyMapper::new(MacKeyOptions::default());
        // Delete is Backspace, forward delete is Delete; Fn sends nothing.
        assert_eq!(keys(&mapper.key(0x33, true)), [(0x0E, false, true)]);
        assert_eq!(keys(&mapper.key(0x75, true)), [(0x53, true, true)]);
        assert!(mapper.key(0x3F, true).is_empty());
        assert!(mapper.key(0x3F, false).is_empty());
        // A key let go that was never sent down sends nothing.
        assert!(mapper.key(0x00, false).is_empty());
        assert_eq!(
            keys(&mapper.caps_lock_changed()),
            [(0x3A, false, true), (0x3A, false, false)]
        );
    }
}
