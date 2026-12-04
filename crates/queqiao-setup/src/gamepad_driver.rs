//! The virtual game controller bus a viewer's controllers are played on (queqiao-input's vigem.rs): ViGEmBus, which
//! Windows needs for a program to make an Xbox controller. Where one runs already (another program put it in), it is
//! used as it is; where none does, the administrator's step runs the official setup this installer carries, unchanged
//! (packaging/windows/vigembus.txt pins its SHA-256; scripts\package.ps1 checks its publisher's signature too), with
//! its own switches for no windows and no restart. Staged in a folder of Program Files, as the display driver is.
//!
//! A failure here never fails Queqiao's install: game controllers are then unavailable, and the report says why.
//! Uninstalling Queqiao leaves ViGEmBus in: Apps & features lists it on its own, and other programs may use it.

use std::os::windows::process::CommandExt;
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DEVNODE_STATUS_FLAGS, CM_Get_DevNode_Status, CM_PROB, CR_SUCCESS, DIGCF_DEVICEINTERFACE,
    DIGCF_PRESENT, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiGetClassDevsW, SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::DEVPROPTYPE;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::core::{GUID, PCWSTR};

use crate::install::{fresh_folder, program_files};
use crate::payload::Entry;

/// packaging/windows/vigembus.txt: the setup's file name, SHA-256, address and switches.
const PINNED_FILE: &str = include_str!("../../../packaging/windows/vigembus.txt");
/// The bus's device interface (as queqiao-input's vigem.rs opens it).
const BUS_INTERFACE: GUID = GUID::from_u128(0x96e42b22_f5e9_42f8_b043_ed0f932f014f);
/// What the administrator's step did, in Program Files\Queqiao, for the person's install to report.
const LOG: &str = "gamepad-driver.log";
/// How long the setup may take (it installs a driver; Windows may be busy with another installation first).
const SETUP: Duration = Duration::from_secs(300);
/// How long the bus may take to start after its setup.
const START: Duration = Duration::from_secs(30);

/// A value of packaging/windows/vigembus.txt (`<name> <value>`).
fn pinned(name: &str) -> &'static str {
    PINNED_FILE
        .lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| {
            line.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix(' '))
        })
        .map(str::trim)
        .unwrap_or("")
}

/// Whether `name` is the setup's file (not one of the programs placed for the person).
pub fn is_setup(name: &str) -> bool {
    name.eq_ignore_ascii_case(pinned("file"))
}

fn setup(entries: &[Entry]) -> Option<&[u8]> {
    entries
        .iter()
        .find(|entry| is_setup(&entry.name))
        .map(|entry| entry.bytes.as_slice())
}

/// Whether `entries` hold the setup (an installer made with `package.ps1 -NoGamepadDriver` does not).
pub fn carried(entries: &[Entry]) -> bool {
    setup(entries).is_some()
}

/// The bus as Windows has it: its driver's version and whether it started.
struct Bus {
    version: String,
    started: bool,
    problem: u32,
}

/// The bus, if a device of it is present (any program's).
fn bus() -> Option<Bus> {
    let set = unsafe {
        SetupDiGetClassDevsW(
            Some(&BUS_INTERFACE),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }
    .ok()?;
    let mut data = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    let found = unsafe { SetupDiEnumDeviceInfo(set, 0, &mut data) }.is_ok();
    let bus = found.then(|| {
        let mut kind = DEVPROPTYPE::default();
        let mut buffer = [0u8; 128];
        let version = unsafe {
            SetupDiGetDevicePropertyW(
                set,
                &data,
                &crate::display_driver::DRIVER_VERSION,
                &mut kind,
                Some(&mut buffer),
                None,
                0,
            )
        }
        .ok()
        .map(|()| {
            let words: Vec<u16> = buffer
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .take_while(|&c| c != 0)
                .collect();
            String::from_utf16_lossy(&words)
        })
        .unwrap_or_default();
        let (mut status, mut problem) = (CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
        let read = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, data.DevInst, 0) };
        Bus {
            version,
            // DN_STARTED
            started: read == CR_SUCCESS && status.0 & 0x8 != 0 && problem.0 == 0,
            problem: problem.0,
        }
    });
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    bus
}

/// Whether a bus runs here (game controllers can be played).
pub fn running() -> bool {
    bus().is_some_and(|bus| bus.started)
}

