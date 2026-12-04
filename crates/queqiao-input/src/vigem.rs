//! A viewer's game controllers played on Windows (`Message::Gamepad`; Linux: uinput.rs): each a virtual wired Xbox 360
//! controller on ViGEmBus, the virtual controller bus driver Nefarius Software Solutions published (BSD-3-Clause; the
//! installer runs its official setup where no bus runs: docs/DEVELOPMENT.md, Packages). XInput, DirectInput and Steam
//! take it as a real one (Microsoft's own driver, xusb22, runs it). Windows has no way to make a game controller
//! without such a driver.
//!
//! Queqiao speaks to the bus itself with DeviceIoControl on its device interface, as its published interface
//! (ViGEmClient's BusShared.h and Common.h, MIT) describes it: the interface version checked once, then for each
//! controller a target plugged in (its serial number this side's choice, the first free from 1), a wait until Windows
//! made its device, a report for each state (its layout is XInput's, as `GamepadState`'s), and an unplug when it goes.
//! The bus unplugs a handle's targets itself when the handle closes (a session that ended abruptly).
//!
//! All of it on a thread of its own: making a controller takes Windows a moment (device installation), which the
//! session's loop does not wait for. States that pile up meanwhile go as the newest of each controller, and a state the
//! bus turns away (it takes one only while the Xbox driver above it has a read waiting) is sent again until taken.
//! Rumble is not sent back (as on Linux).

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use queqiao_core::protocol::{GamepadState, MAX_GAMEPADS};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_ITEMS, GENERIC_READ, GENERIC_WRITE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::{GUID, HRESULT, PCWSTR};

/// The bus's device interface: {96E42B22-F5E9-42F8-B043-ED0F932F014F}.
const BUS_INTERFACE: GUID = GUID::from_u128(0x96e42b22_f5e9_42f8_b043_ed0f932f014f);
/// The interface version the bus is asked to take (it refuses another).
const INTERFACE_VERSION: u32 = 1;
/// Its targets' kind: a wired Xbox 360 controller.
const XBOX_360_WIRED: u32 = 0;
/// Microsoft's Xbox 360 controller (045e:028e), as the bus makes it by default and Linux's side makes it too.
const XBOX_360_IDS: (u16, u16) = (0x045e, 0x028e);
/// How soon a state the bus turned away is sent again.
const RETRY: Duration = Duration::from_millis(2);
/// How long a state may wait for the bus before it is given up (and the viewer told why): a controller Windows has not
/// seen before gets its driver set up first, which takes seconds.
const GIVE_UP: Duration = Duration::from_secs(30);
/// The serial numbers tried for a new target (another program on the bus may hold some).
const SERIALS: std::ops::RangeInclusive<u32> = 1..=64;

/// CTL_CODE(FILE_DEVICE_BUS_EXTENDER, function, METHOD_BUFFERED, FILE_WRITE_DATA).
const fn control_code(function: u32) -> u32 {
    const FILE_DEVICE_BUS_EXTENDER: u32 = 0x2a;
    const FILE_WRITE_DATA: u32 = 2;
    const METHOD_BUFFERED: u32 = 0;
    (FILE_DEVICE_BUS_EXTENDER << 16) | (FILE_WRITE_DATA << 14) | (function << 2) | METHOD_BUFFERED
}

const PLUG_IN: u32 = control_code(0x801);
const UNPLUG: u32 = control_code(0x802);
const CHECK_VERSION: u32 = control_code(0x803);
const WAIT_DEVICE_READY: u32 = control_code(0x804);
const XUSB_SUBMIT_REPORT: u32 = control_code(0xa02);

/// VIGEM_PLUGIN_TARGET.
#[repr(C)]
struct PlugIn {
    size: u32,
    serial: u32,
    kind: u32,
    vendor: u16,
    product: u16,
}

/// VIGEM_UNPLUG_TARGET, VIGEM_WAIT_DEVICE_READY and VIGEM_CHECK_VERSION: a size and one number.
#[repr(C)]
struct One {
    size: u32,
    value: u32,
}

impl One {
    fn new(value: u32) -> One {
        One {
            size: size_of::<One>() as u32,
            value,
        }
    }
}

/// XUSB_REPORT: XInput's XINPUT_GAMEPAD.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Report {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_x: i16,
    left_y: i16,
    right_x: i16,
    right_y: i16,
}

impl From<&GamepadState> for Report {
    fn from(state: &GamepadState) -> Report {
        Report {
            buttons: state.buttons,
            left_trigger: state.left_trigger,
            right_trigger: state.right_trigger,
            left_x: state.left_x,
            left_y: state.left_y,
            right_x: state.right_x,
            right_y: state.right_y,
        }
    }
}

/// XUSB_SUBMIT_REPORT.
#[repr(C)]
struct SubmitReport {
    size: u32,
    serial: u32,
    report: Report,
}

/// The bus, opened.
struct Bus(HANDLE);

