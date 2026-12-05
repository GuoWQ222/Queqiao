//! The game controllers attached to this PC, as XInput reads them: the desktop viewer plays them on that PC
//! (`Message::Gamepad`; vigem.rs makes them there). XInputGetStateEx of xinput1_4 (ordinal 100: the Xbox button too,
//! which the documented XInputGetState leaves out), else XInputGetState of xinput1_4 or of xinput9_1_0; loaded when
//! first needed, from System32 only (not the program's folder), so a PC without XInput just has no controllers.

use queqiao_core::protocol::GamepadState;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::{PCSTR, s, w};

/// XINPUT_STATE: the packet number, then XINPUT_GAMEPAD.
#[repr(C)]
#[derive(Default)]
struct XInputState {
    packet: u32,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_x: i16,
    left_y: i16,
    right_x: i16,
    right_y: i16,
}

type GetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

/// XInput's four controller slots.
pub struct XInputPads {
    get: GetState,
    /// XInputGetStateEx: the Xbox (guide) button is read too.
    pub with_guide: bool,
}

impl XInputPads {
    /// XInput, if this PC has it.
    pub fn load() -> Option<XInputPads> {
        let as_get = |function: unsafe extern "system" fn() -> isize| unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, GetState>(function)
        };
        if let Ok(library) =
            unsafe { LoadLibraryExW(w!("xinput1_4.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        {
            if let Some(function) = unsafe { GetProcAddress(library, PCSTR(100 as *const u8)) } {
                return Some(XInputPads {
                    get: as_get(function),
                    with_guide: true,
                });
            }
            if let Some(function) = unsafe { GetProcAddress(library, s!("XInputGetState")) } {
                return Some(XInputPads {
                    get: as_get(function),
                    with_guide: false,
                });
            }
        }
        let library =
            unsafe { LoadLibraryExW(w!("xinput9_1_0.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .ok()?;
        let function = unsafe { GetProcAddress(library, s!("XInputGetState")) }?;
        Some(XInputPads {
            get: as_get(function),
            with_guide: false,
        })
    }

    /// The controller in slot `slot` (0 to 3), None when none is there. Asking an empty slot takes a while (XInput
    /// looks for a new controller then): ask those seldom.
    pub fn read(&self, slot: u8) -> Option<GamepadState> {
        let mut state = XInputState::default();
        if unsafe { (self.get)(u32::from(slot), &mut state) } != 0 {
            return None;
        }
        Some(GamepadState {
            buttons: state.buttons,
            left_trigger: state.left_trigger,
            right_trigger: state.right_trigger,
            left_x: state.left_x,
            left_y: state.left_y,
            right_x: state.right_x,
            right_y: state.right_y,
        })
    }
}

/// Whether the window in front is one of this program's (a viewer's session window, its panels, its screens' windows).
pub fn foreground_is_ours() -> bool {
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() {
        return false;
    }
    let mut process = 0u32;
    unsafe { GetWindowThreadProcessId(front, Some(&mut process)) };
    process == std::process::id()
}
