//! The keys a Mac's session window sends, after the person's keyboard options (Settings > Keyboard on a Mac,
//! `queqiao_core::viewer_settings::MacKeyboard`). The keys themselves come through queqiao_input's macOS table, which
//! pairs keys by their place: Command is the Windows key, Option is Alt, Delete is Backspace, Fn+Delete is Delete. On
//! top of that:
//! - "Use Mac shortcuts": Command with C, V, X, Z, A or F becomes Ctrl with it on the other PC, so copying and pasting
//!   work with the Mac's own keys; Command with anything else, or alone, stays the Windows key (Cmd+Tab's Alt+Tab
//!   is the system shortcut's own option). Command's press is held back until the next key says which it is.
//! - "Command key is Ctrl": Command is always Ctrl there.
//!
//! Pure logic, tested on every system; the session window (mac/window.rs) runs every key through it.

use queqiao_core::viewer_settings::MacKeyboard;
use queqiao_input::scancode::scancode_from_mac_keycode;

/// A key by scancode and extended flag.
pub(crate) type Key = (u16, bool);

const LEFT_WINDOWS: Key = (0x5B, true);
const RIGHT_WINDOWS: Key = (0x5C, true);
const LEFT_CTRL: Key = (0x1D, false);
const RIGHT_CTRL: Key = (0x1D, true);

/// The modifiers that may come between Command and its letter (Cmd+Shift+Z) without deciding what Command is.
const MODIFIERS: [Key; 6] = [
    (0x2A, false),
    (0x36, false),
    LEFT_CTRL,
    RIGHT_CTRL,
    (0x38, false),
    (0x38, true),
];

/// The letters whose Command shortcut is Ctrl's on the other PC: C, V, X, Z, A, F.
const SHORTCUT_LETTERS: [Key; 6] = [
    (0x2E, false),
    (0x2F, false),
    (0x2D, false),
    (0x2C, false),
    (0x1E, false),
    (0x21, false),
];

fn is_command(key: Key) -> bool {
    key == LEFT_WINDOWS || key == RIGHT_WINDOWS
}

/// The Ctrl key on the same side as Command `key`.
fn ctrl_for(key: Key) -> Key {
    if key == RIGHT_WINDOWS {
        RIGHT_CTRL
    } else {
        LEFT_CTRL
    }
}

/// Where the Command key held stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Up,
    /// Down, not sent yet: the next key decides.
    Pending(Key),
    /// Sent as the Windows key.
    Windows(Key),
    /// Sent as Ctrl (a Mac shortcut).
    Ctrl(Key),
}

/// The keys to send for the keys pressed and let go, by the options.
#[derive(Clone, Debug)]
pub(crate) struct KeyMapper {
    options: MacKeyboard,
    command: Command,
    /// Left/right Command bits last observed on the keyboard. A key equivalent can be the first event after focus.
    command_sides: u64,
    next_options: MacKeyboard,
}

impl KeyMapper {
    pub(crate) fn new(options: MacKeyboard) -> KeyMapper {
        KeyMapper {
            options,
            command: Command::Up,
            command_sides: 0,
            next_options: options,
        }
    }

    /// The window lost the keyboard: what was held is forgotten (the session lets go of the keys it sent).
    pub(crate) fn reset(&mut self) {
        self.command = Command::Up;
        self.command_sides = 0;
    }

    /// Keep an in-progress chord paired with the mode in which its Command went down.
    pub(crate) fn configure(&mut self, mut options: MacKeyboard, remote_mac: bool) {
        options.mac_shortcuts &= !remote_mac;
        self.next_options = options;
    }

