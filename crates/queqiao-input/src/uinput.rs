//! Input through the kernel (uinput), for the Queqiao service's desktop helper (docs/LINUX.md): a pointer with
//! absolute axes and a keyboard that the compositor, the sign-in and lock screens and the text console all take as
//! devices of the PC's own. `/dev/uinput` lets whoever opens it type as anyone, so only that helper (root) opens it,
//! and only for the viewer of a running session (docs/LINUX.md, Security).
//!
//! The pointer is made as QEMU's USB tablet is (absolute X and Y, three buttons and two more, the wheels): every
//! compositor that runs in a virtual machine takes such a device, and maps its range onto the screens.
//!
//! The one device the agent itself makes here (as the person signed in, never asking for more): game controllers
//! that play a viewer's ([`Gamepads`]), where `/dev/uinput` is the person's to write (Steam's device rules give it to
//! whoever sits at the PC). They have buttons and sticks only: no keys, no pointer.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

use queqiao_core::protocol::{GamepadState, InputEvent, MAX_GAMEPADS, MouseButton, gamepad};

use crate::scancode::evdev_from_scancode;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;
/// The keyboard's keys: KEY_ESC (1) to KEY_MICMUTE (248), the range the scancode table maps into.
const LAST_KEY: u16 = 248;
const BUS_VIRTUAL: u16 = 0x06;
const BUS_USB: u16 = 0x03;
// A game controller's buttons and axes, as Linux's own driver for the Xbox 360 controller (xpad) gives them.
const BTN_A: u16 = 0x130;
const BTN_B: u16 = 0x131;
const BTN_X: u16 = 0x133;
const BTN_Y: u16 = 0x134;
const BTN_TL: u16 = 0x136;
const BTN_TR: u16 = 0x137;
const BTN_SELECT: u16 = 0x13a;
const BTN_START: u16 = 0x13b;
const BTN_MODE: u16 = 0x13c;
const BTN_THUMBL: u16 = 0x13d;
const BTN_THUMBR: u16 = 0x13e;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;
/// The pointer's range on each axis: the protocol's own (0 = left/top, 65535 = right/bottom).
const ABS_MAX: i32 = 65535;

const fn io(nr: u64) -> u64 {
    (0x55 << 8) | nr
}

const fn iow(nr: u64, size: usize) -> u64 {
    (1 << 30) | ((size as u64) << 16) | (0x55 << 8) | nr
}

#[repr(C)]
struct Setup {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct AbsSetup {
    code: u16,
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
struct Event {
    seconds: i64,
    microseconds: i64,
    kind: u16,
    code: u16,
    value: i32,
}

const UI_DEV_CREATE: u64 = io(1);
const UI_DEV_DESTROY: u64 = io(2);
const UI_DEV_SETUP: u64 = iow(3, size_of::<Setup>());
const UI_ABS_SETUP: u64 = iow(4, size_of::<AbsSetup>());
const UI_SET_EVBIT: u64 = iow(100, size_of::<libc::c_int>());
const UI_SET_KEYBIT: u64 = iow(101, size_of::<libc::c_int>());
const UI_SET_RELBIT: u64 = iow(102, size_of::<libc::c_int>());
const UI_SET_ABSBIT: u64 = iow(103, size_of::<libc::c_int>());

/// One virtual device, removed when dropped.
struct Device {
    file: File,
}

impl Device {
    fn create(
        name: &str,
        product: u16,
        configure: impl FnOnce(&File) -> std::io::Result<()>,
    ) -> Result<Device, String> {
        // Not a real vendor's number: 0x5171 ("Qq").
        Device::create_as(name, (BUS_VIRTUAL, 0x5171, product, 1), configure)
    }

    /// A device that says it is `(bus, vendor, product, version)`.
    fn create_as(
        name: &str,
        (bustype, vendor, product, version): (u16, u16, u16, u16),
        configure: impl FnOnce(&File) -> std::io::Result<()>,
    ) -> Result<Device, String> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open("/dev/uinput")
            .map_err(|e| format!("/dev/uinput: {e}"))?;
        configure(&file).map_err(|e| format!("{name}: {e}"))?;
        let mut setup = Setup {
            bustype,
            vendor,
            product,
            version,
            name: [0; 80],
            ff_effects_max: 0,
        };
        setup.name[..name.len().min(79)].copy_from_slice(&name.as_bytes()[..name.len().min(79)]);
        call(
            &file,
            UI_DEV_SETUP,
            &mut setup as *mut Setup as libc::c_ulong,
        )
        .and_then(|()| call(&file, UI_DEV_CREATE, 0))
        .map_err(|e| format!("{name}: {e}"))?;
        Ok(Device { file })
    }