// The handle is used by one thread at a time (the worker's).
unsafe impl Send for Bus {}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Where the bus's device is, if one runs.
fn bus_path() -> Result<Option<Vec<u16>>, String> {
    loop {
        let mut length = 0u32;
        let result = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut length,
                &BUS_INTERFACE,
                PCWSTR::null(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result != CR_SUCCESS {
            return Err(format!(
                "listing ViGEmBus' interface: CONFIGRET {}",
                result.0
            ));
        }
        if length <= 1 {
            return Ok(None);
        }
        let mut list = vec![0u16; length as usize];
        let result = unsafe {
            CM_Get_Device_Interface_ListW(
                &BUS_INTERFACE,
                PCWSTR::null(),
                &mut list,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result == CR_BUFFER_SMALL {
            continue;
        }
        if result != CR_SUCCESS {
            return Err(format!(
                "listing ViGEmBus' interface: CONFIGRET {}",
                result.0
            ));
        }
        // The first path of the list (NUL-separated), with its NUL.
        let end = list.iter().position(|&c| c == 0).unwrap_or(list.len());
        if end == 0 {
            return Ok(None);
        }
        list.truncate(end);
        list.push(0);
        return Ok(Some(list));
    }
}

impl Bus {
    /// The bus, its interface version checked; an error says what the person lacks.
    fn open() -> Result<Bus, String> {
        let path = bus_path()?.ok_or(
            "game controllers need ViGEmBus, the virtual controller driver Queqiao's installer adds: none runs here",
        )?;
        let handle = unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|e| format!("opening ViGEmBus: {}", e.message()))?;
        let bus = Bus(handle);
        bus.control(CHECK_VERSION, &One::new(INTERFACE_VERSION))
            .map_err(|e| {
                format!(
                    "ViGEmBus here does not take version {INTERFACE_VERSION} of its interface: {e}"
                )
            })?;
        Ok(bus)
    }

    /// One request with `input` and no output; returns when the bus answered.
    fn control<T>(&self, code: u32, input: &T) -> windows::core::Result<()> {
        let mut returned = 0u32;
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                Some(input as *const T as *const std::ffi::c_void),
                size_of::<T>() as u32,
                None,
                0,
                Some(&mut returned),
                None,
            )
        }
    }

    /// A new controller on the bus, once Windows made its device: its serial number.
    fn plug_in(&self) -> Result<u32, String> {
        let mut refused = String::new();
        for serial in SERIALS {
            let request = PlugIn {
                size: size_of::<PlugIn>() as u32,
                serial,
                kind: XBOX_360_WIRED,
                vendor: XBOX_360_IDS.0,
                product: XBOX_360_IDS.1,
            };
            // Refused: that serial number is another target's (another program's): the next one.
            if let Err(error) = self.control(PLUG_IN, &request) {
                refused = error.message();
                continue;
            }
            return match self.control(WAIT_DEVICE_READY, &One::new(serial)) {
                Ok(()) => Ok(serial),
                // A bus before 1.17 has no such request: its device is taken as made.
                Err(error) if error.code() == HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) => {
                    Ok(serial)
                }
                Err(error) => {
                    self.unplug(serial);
                    Err(format!("ViGEmBus made no controller: {}", error.message()))
                }
            };
        }
        Err(format!("ViGEmBus took no new controller: {refused}"))
    }

    /// The state sent to controller `serial`: `Ok(true)` taken, `Ok(false)` not yet (the bus hands a state only to a
    /// read the Xbox controller driver above it has waiting, and keeps none: none waits while that driver is still
    /// starting on a new controller, or for a moment after each state when they come quickly).
    fn report(&self, serial: u32, state: &GamepadState) -> Result<bool, String> {
        let request = SubmitReport {
            size: size_of::<SubmitReport>() as u32,
            serial,
            report: Report::from(state),
        };
        match self.control(XUSB_SUBMIT_REPORT, &request) {
            Ok(()) => Ok(true),
            Err(error) if error.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0) => Ok(false),
            Err(error) => Err(format!(
                "ViGEmBus refused a controller's state: {}",
                error.message()
            )),
        }
    }

    fn unplug(&self, serial: u32) {
        let _ = self.control(UNPLUG, &One::new(serial));
    }
}

enum Command {
    State(u8, GamepadState),
    Gone(u8),
}

/// A viewer's game controllers played on this PC: virtual Xbox 360 controllers on ViGEmBus, made with their first
/// state and gone with `gone` or the session.
pub struct Gamepads {
    /// The worker, started with the first state.
    worker: Option<(Sender<Command>, JoinHandle<()>)>,
    /// What went wrong there, told with the next state.
    errors: Option<Receiver<String>>,
}

impl Default for Gamepads {
    fn default() -> Self {
        Self::new()
    }
}

impl Gamepads {
    pub fn new() -> Gamepads {
        Gamepads {
            worker: None,
            errors: None,
        }
    }

    /// How many controllers a viewer may play here, or why none: ViGEmBus must run here.
    pub fn available() -> Result<u8, String> {
        Bus::open().map(|_| MAX_GAMEPADS)
    }

