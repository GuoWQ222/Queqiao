//! Input on the controlled PC, one API on each system (docs/LINUX.md): [`Injector`] injects the viewer's mouse and
//! keyboard events.
//!
//! Pointer positions arrive relative to the captured screen (0..=65535 across its width and height) and are mapped
//! onto the whole desktop, so any screen of a multi-monitor PC works. Keys arrive as hardware scancodes, so the
//! controlled PC's keyboard layout decides the characters ([`scancode`] maps them for Linux).
//! - Windows (`win.rs`): `SendInput`; the clipboard and the local input block too. A viewer's touch through
//!   `InjectTouchInput` (`touch_win.rs`). The process must be per-monitor
//!   DPI aware (the agent is), so desktop positions are physical pixels.
//! - Linux under X11 (`x11.rs`): the XTEST extension.
//! - macOS (`mac.rs`): Quartz events posted at the HID level; positions are points there, not pixels (see mac.rs).
//!   The clipboard is the general pasteboard (`clipboard_mac.rs`), the local input block an event tap
//!   (`block_mac.rs`). The viewer on a Mac maps its keys with `scancode::MAC_TABLE` and [`mac_keymap`].

#[cfg(windows)]
mod block;
#[cfg(target_os = "macos")]
mod block_mac;
/// Caps Lock made the viewer's (`Message::CapsLock`).
mod caps_lock;
mod clip;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod clip_convert;
#[cfg(windows)]
mod clipboard;
#[cfg(target_os = "macos")]
mod clipboard_mac;
#[cfg(target_os = "linux")]
mod clipboard_x11;
/// This Mac's game controllers, for the desktop viewer to play on that PC.
#[cfg(any(target_os = "macos", test))]
mod gamecontroller;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(target_os = "macos", test))]
mod mac_event;
#[cfg(any(target_os = "macos", test))]
mod mac_gamepads;
pub mod mac_keymap;
#[cfg(any(target_os = "macos", test))]
mod pasteboard;
pub mod scancode;
/// What a viewer's fingers do on a Mac (tested everywhere).
#[cfg(any(target_os = "macos", test))]
mod touch_gestures;
#[cfg(target_os = "macos")]
mod touch_mac;
mod touch_mouse;
#[cfg(windows)]
mod touch_win;
/// The kernel's virtual devices, for the Queqiao service's desktop helper (root), and a viewer's game controllers.
#[cfg(target_os = "linux")]
mod uinput;
#[cfg(windows)]
mod vigem;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod win;
#[cfg(target_os = "linux")]
mod x11;
/// This PC's game controllers, for the desktop viewer to play on that PC.
#[cfg(windows)]
mod xinput;

#[cfg(windows)]
pub use block::LocalInputBlock;
#[cfg(target_os = "macos")]
pub use block_mac::LocalInputBlock;
pub use caps_lock::{CAPS_LOCK_SCANCODE, caps_lock_keys, turns_caps_lock_over};
pub use clip::ClipContent;
#[cfg(windows)]
pub use clipboard::{Clipboard, read_files as clipboard_files, read_text as clipboard_text};
#[cfg(target_os = "macos")]
pub use clipboard_mac::{Clipboard, read_files as clipboard_files, read_text as clipboard_text};
#[cfg(target_os = "linux")]
pub use clipboard_x11::{
    Clipboard, LocalInputBlock, read_files as clipboard_files, read_text as clipboard_text,
};
#[cfg(target_os = "macos")]
pub use gamecontroller::{GameControllers, foreground_is_ours};
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(target_os = "macos")]
pub use mac_gamepads::Gamepads;
#[cfg(target_os = "macos")]
pub use touch_mac::Touch;
pub use touch_mouse::TouchAsMouse;
#[cfg(windows)]
pub use touch_win::Touch;
#[cfg(target_os = "linux")]
pub use uinput::{Gamepads, UinputInjector};
#[cfg(windows)]
pub use vigem::Gamepads;
#[cfg(windows)]
pub use win::*;
#[cfg(target_os = "linux")]
pub use x11::*;
#[cfg(windows)]
pub use xinput::{XInputPads, foreground_is_ours};

/// A viewer's fingers on this PC (`Message::Touch`): Windows (touch_win.rs, the system's own touch) and macOS
/// (touch_mac.rs, as a mouse and a trackpad) so far. On Linux none is taken: the agent says so
/// (`Message::InputKinds`) and the viewer sends none.
#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Default)]
pub struct Touch;