    /// Both AppKit and the optional event tap supply flags on each key. A Command chord can start before this
    /// window takes focus, and some keyboards supply the aggregate Command flag alone. Reconcile it before the key.
    pub(crate) fn event(&mut self, code: u16, flags: u64, down: Option<bool>) -> Vec<(Key, bool)> {
        const COMMAND: u64 = 0x0010_0000;
        const LEFT: u64 = 0x08;
        const RIGHT: u64 = 0x10;
        let mut sides = flags & (LEFT | RIGHT);
        if sides == 0 && flags & COMMAND != 0 {
            sides = match (down, code, self.command_sides) {
                (_, _, held) if held != 0 => held,
                (None, 0x36, _) => RIGHT,
                _ => LEFT,
            };
        }
        if self.command_sides == 0 {
            self.options = self.next_options;
        }
        let old = std::mem::replace(&mut self.command_sides, sides);
        let mut out = Vec::new();
        for (bit, key) in [(LEFT, LEFT_WINDOWS), (RIGHT, RIGHT_WINDOWS)] {
            if (old ^ sides) & bit != 0 {
                out.extend(self.key(key, sides & bit != 0));
            }
        }
        if !matches!(code, 0x36 | 0x37) {
            if let Some(down) = down {
                if let Some(key) = scancode_from_mac_keycode(code) {
                    out.extend(self.key(key, down));
                }
            } else {
                for (modifier, down) in modifier_change(code, flags) {
                    if let Some(key) = scancode_from_mac_keycode(modifier) {
                        out.extend(self.key(key, down));
                    }
                }
            }
        }
        out
    }

    /// The keys (scancode, extended, down) to send for `key` going down or up.
    pub(crate) fn key(&mut self, key: Key, down: bool) -> Vec<(Key, bool)> {
        if is_command(key) {
            if self.options.command_as_ctrl {
                return vec![(ctrl_for(key), down)];
            }
            if !self.options.mac_shortcuts {
                return vec![(key, down)];
            }
            return self.command_key(key, down);
        }
        if self.options.command_as_ctrl || !self.options.mac_shortcuts {
            return vec![(key, down)];
        }
        let letter = SHORTCUT_LETTERS.contains(&key);
        let modifier = MODIFIERS.contains(&key);
        match self.command {
            Command::Up => vec![(key, down)],
            Command::Pending(held) if down && letter => {
                self.command = Command::Ctrl(held);
                vec![(ctrl_for(held), true), (key, true)]
            }
            Command::Pending(held) if down && !modifier => {
                self.command = Command::Windows(held);
                vec![(held, true), (key, true)]
            }
            Command::Ctrl(held) if down && !letter && !modifier => {
                self.command = Command::Windows(held);
                vec![(ctrl_for(held), false), (held, true), (key, true)]
            }
            Command::Windows(held) if down && letter => {
                self.command = Command::Ctrl(held);
                vec![(held, false), (ctrl_for(held), true), (key, true)]
            }
            _ => vec![(key, down)],
        }
    }

    fn command_key(&mut self, key: Key, down: bool) -> Vec<(Key, bool)> {
        match (self.command, down) {
            (Command::Up, true) => {
                self.command = Command::Pending(key);
                Vec::new()
            }
            // The other Command key while one is held: it adds nothing.
            (_, true) => Vec::new(),
            (Command::Pending(held), false) if held == key => {
                self.command = Command::Up;
                vec![(key, true), (key, false)]
            }
            (Command::Windows(held), false) if held == key => {
                self.command = Command::Up;
                vec![(key, false)]
            }
            (Command::Ctrl(held), false) if held == key => {
                self.command = Command::Up;
                vec![(ctrl_for(key), false)]
            }
            (_, false) => Vec::new(),
        }
    }
}

/// macOS's virtual key codes of the modifier keys, and the bit of each in an event's device-dependent modifier flags
/// (IOKit's NX_DEVICE*KEYMASK): which key of a pair went down or up comes only from these.
const MODIFIER_BITS: [(u16, u64); 8] = [
    (0x3B, 0x0001), // Control
    (0x38, 0x0002), // Shift
    (0x3C, 0x0004), // right Shift
    (0x37, 0x0008), // Command
    (0x36, 0x0010), // right Command
    (0x3A, 0x0020), // Option
    (0x3D, 0x0040), // right Option
    (0x3E, 0x2000), // right Control
];
/// Caps Lock's key code: macOS reports its state turning over, not the key's press and release.
const CAPS_LOCK: u16 = 0x39;

/// What a "flags changed" event (a modifier key went down or up) means: the key codes going down (true) or up, by the
/// event's key code and its modifier flags. Caps Lock gives a press and a release each time it turns over, so that
/// the other PC turns its own over too.
pub(crate) fn modifier_change(keycode: u16, flags: u64) -> Vec<(u16, bool)> {
    if keycode == CAPS_LOCK {
        return vec![(keycode, true), (keycode, false)];
    }
    MODIFIER_BITS
        .iter()
        .find(|(code, _)| *code == keycode)
        .map(|(code, bit)| vec![(*code, flags & bit != 0)])
        .unwrap_or_default()
}