    /// Controller `index` is in `state` now (made first if new here). An error is one the worker met since the last
    /// call (making a controller, or a state refused).
    pub fn state(&mut self, index: u8, state: &GamepadState) -> Result<(), String> {
        if index >= MAX_GAMEPADS {
            return Ok(());
        }
        if self.worker.is_none() {
            let (commands, received) = channel();
            let (report, errors) = channel();
            let thread = std::thread::Builder::new()
                .name("queqiao-gamepads".into())
                .spawn(move || work(received, report))
                .map_err(|e| format!("game controllers: {e}"))?;
            self.worker = Some((commands, thread));
            self.errors = Some(errors);
        }
        if let Some((commands, _)) = &self.worker {
            let _ = commands.send(Command::State(index, *state));
        }
        match self.errors.as_ref().map(Receiver::try_recv) {
            Some(Ok(error)) => Err(error),
            _ => Ok(()),
        }
    }

    /// Controller `index` went from the viewer: its virtual one goes too.
    pub fn gone(&mut self, index: u8) {
        if index >= MAX_GAMEPADS {
            return;
        }
        if let Some((commands, _)) = &self.worker {
            let _ = commands.send(Command::Gone(index));
        }
    }
}

impl Drop for Gamepads {
    fn drop(&mut self) {
        // The worker unplugs its controllers once its commands end.
        if let Some((commands, thread)) = self.worker.take() {
            drop(commands);
            let _ = thread.join();
        }
    }
}

/// The worker: the bus opened with the first state, each controller plugged in with its first; at the end all
/// unplugged. Each controller's newest state is kept until the bus takes it (a viewer sends a state only when it
/// changes: one turned away would leave a button held there, or never pressed), tried again every [`RETRY`].
fn work(commands: Receiver<Command>, errors: Sender<String>) {
    let mut bus: Option<Bus> = None;
    // Each controller's serial number on the bus, the state still to send and since when it waits; whether making it
    // failed (not tried again until it goes).
    let mut pads: [Option<u32>; MAX_GAMEPADS as usize] = [None; MAX_GAMEPADS as usize];
    let mut waiting: [Option<(GamepadState, Instant)>; MAX_GAMEPADS as usize] =
        [None; MAX_GAMEPADS as usize];
    let mut failed = [false; MAX_GAMEPADS as usize];
    loop {
        let next = if waiting.iter().any(Option::is_some) {
            match commands.recv_timeout(RETRY) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            }
        };
        for command in next.into_iter().chain(commands.try_iter()) {
            match command {
                // Only the newest state of each matters; its wait counts from the first not yet taken.
                Command::State(index, state) => {
                    let i = usize::from(index);
                    if !failed[i] {
                        let since = waiting[i].map_or_else(Instant::now, |(_, since)| since);
                        waiting[i] = Some((state, since));
                    }
                }
                Command::Gone(index) => {
                    let i = usize::from(index);
                    waiting[i] = None;
                    failed[i] = false;
                    if let (Some(serial), Some(open)) = (pads[i].take(), bus.as_ref()) {
                        open.unplug(serial);
                    }
                }
            }
        }
        for i in 0..pads.len() {
            let Some((state, since)) = waiting[i] else {
                continue;
            };
            if bus.is_none() {
                match Bus::open() {
                    Ok(opened) => bus = Some(opened),
                    Err(error) => {
                        waiting[i] = None;
                        failed[i] = true;
                        let _ = errors.send(error);
                        continue;
                    }
                }
            }
            let Some(open) = bus.as_ref() else { continue };
            let serial = match pads[i] {
                Some(serial) => serial,
                None => match open.plug_in() {
                    Ok(serial) => {
                        pads[i] = Some(serial);
                        serial
                    }
                    Err(error) => {
                        waiting[i] = None;
                        failed[i] = true;
                        let _ = errors.send(error);
                        continue;
                    }
                },
            };
            match open.report(serial, &state) {
                Ok(true) => waiting[i] = None,
                Ok(false) if since.elapsed() < GIVE_UP => {}
                Ok(false) => {
                    waiting[i] = None;
                    let _ = errors.send(format!(
                        "ViGEmBus took no state for {} s: no Xbox controller driver reads controller {}",
                        GIVE_UP.as_secs(),
                        i + 1
                    ));
                }
                Err(error) => {
                    waiting[i] = None;
                    let _ = errors.send(error);
                }
            }
        }
    }
    if let Some(open) = bus.as_ref() {
        for serial in pads.iter().flatten() {
            open.unplug(*serial);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_codes_are_the_bus_ones() {
        assert_eq!(PLUG_IN, 0x2a_a004);
        assert_eq!(UNPLUG, 0x2a_a008);
        assert_eq!(CHECK_VERSION, 0x2a_a00c);
        assert_eq!(WAIT_DEVICE_READY, 0x2a_a010);
        assert_eq!(XUSB_SUBMIT_REPORT, 0x2a_a808);
    }

    #[test]
    fn requests_have_the_bus_layouts() {
        assert_eq!(size_of::<PlugIn>(), 16);
        assert_eq!(size_of::<One>(), 8);
        assert_eq!(size_of::<Report>(), 12);
        assert_eq!(size_of::<SubmitReport>(), 20);
        assert_eq!(std::mem::offset_of!(SubmitReport, report), 8);
        assert_eq!(std::mem::offset_of!(Report, left_x), 4);
    }
}