#[cfg(not(any(windows, target_os = "macos")))]
impl Touch {
    pub fn new() -> Touch {
        Touch
    }

    pub fn available() -> bool {
        false
    }

    pub fn touch(
        &mut self,
        _screen: ScreenRect,
        _points: &[queqiao_core::protocol::TouchPoint],
        _cancel: bool,
    ) -> Result<(), String> {
        Err("touch input is not taken on this system".into())
    }

    pub fn lift_all(&mut self, _cancel: bool) {}
}

/// A viewer's game controllers on systems without a virtual gamepad backend.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[derive(Default)]
pub struct Gamepads;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl Gamepads {
    pub fn new() -> Gamepads {
        Gamepads
    }

    pub fn available() -> Result<u8, String> {
        Err("game controllers are not played on this system yet".into())
    }

    pub fn state(
        &mut self,
        _index: u8,
        _state: &queqiao_core::protocol::GamepadState,
    ) -> Result<(), String> {
        Ok(())
    }

    pub fn gone(&mut self, _index: u8) {}
}

/// The game controller test (the viewer's `--gamepad-test`; on the far side `gamepad_probe --watch` reads XInput): the
/// states a viewer plays, each with its controller, half a second apart; then controller 1 goes, then controller 2.
/// Each state must show in XInput as it was sent (sticks at their ends, every button the bus has, Guide too).
pub const GAMEPAD_TEST: [(u8, queqiao_core::protocol::GamepadState); 5] = {
    use queqiao_core::protocol::{GamepadState, gamepad};
    [
        (
            0,
            GamepadState {
                buttons: gamepad::A | gamepad::LEFT_SHOULDER,
                left_trigger: 0,
                right_trigger: 200,
                left_x: 12000,
                left_y: -8000,
                right_x: 0,
                right_y: 32767,
            },
        ),
        (
            0,
            GamepadState {
                buttons: gamepad::B | gamepad::DPAD_UP | gamepad::START,
                left_trigger: 255,
                right_trigger: 0,
                left_x: -32768,
                left_y: 32767,
                right_x: -32768,
                right_y: -32768,
            },
        ),
        (
            0,
            GamepadState {
                buttons: gamepad::X
                    | gamepad::Y
                    | gamepad::DPAD_LEFT
                    | gamepad::DPAD_RIGHT
                    | gamepad::DPAD_DOWN
                    | gamepad::LEFT_THUMB
                    | gamepad::RIGHT_THUMB
                    | gamepad::BACK,
                left_trigger: 1,
                right_trigger: 128,
                left_x: 1,
                left_y: -1,
                right_x: 32767,
                right_y: 0,
            },
        ),
        (
            0,
            GamepadState {
                buttons: 0,
                left_trigger: 0,
                right_trigger: 0,
                left_x: 0,
                left_y: 0,
                right_x: 0,
                right_y: 0,
            },
        ),
        (
            1,
            GamepadState {
                buttons: gamepad::GUIDE | gamepad::RIGHT_SHOULDER,
                left_trigger: 77,
                right_trigger: 33,
                left_x: -5,
                left_y: 5,
                right_x: 100,
                right_y: -100,
            },
        ),
    ]
};

/// The captured screen's place on the desktop: physical pixels on Windows and Linux, points on macOS (its global
/// display coordinates; mac.rs also takes a screen's rect in pixels and turns it into points).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl ScreenRect {
    /// The desktop pixel that a protocol position (0..=65535 on each axis) stands for.
    pub fn desktop_point(&self, x: u16, y: u16) -> (i32, i32) {
        let span = |size: u32, value: u16| {
            (i64::from(size.saturating_sub(1)) * i64::from(value) / 65535) as i32
        };
        (
            self.left + span(self.width, x),
            self.top + span(self.height, y),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_positions_map_onto_the_screen() {
        let screen = ScreenRect {
            left: -1920,
            top: 0,
            width: 1920,
            height: 1080,
        };
        assert_eq!(screen.desktop_point(0, 0), (-1920, 0));
        assert_eq!(screen.desktop_point(65535, 65535), (-1, 1079));
        // 1919 * 32768 / 65535 = 959.5 and 1079 * 32768 / 65535 = 539.5, rounded down.
        assert_eq!(screen.desktop_point(32768, 32768), (-961, 539));
    }
}