    fn send(&mut self, events: &[(u16, u16, i32)]) -> Result<(), String> {
        let mut bytes = Vec::with_capacity((events.len() + 1) * size_of::<Event>());
        for &(kind, code, value) in events.iter().chain([(EV_SYN, SYN_REPORT, 0)].iter()) {
            let event = Event {
                seconds: 0,
                microseconds: 0,
                kind,
                code,
                value,
            };
            bytes.extend_from_slice(unsafe {
                std::slice::from_raw_parts(
                    (&event as *const Event).cast::<u8>(),
                    size_of::<Event>(),
                )
            });
        }
        self.file
            .write_all(&bytes)
            .map_err(|e| format!("uinput: {e}"))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = call(&self.file, UI_DEV_DESTROY, 0);
    }
}

fn call(file: &File, request: u64, argument: libc::c_ulong) -> std::io::Result<()> {
    if unsafe { libc::ioctl(file.as_raw_fd(), request as _, argument) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn set_bits(file: &File, kind: u64, codes: impl IntoIterator<Item = u16>) -> std::io::Result<()> {
    for code in codes {
        call(file, kind, libc::c_ulong::from(code))?;
    }
    Ok(())
}

/// The helper's pointer and keyboard (made at once; they stay until dropped).
pub struct UinputInjector {
    pointer: Device,
    keyboard: Device,
    /// The wheels' movement not yet sent as whole notches (the protocol's units: 120 a notch).
    wheel: i32,
    hwheel: i32,
}

impl UinputInjector {
    pub fn new() -> Result<UinputInjector, String> {
        let pointer = Device::create("Queqiao pointer", 1, |file| {
            set_bits(file, UI_SET_EVBIT, [EV_KEY, EV_ABS, EV_REL])?;
            set_bits(
                file,
                UI_SET_KEYBIT,
                [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA],
            )?;
            set_bits(
                file,
                UI_SET_RELBIT,
                [REL_WHEEL, REL_HWHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES],
            )?;
            set_bits(file, UI_SET_ABSBIT, [ABS_X, ABS_Y])?;
            for code in [ABS_X, ABS_Y] {
                let mut axis = AbsSetup {
                    code,
                    value: 0,
                    minimum: 0,
                    maximum: ABS_MAX,
                    fuzz: 0,
                    flat: 0,
                    resolution: 0,
                };
                call(
                    file,
                    UI_ABS_SETUP,
                    &mut axis as *mut AbsSetup as libc::c_ulong,
                )?;
            }
            Ok(())
        })?;
        let keyboard = Device::create("Queqiao keyboard", 2, |file| {
            set_bits(file, UI_SET_EVBIT, [EV_KEY])?;
            set_bits(file, UI_SET_KEYBIT, 1..=LAST_KEY)
        })?;
        Ok(UinputInjector {
            pointer,
            keyboard,
            wheel: 0,
            hwheel: 0,
        })
    }

    pub fn inject(&mut self, event: &InputEvent) -> Result<(), String> {
        match *event {
            InputEvent::MouseMove { x, y } => self
                .pointer
                .send(&[(EV_ABS, ABS_X, i32::from(x)), (EV_ABS, ABS_Y, i32::from(y))]),
            InputEvent::MouseButton { button, down } => {
                let code = match button {
                    MouseButton::Left => BTN_LEFT,
                    MouseButton::Right => BTN_RIGHT,
                    MouseButton::Middle => BTN_MIDDLE,
                    MouseButton::X1 => BTN_SIDE,
                    MouseButton::X2 => BTN_EXTRA,
                };
                self.pointer.send(&[(EV_KEY, code, i32::from(down))])
            }
            InputEvent::Wheel { delta, horizontal } => {
                // Both: the high-resolution value (also 120 a notch) and whole notches for programs that read only
                // those. Positive is away from the person (up) or to the right, in both.
                let (fine, coarse, rest) = if horizontal {
                    (REL_HWHEEL_HI_RES, REL_HWHEEL, &mut self.hwheel)
                } else {
                    (REL_WHEEL_HI_RES, REL_WHEEL, &mut self.wheel)
                };
                *rest += i32::from(delta);
                let notches = *rest / 120;
                *rest -= notches * 120;
                let mut events = vec![(EV_REL, fine, i32::from(delta))];
                if notches != 0 {
                    events.push((EV_REL, coarse, notches));
                }
                self.pointer.send(&events)
            }
            InputEvent::Key {
                scancode,
                extended,
                down,
            } => {
                let code = evdev_from_scancode(scancode, extended)
                    .filter(|code| (1..=LAST_KEY).contains(code))
                    .ok_or_else(|| format!("no key for scancode {scancode:#x}"))?;
                self.keyboard.send(&[(EV_KEY, code, i32::from(down))])
            }
            InputEvent::MouseDelta { .. } => {
                Err("relative movement (game mouse) is not for the sign-in or lock screen".into())
            }
        }
    }
}

fn abs_setup(
    file: &File,
    code: u16,
    (minimum, maximum): (i32, i32),
    fuzz: i32,
    flat: i32,
) -> std::io::Result<()> {
    let mut axis = AbsSetup {
        code,
        value: 0,
        minimum,
        maximum,
        fuzz,
        flat,
        resolution: 0,
    };
    call(
        file,
        UI_ABS_SETUP,
        &mut axis as *mut AbsSetup as libc::c_ulong,
    )
}

/// The buttons of [`GamepadState`] and the key each is.
const PAD_BUTTONS: [(u16, u16); 11] = [
    (gamepad::A, BTN_A),
    (gamepad::B, BTN_B),
    (gamepad::X, BTN_X),
    (gamepad::Y, BTN_Y),
    (gamepad::LEFT_SHOULDER, BTN_TL),
    (gamepad::RIGHT_SHOULDER, BTN_TR),
    (gamepad::BACK, BTN_SELECT),
    (gamepad::START, BTN_START),
    (gamepad::GUIDE, BTN_MODE),
    (gamepad::LEFT_THUMB, BTN_THUMBL),
    (gamepad::RIGHT_THUMB, BTN_THUMBR),
];

/// A viewer's game controllers played on this PC (`Message::Gamepad`): each a virtual Xbox 360 controller as Linux's
/// own driver makes one (its USB numbers, so games and Steam take it as such), made with its first state and gone
/// with `gone` or the session. Rumble is not sent back (yet).
pub struct Gamepads {
    pads: Vec<Option<Device>>,
    /// Making one failed: not tried again until that controller goes.
    failed: Vec<bool>,
}

impl Default for Gamepads {
    fn default() -> Self {
        Self::new()
    }
}

impl Gamepads {
    pub fn new() -> Gamepads {
        Gamepads {
            pads: (0..MAX_GAMEPADS).map(|_| None).collect(),
            failed: vec![false; usize::from(MAX_GAMEPADS)],
        }
    }

    /// How many controllers a viewer may play here, or why none: the person's own account must be allowed to make
    /// devices (`/dev/uinput` writable to it).
    pub fn available() -> Result<u8, String> {
        if unsafe { libc::access(c"/dev/uinput".as_ptr(), libc::W_OK) } == 0 {
            Ok(MAX_GAMEPADS)
        } else {
            Err(format!(
                "game controllers need /dev/uinput writable to this account: {}",
                std::io::Error::last_os_error()
            ))
        }
    }

    /// Controller `index` is in `state` now (made first if new here).
    pub fn state(&mut self, index: u8, state: &GamepadState) -> Result<(), String> {
        let i = usize::from(index);
        if i >= self.pads.len() || self.failed[i] {
            return Ok(());
        }
        if self.pads[i].is_none() {
            match make_pad(index) {
                Ok(pad) => self.pads[i] = Some(pad),
                Err(error) => {
                    self.failed[i] = true;
                    return Err(error);
                }
            }
        }
        let Some(pad) = self.pads[i].as_mut() else {
            return Ok(());
        };
        pad.send(&pad_events(state))
    }

    /// Controller `index` went from the viewer: its virtual one goes too.
    pub fn gone(&mut self, index: u8) {
        let i = usize::from(index);
        if i < self.pads.len() {
            self.pads[i] = None;
            self.failed[i] = false;
        }
    }
}

fn make_pad(index: u8) -> Result<Device, String> {
    let name = format!("Queqiao controller {}", index + 1);
    // Microsoft's Xbox 360 controller (045e:028e, version 0x0110), as xpad says it is.
    Device::create_as(&name, (BUS_USB, 0x045e, 0x028e, 0x0110), |file| {
        set_bits(file, UI_SET_EVBIT, [EV_KEY, EV_ABS])?;
        set_bits(file, UI_SET_KEYBIT, PAD_BUTTONS.map(|(_, key)| key))?;
        set_bits(
            file,
            UI_SET_ABSBIT,
            [
                ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_HAT0X, ABS_HAT0Y,
            ],
        )?;
        for stick in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
            abs_setup(file, stick, (-32768, 32767), 16, 128)?;
        }
        for trigger in [ABS_Z, ABS_RZ] {
            abs_setup(file, trigger, (0, 255), 0, 0)?;
        }
        for hat in [ABS_HAT0X, ABS_HAT0Y] {
            abs_setup(file, hat, (-1, 1), 0, 0)?;
        }
        Ok(())
    })
}

/// A controller's state as evdev events: every button and axis (the kernel passes on only what changed). Up is
/// negative on Linux's Y axes, positive in XInput's; the pad's arrows are the hat.
fn pad_events(state: &GamepadState) -> Vec<(u16, u16, i32)> {
    let mut events: Vec<(u16, u16, i32)> = PAD_BUTTONS
        .iter()
        .map(|&(bit, key)| (EV_KEY, key, i32::from(state.buttons & bit != 0)))
        .collect();
    let pressed = |bit: u16| i32::from(state.buttons & bit != 0);
    events.extend([
        (EV_ABS, ABS_X, i32::from(state.left_x)),
        (EV_ABS, ABS_Y, i32::from(!state.left_y)),
        (EV_ABS, ABS_RX, i32::from(state.right_x)),
        (EV_ABS, ABS_RY, i32::from(!state.right_y)),
        (EV_ABS, ABS_Z, i32::from(state.left_trigger)),
        (EV_ABS, ABS_RZ, i32::from(state.right_trigger)),
        (
            EV_ABS,
            ABS_HAT0X,
            pressed(gamepad::DPAD_RIGHT) - pressed(gamepad::DPAD_LEFT),
        ),
        (
            EV_ABS,
            ABS_HAT0Y,
            pressed(gamepad::DPAD_DOWN) - pressed(gamepad::DPAD_UP),
        ),
    ]);
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_structures_have_the_kernels_sizes() {
        // linux/uinput.h and linux/input.h on x86_64.
        assert_eq!(size_of::<Setup>(), 92);
        assert_eq!(size_of::<AbsSetup>(), 28);
        assert_eq!(size_of::<Event>(), 24);
        assert_eq!(UI_DEV_SETUP, 0x405c5503);
        assert_eq!(UI_ABS_SETUP, 0x401c5504);
        assert_eq!(UI_SET_EVBIT, 0x40045564);
    }

    #[test]
    fn a_controllers_state_is_xpads_events() {
        let state = GamepadState {
            buttons: gamepad::A | gamepad::DPAD_UP | gamepad::DPAD_LEFT | gamepad::GUIDE,
            left_trigger: 200,
            right_trigger: 0,
            left_x: -32768,
            left_y: 32767,
            right_x: 5,
            right_y: -32768,
        };
        let events = pad_events(&state);
        let value = |kind: u16, code: u16| {
            events
                .iter()
                .find(|&&(k, c, _)| k == kind && c == code)
                .map(|&(_, _, v)| v)
        };
        assert_eq!(value(EV_KEY, BTN_A), Some(1));
        assert_eq!(value(EV_KEY, BTN_B), Some(0));
        assert_eq!(value(EV_KEY, BTN_MODE), Some(1));
        // Up in XInput is up on Linux too: its smallest value.
        assert_eq!(value(EV_ABS, ABS_Y), Some(-32768));
        assert_eq!(value(EV_ABS, ABS_RY), Some(32767));
        assert_eq!(value(EV_ABS, ABS_X), Some(-32768));
        assert_eq!(value(EV_ABS, ABS_Z), Some(200));
        assert_eq!(value(EV_ABS, ABS_HAT0X), Some(-1));
        assert_eq!(value(EV_ABS, ABS_HAT0Y), Some(-1));
        assert_eq!(events.len(), PAD_BUTTONS.len() + 8);
    }
}