/// Wheel turns in the protocol's units (120 a notch, as Windows'), from a Mac's scroll deltas: precise ones (a
/// trackpad, a Magic Mouse) are points, 48 of them a notch (three lines of 16); a plain wheel's are lines, a notch
/// each. What is left under a unit is kept for the next event.
#[derive(Clone, Debug, Default)]
pub(crate) struct Wheel {
    rest: (f64, f64),
}

impl Wheel {
    /// A new gesture began (a trackpad's touch): nothing left from the one before.
    pub(crate) fn begin(&mut self) {
        self.rest = (0.0, 0.0);
    }

    /// The protocol's (vertical, horizontal) deltas for a scroll by (dx, dy): positive away from the person and to
    /// the right, as macOS's own scrolling moves the page (its "natural" setting is in the deltas already).
    pub(crate) fn scroll(&mut self, dx: f64, dy: f64, precise: bool) -> (i16, i16) {
        let unit = if precise { 120.0 / 48.0 } else { 120.0 };
        self.rest.0 += dy * unit;
        self.rest.1 -= dx * unit;
        let take = |rest: &mut f64| {
            let whole = rest.trunc().clamp(f64::from(i16::MIN), f64::from(i16::MAX));
            *rest -= whole;
            whole as i16
        };
        (take(&mut self.rest.0), take(&mut self.rest.1))
    }
}

/// How much a pinch grows the picture for one notch of the wheel with Ctrl: 15 %, about one of a browser's zoom
/// steps.
const PINCH_NOTCH: f64 = 1.15;

/// A trackpad's pinch as Windows' touchpads send theirs to the programs there: Ctrl held while it goes on, and the
/// wheel turned a notch (120) for each [`PINCH_NOTCH`] the picture would grow (away from the person) or shrink; the
/// other PC's programs zoom on Ctrl and the wheel. Not Ctrl where the person holds Control already.
#[derive(Clone, Debug, Default)]
pub(crate) struct Pinch {
    /// Of a notch, the scale's change not sent yet (in notches: the logarithm to [`PINCH_NOTCH`]'s base).
    rest: f64,
    /// Ctrl went down for this pinch.
    ctrl: bool,
}

impl Pinch {
    /// A pinch began (`control_held`: the person holds Control): whether Ctrl goes down for it.
    pub(crate) fn begin(&mut self, control_held: bool) -> bool {
        self.rest = 0.0;
        self.ctrl = !control_held;
        self.ctrl
    }

    /// The picture grew by the fraction `magnification` (AppKit's; negative: it shrank): the wheel's delta for it.
    pub(crate) fn change(&mut self, magnification: f64) -> i16 {
        self.rest += (1.0 + magnification).max(0.01).ln() / PINCH_NOTCH.ln();
        let notches = self.rest.trunc().clamp(-200.0, 200.0);
        self.rest -= notches;
        notches as i16 * 120
    }