/// As an administrator or SYSTEM: nothing where a bus runs; else the setup this installer carries run (checked against
/// its pinned SHA-256 first), and the bus seen started.
pub fn install(entries: &[Entry], lines: &mut Vec<String>) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    match bus() {
        Some(bus) if bus.started => {
            lines.push(format!(
                "ViGEmBus {} runs here already: used as it is",
                bus.version
            ));
            return Ok(());
        }
        Some(bus) => lines.push(format!(
            "ViGEmBus {} is here but not started (problem {}): its setup runs",
            bus.version, bus.problem
        )),
        None => {}
    }
    let bytes = setup(entries).ok_or("this installer carries no ViGEmBus setup")?;
    let digest: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != pinned("sha256") {
        return Err(format!(
            "the ViGEmBus setup carried is not the one pinned (SHA-256 {digest})"
        ));
    }
    let staging = program_files().with_file_name("Queqiao.vigembus");
    fresh_folder(&staging)?;
    let program = staging.join(pinned("file"));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&program)
        .and_then(|mut out| out.write_all(bytes))
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let started = Instant::now();
    let mut child = std::process::Command::new(&program)
        .args(pinned("switches").split_whitespace())
        .current_dir(&staging)
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map_err(|e| format!("starting its setup: {e}"))?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < SETUP => std::thread::sleep(Duration::from_millis(500)),
            // Left to finish: stopping an installation half way would leave Windows' installer state worse.
            Ok(None) => {
                return Err(format!(
                    "its setup still runs after {} s; game controllers once it is done",
                    SETUP.as_secs()
                ));
            }
            Err(error) => return Err(format!("waiting for its setup: {error}")),
        }
    };
    let _ = std::fs::remove_dir_all(&staging);
    match status.code() {
        Some(0) => {}
        // ERROR_SUCCESS_REBOOT_REQUIRED, ERROR_SUCCESS_REBOOT_INITIATED.
        Some(3010 | 1641) => lines.push("Windows asks for a restart to finish ViGEmBus".into()),
        // ERROR_INSTALL_ALREADY_RUNNING.
        Some(1618) => {
            return Err("another installation was running; the next install tries again".into());
        }
        code => return Err(format!("its setup ended with exit code {code:?}")),
    }
    let deadline = Instant::now() + START;
    loop {
        match bus() {
            Some(bus) if bus.started => {
                lines.push(format!(
                    "ViGEmBus {} installed and started in {:.1} s (game controllers available)",
                    bus.version,
                    started.elapsed().as_secs_f64()
                ));
                return Ok(());
            }
            found if Instant::now() >= deadline => {
                return Err(match found {
                    Some(bus) => format!(
                        "ViGEmBus {} is installed but did not start (problem {})",
                        bus.version, bus.problem
                    ),
                    None => "its setup ended, but no ViGEmBus device is here".into(),
                });
            }
            _ => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

/// [`install`], with what happened also written to Program Files\Queqiao\gamepad-driver.log for the person's install
/// to report ([`report_lines`]). A failure does not matter to Queqiao's install.
pub fn install_reported(entries: &[Entry], lines: &mut Vec<String>) -> Result<(), String> {
    let mut own = Vec::new();
    let result = install(entries, &mut own);
    if let Err(error) = &result {
        own.push(format!("game controllers are unavailable: {error}"));
    }
    let folder = program_files();
    if folder.is_dir() {
        let _ = std::fs::write(folder.join(LOG), own.join("\r\n") + "\r\n");
    }
    lines.extend(
        own.into_iter()
            .map(|line| format!("game controllers: {line}")),
    );
    result
}

/// Queqiao's uninstall: says that a bus here stays (its log went with Program Files\Queqiao).
pub fn left_in(lines: &mut Vec<String>) {
    if let Some(bus) = bus() {
        lines.push(format!(
            "ViGEmBus {} stays (game controllers): Apps & features lists it on its own, and other programs may use it",
            bus.version
        ));
    }
}

/// What the administrator's step wrote ([`install_reported`]), for the person's install report.
pub fn report_lines() -> Vec<String> {
    std::fs::read_to_string(program_files().join(LOG))
        .map(|text| {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| format!("game controllers: {line}"))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_is_pinned() {
        assert!(pinned("file").ends_with(".exe"));
        assert!(crate::payload::valid_name(pinned("file")));
        assert_eq!(pinned("sha256").len(), 64);
        assert!(
            pinned("sha256")
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert!(
            pinned("url").starts_with("https://github.com/nefarius/ViGEmBus/releases/download/")
        );
        assert!(pinned("url").ends_with(pinned("file")));
        // No restart and no window, whatever the setup would ask.
        assert!(pinned("switches").contains("/norestart"));
        assert!(pinned("switches").contains("/qn"));
        assert!(is_setup(&pinned("file").to_ascii_lowercase()));
        assert!(!is_setup("queqiao-agent.exe"));
    }
}
