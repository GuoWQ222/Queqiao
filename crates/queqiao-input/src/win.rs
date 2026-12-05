//! Input on Windows (see lib.rs): the viewer's mouse and keyboard with `SendInput`.
//!
//! Input on the controlled PC: injects the viewer's mouse and keyboard events with `SendInput`.
//!
//! Pointer positions arrive relative to the captured screen (0..=65535 across its width and height) and
//! are mapped onto the whole Windows desktop, so any screen of a multi-monitor PC works. Keys arrive as
//! hardware scancodes, so the controlled PC's keyboard layout decides the characters. The process must
//! be per-monitor DPI aware (the agent is), so desktop positions are physical pixels.

use crate::ScreenRect;
use queqiao_core::protocol::{InputEvent, MouseButton};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SetCursorPos,
};

pub struct Injector {
    screen: ScreenRect,
}

impl Injector {
    pub fn new(screen: ScreenRect) -> Self {
        Self { screen }
    }

    pub fn screen(&self) -> ScreenRect {
        self.screen
    }

    /// Injects one event. Windows refuses injection into windows of higher integrity (for example an
    /// elevated program in front) unless the agent itself runs elevated; that shows up as an error.
    pub fn inject(&self, event: &InputEvent) -> Result<(), String> {
        let input = match *event {
            InputEvent::MouseMove { x, y } => {
                let (px, py) = self.screen.desktop_point(x, y);
                let (vx, vy, vw, vh) = virtual_desktop();
                let scale = |value: i32, origin: i32, size: i32| {
                    (i64::from(value - origin) * 65535 / i64::from((size - 1).max(1))) as i32
                };
                let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
                mouse(scale(px, vx, vw), scale(py, vy, vh), 0, flags)
            }
            InputEvent::MouseButton { button, down } => {
                let (flags, data) = match (button, down) {
                    (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseButton::X1, true) => (MOUSEEVENTF_XDOWN, 1),
                    (MouseButton::X1, false) => (MOUSEEVENTF_XUP, 1),
                    (MouseButton::X2, true) => (MOUSEEVENTF_XDOWN, 2),
                    (MouseButton::X2, false) => (MOUSEEVENTF_XUP, 2),
                };
                mouse(0, 0, data, flags)
            }
            // Relative: Windows applies the PC's pointer speed (and acceleration) as for a real mouse.
            InputEvent::MouseDelta { dx, dy } => {
                mouse(i32::from(dx), i32::from(dy), 0, MOUSEEVENTF_MOVE)
            }
            InputEvent::Wheel { delta, horizontal } => {
                let flags = if horizontal {
                    MOUSEEVENTF_HWHEEL
                } else {
                    MOUSEEVENTF_WHEEL
                };
                mouse(0, 0, i32::from(delta), flags)
            }
            InputEvent::Key {
                scancode,
                extended,
                down,
            } => {
                let mut flags = KEYEVENTF_SCANCODE;
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: scancode,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }
            }
        };
        let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
        if sent == 1 {
            Ok(())
        } else {
            Err(format!(
                "SendInput refused the event: {}",
                windows::core::Error::from_thread().message()
            ))
        }
    }

    /// Caps Lock made `on` (the viewer's, `Message::CapsLock`): its key pressed and let go where Windows has it the
    /// other way, nothing where it agrees; whether it was turned over.
    pub fn set_caps_lock(&self, on: bool) -> Result<bool, String> {
        let keys = crate::caps_lock_keys(caps_lock_toggled(), on);
        for key in &keys {
            self.inject(key)?;
        }
        Ok(!keys.is_empty())
    }

    /// `text` as the key presses that type it on this PC's keyboard layout ([`crate::scancode::text_as_keys`]), for
    /// the screens that take keys only (sign-in, lock, UAC: the desktop helper injects there); also the number of
    /// characters no key of the layout types (Chinese, say), left out. The layout is this thread's (the person's, as
    /// the sign-in screen has it); Caps Lock as Windows tells this thread.
    pub fn text_as_keys(text: &str) -> (Vec<InputEvent>, usize) {
        let layout = unsafe { GetKeyboardLayout(0) };
        let caps_lock = unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) } & 1 != 0;
        crate::scancode::text_as_keys(text, caps_lock, |c| {
            let (vk, modifiers) = match c {
                '\n' => (VK_RETURN.0, 0u16),
                '\t' => (VK_TAB.0, 0),
                _ => {
                    let mut units = [0u16; 2];
                    let [unit] = c.encode_utf16(&mut units) else {
                        return None;
                    };
                    let found = unsafe { VkKeyScanExW(*unit, layout) };
                    if found == -1 {
                        return None;
                    }
                    let found = found as u16;
                    (found & 0xFF, found >> 8)
                }
            };
            // Shift (1) and AltGr (Ctrl+Alt, 6) only: Ctrl or Alt alone, or the rarer ones, type no character.
            if modifiers & !7 != 0 || modifiers & 6 == 2 || modifiers & 6 == 4 {
                return None;
            }
            let code = unsafe { MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC_EX, Some(layout)) };
            if code & 0xFF == 0 {
                return None;
            }
            Some(crate::scancode::KeyFor {
                scancode: (code & 0xFF) as u16,
                extended: code >> 8 == 0xE0,
                shift: modifiers & 1 != 0,
                alt_gr: modifiers & 6 == 6,
                letter: (u16::from(b'A')..=u16::from(b'Z')).contains(&vk),
            })
        })
    }

    /// Types `text` as characters whatever the PC's keyboard layout (KEYEVENTF_UNICODE: each UTF-16 unit as a
    /// VK_PACKET key, which the window receives as WM_CHAR), a line break as Enter, a tab as Tab.
    pub fn type_text(&self, text: &str) -> Result<(), String> {
        let key = |vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let mut inputs = Vec::with_capacity(text.len() * 2);
        for c in text.chars() {
            let virtual_key = match c {
                '\n' => Some(VK_RETURN),
                '\t' => Some(VK_TAB),
                '\r' => continue,
                _ => None,
            };
            if let Some(vk) = virtual_key {
                inputs.push(key(vk, 0, KEYBD_EVENT_FLAGS(0)));
                inputs.push(key(vk, 0, KEYEVENTF_KEYUP));
                continue;
            }
            let mut units = [0u16; 2];
            for &unit in c.encode_utf16(&mut units).iter() {
                inputs.push(key(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
                inputs.push(key(
                    VIRTUAL_KEY(0),
                    unit,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                ));
            }
        }
        if inputs.is_empty() {
            return Ok(());
        }
        let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        if sent as usize == inputs.len() {
            Ok(())
        } else {
            Err(format!(
                "SendInput typed {sent} of {} key events: {}",
                inputs.len(),
                windows::core::Error::from_thread().message()
            ))
        }
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// The whole Windows desktop (all screens): left, top, width, height in physical pixels.
fn virtual_desktop() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// The mouse pointer's desktop position.
pub fn cursor_position() -> (i32, i32) {
    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    (point.x, point.y)
}

pub fn set_cursor_position(x: i32, y: i32) {
    let _ = unsafe { SetCursorPos(x, y) };
}

/// True while the key with this virtual-key code is down (injected keys count).
pub fn key_is_down(virtual_key: u16) -> bool {
    (unsafe { GetAsyncKeyState(i32::from(virtual_key)) } as u16 & 0x8000) != 0
}

/// Whether Caps Lock is on here, as Windows tells this thread (a window's thread: as of the key messages it has taken
/// from its queue; a thread taking none is brought up to date when it asks).
fn caps_lock_toggled() -> bool {
    (unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) } & 1) != 0
}

/// Whether Caps Lock is on at this PC now, for a viewer to tell that PC (`Message::CapsLock`).
pub fn caps_lock_state() -> Option<bool> {
    Some(caps_lock_toggled())
}