    /// The pinch ended (or the window lost the keys): whether Ctrl goes up for it.
    pub(crate) fn end(&mut self) -> bool {
        self.rest = 0.0;
        std::mem::take(&mut self.ctrl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: Key = (0x2E, false);
    const TAB: Key = (0x0F, false);
    const SHIFT: Key = (0x2A, false);
    const Z: Key = (0x2C, false);

    fn options(mac_shortcuts: bool, command_as_ctrl: bool) -> MacKeyboard {
        MacKeyboard {
            mac_shortcuts,
            command_as_ctrl,
            ..MacKeyboard::default()
        }
    }

    fn run(mapper: &mut KeyMapper, keys: &[(Key, bool)]) -> Vec<(Key, bool)> {
        keys.iter()
            .flat_map(|(key, down)| mapper.key(*key, *down))
            .collect()
    }

    #[test]
    fn command_c_is_ctrl_c() {
        let mut mapper = KeyMapper::new(options(true, false));
        let sent = run(
            &mut mapper,
            &[
                (LEFT_WINDOWS, true),
                (C, true),
                (C, false),
                (LEFT_WINDOWS, false),
            ],
        );
        assert_eq!(
            sent,
            vec![(LEFT_CTRL, true), (C, true), (C, false), (LEFT_CTRL, false)]
        );
    }

    #[test]
    fn copy_and_paste_reach_the_remote_keyboard() {
        use queqiao_core::protocol::{InputEvent, Message};
        use queqiao_input::scancode::mac_keycode_from_scancode;

        // Exercise the actual capture mapping, wire format and agent's inverse table for both Command keys.
        for (code, side, mac_modifier) in [(0x37, 0x08, 0x37), (0x36, 0x10, 0x36)] {
            for letter in [0x08, 0x09] {
                for (remote_mac, options, expected) in [
                    (true, MacKeyboard::default(), mac_modifier),
                    (true, options(false, false), mac_modifier),
                    (
                        false,
                        MacKeyboard::default(),
                        if code == 0x37 { 0x3B } else { 0x3E },
                    ),
                    (
                        true,
                        options(true, true),
                        if code == 0x37 { 0x3B } else { 0x3E },
                    ),
                ] {
                    let mut mapper = KeyMapper::new(options);
                    mapper.configure(options, remote_mac);
                    let flags = 0x0010_0000 | side;
                    let events = [
                        (code, flags, None),
                        (letter, flags, Some(true)),
                        (letter, flags, Some(false)),
                        (code, 0, None),
                    ];
                    let sent: Vec<_> = events
                        .into_iter()
                        .flat_map(|(key, flags, down)| mapper.event(key, flags, down))
                        .map(|((scancode, extended), down)| {
                            let bytes = Message::Input(InputEvent::Key {
                                scancode,
                                extended,
                                down,
                            })
                            .encode();
                            let Some(Message::Input(InputEvent::Key {
                                scancode,
                                extended,
                                down,
                            })) = Message::decode(&bytes)
                            else {
                                panic!("invalid key on the wire")
                            };
                            (mac_keycode_from_scancode(scancode, extended).unwrap(), down)
                        })
                        .collect();
                    assert_eq!(
                        sent,
                        [
                            (expected, true),
                            (letter, true),
                            (letter, false),
                            (expected, false)
                        ]
                    );
                }
            }
        }
    }

    #[test]
    fn a_shortcut_after_focus_and_a_setting_changed_mid_chord() {
        let defaults = MacKeyboard::default();
        let mut keys = KeyMapper::new(defaults);
        keys.configure(defaults, true);
        // AppKit delivers the equivalent without an earlier flagsChanged, with only the generic Command bit.
        assert_eq!(
            keys.event(0x08, 1 << 20, Some(true)),
            [(LEFT_WINDOWS, true), (C, true)]
        );
        keys.configure(options(true, true), true);
        assert_eq!(keys.event(0x08, 1 << 20, Some(false)), [(C, false)]);
        assert_eq!(keys.event(0x37, 0, None), [(LEFT_WINDOWS, false)]);
        assert_eq!(
            keys.event(0x09, 1 << 20, Some(true)),
            [(LEFT_CTRL, true), ((0x2F, false), true)]
        );
    }

    #[test]
    fn command_shift_z_is_ctrl_shift_z() {
        let mut mapper = KeyMapper::new(options(true, false));
        let sent = run(
            &mut mapper,
            &[
                (LEFT_WINDOWS, true),
                (SHIFT, true),
                (Z, true),
                (Z, false),
                (SHIFT, false),
                (LEFT_WINDOWS, false),
            ],
        );
        assert_eq!(
            sent,
            vec![
                (SHIFT, true),
                (LEFT_CTRL, true),
                (Z, true),
                (Z, false),
                (SHIFT, false),
                (LEFT_CTRL, false)
            ]
        );
    }

    #[test]
    fn command_with_other_keys_or_alone_is_the_windows_key() {
        let mut mapper = KeyMapper::new(options(true, false));
        assert_eq!(
            run(
                &mut mapper,
                &[
                    (RIGHT_WINDOWS, true),
                    (TAB, true),
                    (TAB, false),
                    (RIGHT_WINDOWS, false)
                ]
            ),
            vec![
                (RIGHT_WINDOWS, true),
                (TAB, true),
                (TAB, false),
                (RIGHT_WINDOWS, false)
            ]
        );
        // Alone: pressed and let go on release (the Start menu).
        assert_eq!(
            run(&mut mapper, &[(LEFT_WINDOWS, true), (LEFT_WINDOWS, false)]),
            vec![(LEFT_WINDOWS, true), (LEFT_WINDOWS, false)]
        );
        // Windows key then a shortcut letter while still held: the Windows key goes up, Ctrl down.
        assert_eq!(
            run(
                &mut mapper,
                &[
                    (LEFT_WINDOWS, true),
                    (TAB, true),
                    (TAB, false),
                    (C, true),
                    (C, false),
                    (LEFT_WINDOWS, false)
                ]
            ),
            vec![
                (LEFT_WINDOWS, true),
                (TAB, true),
                (TAB, false),
                (LEFT_WINDOWS, false),
                (LEFT_CTRL, true),
                (C, true),
                (C, false),
                (LEFT_CTRL, false)
            ]
        );
    }

    #[test]
    fn options_off_or_command_as_ctrl() {
        let mut plain = KeyMapper::new(options(false, false));
        assert_eq!(
            run(&mut plain, &[(LEFT_WINDOWS, true), (C, true)]),
            vec![(LEFT_WINDOWS, true), (C, true)]
        );
        let mut ctrl = KeyMapper::new(options(true, true));
        assert_eq!(
            run(
                &mut ctrl,
                &[(RIGHT_WINDOWS, true), (TAB, true), (RIGHT_WINDOWS, false)]
            ),
            vec![(RIGHT_CTRL, true), (TAB, true), (RIGHT_CTRL, false)]
        );
    }

    #[test]
    fn modifiers_and_caps_lock() {
        // Right Command down, then up.
        assert_eq!(
            modifier_change(0x36, 0x10 | 0x0010_0000),
            vec![(0x36, true)]
        );
        assert_eq!(modifier_change(0x36, 0x0000_0100), vec![(0x36, false)]);
        // Left Shift with right Shift still held: the left one went up.
        assert_eq!(modifier_change(0x38, 0x04), vec![(0x38, false)]);
        assert_eq!(modifier_change(0x39, 0), vec![(0x39, true), (0x39, false)]);
        // Fn: no key on the other PC.
        assert!(modifier_change(0x3F, 0x0080_0000).is_empty());
    }

    #[test]
    fn wheel_units_add_up() {
        let mut wheel = Wheel::default();
        // A plain wheel's notch, away from the person: one notch up.
        assert_eq!(wheel.scroll(0.0, 1.0, false), (120, 0));
        // A trackpad: 48 points a notch, kept below a unit; to the left is negative.
        assert_eq!(wheel.scroll(0.0, 0.2, true), (0, 0));
        assert_eq!(wheel.scroll(0.0, 0.2, true), (1, 0));
        assert_eq!(wheel.scroll(48.0, 0.0, true), (0, -120));
        wheel.begin();
        assert_eq!(wheel.scroll(0.0, -0.3, true), (0, 0));
        assert_eq!(wheel.scroll(0.0, -0.3, true), (-1, 0));
    }

    #[test]
    fn a_pinch_is_ctrl_and_a_notch_for_each_fifteen_percent() {
        let mut pinch = Pinch::default();
        assert!(pinch.begin(false));
        // Spread to twice the size in steps of 10 %: about five notches up, none at the first step.
        let mut deltas = Vec::new();
        let mut scale = 1.0;
        while scale < 2.0 {
            deltas.push(pinch.change(0.1));
            scale *= 1.1;
        }
        assert_eq!(deltas[0], 0);
        assert_eq!(deltas.iter().map(|&d| i32::from(d)).sum::<i32>(), 5 * 120);
        // Pinched back: notches down.
        assert_eq!(pinch.change(-0.5), -4 * 120);
        assert!(pinch.end());
        // Nothing to let go twice, and none of the person's own Control.
        assert!(!pinch.end());
        assert!(!pinch.begin(true));
        assert!(!pinch.end());
    }

    #[test]
    fn focus_lost_forgets_the_held_command() {
        let mut mapper = KeyMapper::new(options(true, false));
        assert!(mapper.key(LEFT_WINDOWS, true).is_empty());
        mapper.reset();
        assert_eq!(mapper.key(C, true), vec![(C, true)]);
    }
}
