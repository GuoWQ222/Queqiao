//! VB-CABLE, the virtual audio cable a viewer's microphone is played into on this PC (queqiao-audio's
//! virtual_microphone: what the agent plays into its speaker "CABLE Input" comes out of its microphone "CABLE Output",
//! which this PC's programs record). By VB-Audio Software. The origin of VB-CABLE : www.vb-cable.com . VB-CABLE is a
//! donationware, all participations are welcome. Its licence allows its package as is in another program's
//! installer, installed silently, where the person can tell it is VB-Audio's (packaging/windows/vbcable.txt).
//!
//! Installed with the service and without asking (the user, 2026-12-08: no choice, installed silently): by the
//! administrator's step (`--install-service`, `--install-virtual-cable`) or the service's update (SYSTEM), where this
//! PC has none of the cables the agent plays into (VB-CABLE, VoiceMeeter's, Virtual Audio Cable's). From the package
//! this installer carries, its pinned SHA-256 checked, unpacked into a folder of Program Files (never one the person
//! may change), with its setup's own switches for no window. Windows makes the new cable its default playback and
//! recording device (seen 2026-12-08 with pack 46 on Windows 11: sound went into the cable instead of the speakers):
//! the defaults from before are put back.
//!
//! What Queqiao put in it notes (HKLM\SOFTWARE\Queqiao, VirtualCable): its uninstall takes that cable away again, and an
//! update does not put back one the person removed since. A cable that was here before Queqiao stays.
//! A failure here never fails Queqiao's install: a microphone sent in a session is then not heard here, and the report
//! says why.

use std::collections::{BTreeSet, HashSet};
use std::os::windows::process::CommandExt;
use std::time::{Duration, Instant};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteKeyW, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegSetValueExW,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::core::{GUID, PCWSTR};

use crate::install::{fresh_folder, program_files};
use crate::payload::{Entry, pinned};

/// packaging/windows/vbcable.txt: the package's file name, SHA-256 and address, its setup's name and switches.
const PINNED_FILE: &str = include_str!("../../../packaging/windows/vbcable.txt");
/// What the administrator's step did, in Program Files\Queqiao, for the person's install to report.
const LOG: &str = "virtual-cable.log";
/// Where Queqiao notes that it put the cable in (only administrators and SYSTEM may change it).
const MARK_KEY: &str = r"SOFTWARE\Queqiao";
const MARK_VALUE: &str = "VirtualCable";
/// How long its setup may take (it installs a driver; Windows may be busy with another installation first).
const SETUP: Duration = Duration::from_secs(300);
/// How long the cable's devices may take to come (or go) after its setup.
const DEVICES: Duration = Duration::from_secs(30);
/// How long Windows' defaults are watched once the cable is here (it moves them a moment after a device comes), and
/// at most, while it still moves them.
const SETTLE: Duration = Duration::from_secs(5);
const SETTLE_MOST: Duration = Duration::from_secs(20);

/// The virtual cables the agent plays a viewer's microphone into, as queqiao-audio's pair_virtual_microphone pairs
/// them (keep the two alike): (its speaker's name parts, its microphone's name part). The first is VB-CABLE.
const CABLES: [(&[&str], &str); 3] = [
    (&["CABLE Input", "VB-Audio Virtual Cable"], "CABLE Output"),
    (&["VoiceMeeter Input"], "VoiceMeeter Output"),
    (&["Virtual Audio Cable"], "Virtual Audio Cable"),
];

/// Windows' default devices: of each flow (playback, recording) in each role (programs in general, media, calls).
const FLOWS: [(EDataFlow, &str); 2] = [(eRender, "playback"), (eCapture, "recording")];
const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

fn value(name: &str) -> &'static str {
    pinned(PINNED_FILE, name)
}

/// Whether `name` is VB-CABLE's package (not one of the programs placed for the person).
pub fn is_setup(name: &str) -> bool {
    name.eq_ignore_ascii_case(value("file"))
}

fn package(entries: &[Entry]) -> Option<&[u8]> {
    entries
        .iter()
        .find(|entry| is_setup(&entry.name))
        .map(|entry| entry.bytes.as_slice())
}

/// Whether `entries` hold VB-CABLE's package.
pub fn carried(entries: &[Entry]) -> bool {
    package(entries).is_some()
}

/// The cable among these speakers and microphones: (which of [`CABLES`], its speaker, its microphone).
fn cable(speakers: &[String], microphones: &[String]) -> Option<(usize, String, String)> {
    let has = |name: &str, part: &str| name.to_lowercase().contains(&part.to_lowercase());
    CABLES
        .iter()
        .enumerate()
        .find_map(|(index, (speaker_parts, microphone_part))| {
            let speaker = speakers
                .iter()
                .find(|name| speaker_parts.iter().any(|part| has(name, part)))?;
            let microphone = microphones.iter().find(|name| has(name, microphone_part))?;
            Some((index, speaker.clone(), microphone.clone()))
        })
}

/// COM on this thread while it lives (Windows' sound devices are COM objects).
struct Com(bool);

impl Com {
    fn init() -> Com {
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

#[derive(Clone, Debug)]
struct Device {
    id: String,
    name: String,
}

fn describe(device: &IMMDevice) -> Device {
    let id = match unsafe { device.GetId() } {
        Ok(id) => {
            let text = unsafe { id.to_string() }.unwrap_or_default();
            unsafe { CoTaskMemFree(Some(id.0 as *const _)) };
            text
        }
        Err(_) => String::new(),
    };
    let name = unsafe { device.OpenPropertyStore(STGM_READ) }
        .and_then(|store| unsafe { store.GetValue(&PKEY_Device_FriendlyName) })
        .map(|value| value.to_string())
        .unwrap_or_else(|_| "unnamed sound device".into());
    Device { id, name }
}

/// Windows' audio policy: the interface its own sound settings choose a default device with (queqiao-audio's
/// wasapi.rs has the same). It is in no SDK header; its place and methods have been the same since Windows 7. Only
/// `SetDefaultEndpoint` is called; the others hold their places in it.
#[allow(non_snake_case, dead_code)]
mod policy {
    use std::ffi::c_void;

    use windows::Win32::Media::Audio::ERole;
    use windows::core::{HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR, interface};

    #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut c_void) -> HRESULT;
        fn GetDeviceFormat(
            &self,
            device: PCWSTR,
            default: i32,
            format: *mut *mut c_void,
        ) -> HRESULT;
        fn ResetDeviceFormat(&self, device: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(
            &self,
            device: PCWSTR,
            endpoint: *const c_void,
            mix: *const c_void,
        ) -> HRESULT;
        fn GetProcessingPeriod(
            &self,
            device: PCWSTR,
            default: i32,
            period: *mut i64,
            minimum: *mut i64,
        ) -> HRESULT;
        fn SetProcessingPeriod(&self, device: PCWSTR, period: *const i64) -> HRESULT;
        fn GetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
        fn SetShareMode(&self, device: PCWSTR, mode: *const c_void) -> HRESULT;
        fn GetPropertyValue(
            &self,
            device: PCWSTR,
            effects: i32,
            key: *const c_void,
            value: *mut c_void,
        ) -> HRESULT;
        fn SetPropertyValue(
            &self,
            device: PCWSTR,
            effects: i32,
            key: *const c_void,
            value: *const c_void,
        ) -> HRESULT;
        pub fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
        fn SetEndpointVisibility(&self, device: PCWSTR, visible: i32) -> HRESULT;
    }
}

/// The class that gives `IPolicyConfig`.
const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// This PC's sound devices, as Windows has them now.
struct Sound {
    enumerator: IMMDeviceEnumerator,
}

impl Sound {
    fn new() -> Result<Sound, String> {
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map(|enumerator| Sound { enumerator })
            .map_err(|e| format!("Windows' sound devices: {}", e.message()))
    }

    /// The working devices of a flow.
    fn devices(&self, flow: EDataFlow) -> Vec<Device> {
        let Ok(found) = (unsafe {
            self.enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
        }) else {
            return Vec::new();
        };
        let count = unsafe { found.GetCount() }.unwrap_or(0);
        (0..count)
            .filter_map(|index| unsafe { found.Item(index) }.ok())
            .map(|device| describe(&device))
            .collect()
    }

    fn cable(&self) -> Option<(usize, String, String)> {
        let names = |flow| -> Vec<String> {
            self.devices(flow)
                .into_iter()
                .map(|device| device.name)
                .collect()
        };
        cable(&names(eRender), &names(eCapture))
    }

    /// Whether VB-CABLE's devices are here.
    fn vb_cable(&self) -> bool {
        self.cable().is_some_and(|(index, ..)| index == 0)
    }

    /// Every working device's id.
    fn ids(&self) -> HashSet<String> {
        FLOWS
            .iter()
            .flat_map(|(flow, _)| self.devices(*flow))
            .map(|device| device.id)
            .collect()
    }

    /// Windows' default device of each flow in each role ([`FLOWS`] by [`ROLES`]).
    fn defaults(&self) -> Vec<Option<Device>> {
        FLOWS
            .iter()
            .flat_map(|(flow, _)| ROLES.iter().map(move |role| (*flow, *role)))
            .map(|(flow, role)| {
                unsafe { self.enumerator.GetDefaultAudioEndpoint(flow, role) }
                    .ok()
                    .map(|device| describe(&device))
            })
            .collect()
    }

    /// Capture the values even when Windows leaves every role alone during installation.
    fn log_defaults(stage: &str, defaults: &[Option<Device>], lines: &mut Vec<String>) {
        for ((_, flow), roles) in FLOWS.iter().zip(defaults.as_chunks::<{ ROLES.len() }>().0) {
            let names = roles
                .iter()
                .map(|d| d.as_ref().map_or("none", |d| d.name.as_str()))
                .collect::<Vec<_>>()
                .join(" | ");
            lines.push(format!(
                "{stage} {flow} (console | multimedia | communications): {names}"
            ));
        }
    }

    /// Waits up to [`DEVICES`] for VB-CABLE's devices to be here (`come`) or gone; whether they did.
    fn wait_for_cable(&self, come: bool) -> bool {
        let deadline = Instant::now() + DEVICES;
        loop {
            if self.vb_cable() == come {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Puts back each of Windows' defaults that moved from `before` onto a device not among `known` (one the cable's
    /// setup brought), watching for [`SETTLE`] (longer, up to [`SETTLE_MOST`], while it still moves them). What it put
    /// back, what it could not, and what had no default to go back to, as report lines.
    fn keep_defaults(&self, before: &[Option<Device>], known: &HashSet<String>) -> Vec<String> {
        let policy: Result<policy::IPolicyConfig, String> =
            unsafe { CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }.map_err(|e| {
                format!(
                    "Windows' default devices cannot be changed ({})",
                    e.message()
                )
            });
        let started = Instant::now();
        let mut deadline = started + SETTLE;
        let mut notes = BTreeSet::new();
        loop {
            for (index, (was, now)) in before.iter().zip(self.defaults()).enumerate() {
                let (kind, role) = (FLOWS[index / ROLES.len()].1, ROLES[index % ROLES.len()]);
                let Some(now) = now else { continue };
                if known.contains(&now.id) || was.as_ref().is_some_and(|was| was.id == now.id) {
                    continue;
                }
                let Some(was) = was else {
                    notes.insert(format!(
                        "this PC had no {kind} device: {} is Windows' default now",
                        now.name
                    ));
                    continue;
                };
                let wide: Vec<u16> = was.id.encode_utf16().chain(Some(0)).collect();
                let put = policy.as_ref().map_err(String::clone).and_then(|policy| {
                    unsafe { policy.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), role) }
                        .ok()
                        .map_err(|e| e.message())
                });
                notes.insert(match put {
                    Ok(()) => {
                        deadline = deadline.max(Instant::now() + Duration::from_secs(2));
                        format!(
                            "Windows made {} its default {kind} device: {} is again",
                            now.name, was.name
                        )
                    }
                    Err(error) => format!(
                        "Windows made {} its default {kind} device; {} could not be put back: {error}",
                        now.name, was.name
                    ),
                });
            }
            if Instant::now() >= deadline.min(started + SETTLE_MOST) {
                return notes.into_iter().collect();
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// The package's files, its SHA-256 checked against the pinned one first.
fn unpacked(entries: &[Entry]) -> Result<Vec<(String, Vec<u8>)>, String> {
    use sha2::{Digest, Sha256};
    let bytes = package(entries).ok_or("this installer carries no VB-CABLE package")?;
    let digest: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != value("sha256") {
        return Err(format!(
            "the VB-CABLE package carried is not the one pinned (SHA-256 {digest})"
        ));
    }
    let files = unzip(bytes)?;
    if !files.iter().any(|(name, _)| name == value("setup")) {
        return Err(format!("the VB-CABLE package holds no {}", value("setup")));
    }
    Ok(files)
}

/// The files of a zip archive (its central directory's entries, stored or deflated), each checked against its size
/// and CRC-32. Plain file names only (VB-CABLE's package has no folders): nothing can land outside the folder.
fn unzip(zip: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    const CUT: &str = "the zip archive is cut short";
    let u16_at = |at: usize| -> Result<usize, String> {
        zip.get(at..at + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or_else(|| CUT.to_string())
    };
    let u32_at = |at: usize| -> Result<u32, String> {
        zip.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| CUT.to_string())
    };
    // Its end record: 22 bytes and a comment of at most 64 KiB, at the very end.
    let last = zip.len().checked_sub(22).ok_or("not a zip archive")?;
    let end = (last.saturating_sub(0xFFFF)..=last)
        .rev()
        .find(|&at| zip[at..].starts_with(b"PK\x05\x06"))
        .ok_or("not a zip archive")?;
    let count = u16_at(end + 10)?;
    let mut at = u32_at(end + 16)? as usize;
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        if zip.get(at..at + 4) != Some(b"PK\x01\x02".as_slice()) {
            return Err("the zip archive's directory is damaged".into());
        }
        let (flags, method, crc) = (u16_at(at + 8)?, u16_at(at + 10)?, u32_at(at + 16)?);
        let (packed, size) = (u32_at(at + 20)? as usize, u32_at(at + 24)? as usize);
        let name_length = u16_at(at + 28)?;
        let name = zip.get(at + 46..at + 46 + name_length).ok_or(CUT)?;
        let name = String::from_utf8(name.to_vec())
            .map_err(|_| "a name in the zip archive is not text".to_string())?;
        let local = u32_at(at + 42)? as usize;
        at += 46 + name_length + u16_at(at + 30)? + u16_at(at + 32)?;
        if !crate::payload::valid_name(&name) {
            return Err(format!(
                "the zip archive holds {name:?}, not a plain file name"
            ));
        }
        if flags & 1 != 0 {
            return Err(format!("{name} is encrypted in the zip archive"));
        }
        if zip.get(local..local + 4) != Some(b"PK\x03\x04".as_slice()) {
            return Err(format!("{name}: the zip archive is damaged"));
        }
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = zip.get(start..start + packed).ok_or(CUT)?;
        let bytes = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, size)
                .map_err(|e| format!("{name}: {e:?}"))?,
            other => return Err(format!("{name}: packed with method {other}")),
        };
        if bytes.len() != size || crc32(&bytes) != crc {
            return Err(format!("{name} in the zip archive is damaged"));
        }
        files.push((name, bytes));
    }
    Ok(files)
}

/// The zip format's CRC-32 (IEEE 802.3, reflected).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Runs VB-CABLE's setup with `switches` from the package's files, in a folder of Program Files made new for it; its
/// exit code.
fn run_setup(files: &[(String, Vec<u8>)], switches: &str) -> Result<Option<i32>, String> {
    use std::io::Write;
    let staging = program_files().with_file_name("Queqiao.vbcable");
    fresh_folder(&staging)?;
    for (name, bytes) in files {
        let path = staging.join(name);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut out| out.write_all(bytes))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let started = Instant::now();
    let mut child = std::process::Command::new(staging.join(value("setup")))
        .args(switches.split_whitespace())
        .current_dir(&staging)
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map_err(|e| format!("starting its setup: {e}"))?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < SETUP => std::thread::sleep(Duration::from_millis(500)),
            // Left to finish (its folder with it): stopping a driver's installation half way leaves it worse.
            Ok(None) => {
                return Err(format!("its setup still runs after {} s", SETUP.as_secs()));
            }
            Err(error) => return Err(format!("waiting for its setup: {error}")),
        }
    };
    let _ = std::fs::remove_dir_all(&staging);
    Ok(status.code())
}

/// Whether the administrator's step would put VB-CABLE in: no cable is here, and none that Queqiao put in was removed
/// since.
pub fn wanted() -> bool {
    let _com = Com::init();
    mark().is_none() && Sound::new().is_ok_and(|sound| sound.cable().is_none())
}

/// As an administrator or SYSTEM: nothing where a cable is here (or Queqiao's was removed since); else VB-CABLE's
/// setup from this installer's package, its devices seen, and Windows' defaults from before put back.
pub fn install(entries: &[Entry], lines: &mut Vec<String>) -> Result<(), String> {
    let _com = Com::init();
    let sound = Sound::new()?;
    if let Some((_, speaker, microphone)) = sound.cable() {
        lines.push(format!(
            "a virtual cable is here already ({speaker}, {microphone}): used as it is"
        ));
        return Ok(());
    }
    if let Some(note) = mark() {
        lines.push(format!(
            "VB-CABLE, which Queqiao put in ({note}), was removed since: not put back"
        ));
        return Ok(());
    }
    let files = unpacked(entries)?;
    let (known, before) = (sound.ids(), sound.defaults());
    Sound::log_defaults("before VB-CABLE setup", &before, lines);
    let started = Instant::now();
    let code = run_setup(&files, value("install"))?;
    let here = sound.wait_for_cable(true);
    // Put back whatever the setup did: also when its devices did not come.
    lines.extend(sound.keep_defaults(&before, &known));
    Sound::log_defaults("after restoring defaults", &sound.defaults(), lines);
    // Noted once its setup put the driver in, even if Windows shows no devices of it (its audio service off), so that
    // the uninstall takes it away again.
    if here || code == Some(0) {
        set_mark(&format!(
            "{}, Queqiao {}",
            value("file"),
            env!("CARGO_PKG_VERSION")
        ))?;
    }
    if !here {
        return Err(format!(
            "its setup ended (exit code {code:?}), but no VB-CABLE devices came"
        ));
    }
    lines.push(format!(
        "VB-CABLE (www.vb-cable.com, a donationware) installed in {:.1} s{}: a microphone sent in a session is heard here",
        started.elapsed().as_secs_f64(),
        match code {
            Some(0) => String::new(),
            code => format!(" (its setup's exit code {code:?})"),
        }
    ));
    Ok(())
}

/// [`install`], with what happened also written to Program Files\Queqiao\virtual-cable.log for the person's install
/// to report ([`report_lines`]). A failure does not matter to Queqiao's install.
pub fn install_reported(entries: &[Entry], lines: &mut Vec<String>) -> Result<(), String> {
    let mut own = Vec::new();
    let result = install(entries, &mut own);
    if let Err(error) = &result {
        own.push(format!(
            "VB-CABLE not installed ({error}): a microphone sent in a session is not heard here"
        ));
    }
    let folder = program_files();
    if folder.is_dir() {
        let _ = std::fs::write(folder.join(LOG), own.join("\r\n") + "\r\n");
    }
    lines.extend(own.into_iter().map(|line| format!("microphone: {line}")));
    result
}

/// What the administrator's step wrote ([`install_reported`]), for the person's install report.
pub fn report_lines() -> Vec<String> {
    std::fs::read_to_string(program_files().join(LOG))
        .map(|text| {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| format!("microphone: {line}"))
                .collect()
        })
        .unwrap_or_default()
}

/// Queqiao's uninstall, as an administrator: VB-CABLE taken away if Queqiao put it in (its setup from this installer's
/// package, with its switches to remove); one that was here before stays.
pub fn remove(entries: &[Entry], lines: &mut Vec<String>) -> Result<(), String> {
    let _com = Com::init();
    let sound = Sound::new()?;
    let Some(note) = mark() else {
        if sound.vb_cable() {
            lines.push("VB-CABLE stays: Queqiao did not put it in".into());
        }
        return Ok(());
    };
    if !sound.vb_cable() && !std::path::Path::new(&installed_setup()).is_file() {
        clear_mark();
        lines.push(format!(
            "VB-CABLE, which Queqiao put in ({note}), was removed already"
        ));
        return Ok(());
    }
    let started = Instant::now();
    let code = run_setup(&unpacked(entries)?, value("remove"))?;
    if !sound.wait_for_cable(false) {
        return Err(format!(
            "VB-CABLE's setup ended (exit code {code:?}), but its devices are still here"
        ));
    }
    clear_mark();
    lines.push(format!(
        "VB-CABLE, which Queqiao put in, is removed ({:.1} s)",
        started.elapsed().as_secs_f64()
    ));
    Ok(())
}

/// Where VB-CABLE's setup keeps a copy of itself while it is installed (its Apps & features entry runs it from there):
/// the driver is in even when Windows shows no devices of it (its audio service off).
fn installed_setup() -> String {
    format!(
        "{}\\VB\\CABLE\\{}",
        queqiao_core::platform::program_files().display(),
        value("setup")
    )
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// What Queqiao noted when it put VB-CABLE in (the package and Queqiao's version), if it did.
fn mark() -> Option<String> {
    let (key, name) = (wide(MARK_KEY), wide(MARK_VALUE));
    let mut buffer = vec![0u16; 512];
    let mut size = (buffer.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let length = (size as usize / 2).saturating_sub(1).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..length]))
}

fn set_mark(text: &str) -> Result<(), String> {
    let (key, name, data) = (wide(MARK_KEY), wide(MARK_VALUE), wide(text));
    let mut handle = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            None,
        )
    }
    .ok()
    .map_err(|e| format!("HKLM\\{MARK_KEY}: {}", e.message()))?;
    let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
    let result =
        unsafe { RegSetValueExW(handle, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes)) };
    let _ = unsafe { RegCloseKey(handle) };
    result
        .ok()
        .map_err(|e| format!("HKLM\\{MARK_KEY}\\{MARK_VALUE}: {}", e.message()))
}

/// The note taken away, and HKLM\SOFTWARE\Queqiao with it when nothing else is in it.
fn clear_mark() {
    let (key, name) = (wide(MARK_KEY), wide(MARK_VALUE));
    let removed = unsafe {
        RegDeleteKeyValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
        )
    };
    if removed.is_err() && removed != ERROR_FILE_NOT_FOUND {
        return;
    }
    let mut handle = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    }
    .is_err()
    {
        return;
    }
    let (mut keys, mut values) = (u32::MAX, u32::MAX);
    let read = unsafe {
        RegQueryInfoKeyW(
            handle,
            None,
            None,
            None,
            Some(&mut keys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    };
    let _ = unsafe { RegCloseKey(handle) };
    if read.is_ok() && keys == 0 && values == 0 {
        let _ = unsafe { RegDeleteKeyW(HKEY_LOCAL_MACHINE, PCWSTR(key.as_ptr())) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_is_pinned() {
        assert!(value("file").ends_with(".zip"));
        assert!(crate::payload::valid_name(value("file")));
        assert_eq!(value("sha256").len(), 64);
        assert!(
            value("sha256")
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert!(value("url").starts_with("https://download.vb-audio.com/"));
        assert!(value("url").ends_with(value("file")));
        assert_eq!(value("setup"), "VBCABLE_Setup_x64.exe");
        // No window, whether it installs or removes.
        assert_eq!(value("install"), "-i -h");
        assert_eq!(value("remove"), "-u -h");
        assert!(is_setup(&value("file").to_ascii_lowercase()));
        assert!(!is_setup("queqiao-agent.exe"));
        // What its licence asks the installer to say, said where the package is pinned.
        assert!(PINNED_FILE.contains("The origin of VB-CABLE : www.vb-cable.com"));
        assert!(PINNED_FILE.contains("VB-CABLE is a donationware, all participations are welcome"));
    }

    #[test]
    fn crc32_is_the_zip_formats() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    /// A zip archive of `files`: (name, bytes, deflated).
    fn zip_of(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut out, mut directory) = (Vec::new(), Vec::new());
        for (name, bytes, deflated) in files {
            let data = if *deflated {
                miniz_oxide::deflate::compress_to_vec(bytes, 6)
            } else {
                bytes.to_vec()
            };
            let method: u16 = if *deflated { 8 } else { 0 };
            let common = |record: &mut Vec<u8>| {
                record.extend(20u16.to_le_bytes()); // version needed
                record.extend(0u16.to_le_bytes()); // flags
                record.extend(method.to_le_bytes());
                record.extend([0u8; 4]); // time, date
                record.extend(crc32(bytes).to_le_bytes());
                record.extend((data.len() as u32).to_le_bytes());
                record.extend((bytes.len() as u32).to_le_bytes());
                record.extend((name.len() as u16).to_le_bytes());
                record.extend(0u16.to_le_bytes()); // extra
            };
            let offset = out.len() as u32;
            out.extend(b"PK\x03\x04");
            common(&mut out);
            out.extend(name.as_bytes());
            out.extend(&data);
            directory.extend(b"PK\x01\x02");
            directory.extend(20u16.to_le_bytes()); // made by
            common(&mut directory);
            directory.extend([0u8; 6]); // comment length, disk, internal attributes
            directory.extend(0u32.to_le_bytes()); // external attributes
            directory.extend(offset.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let at = out.len() as u32;
        out.extend(&directory);
        out.extend(b"PK\x05\x06");
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((directory.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    #[test]
    fn a_zip_is_unpacked_and_checked() {
        let text = b"VB-CABLE driver ".repeat(400);
        let zip = zip_of(&[
            ("readme.txt", b"plain", false),
            ("VBCABLE_Setup_x64.exe", &text, true),
        ]);
        let files = unzip(&zip).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0], ("readme.txt".to_string(), b"plain".to_vec()));
        assert_eq!(files[1].0, "VBCABLE_Setup_x64.exe");
        assert_eq!(files[1].1, text);
        // A damaged byte in a file's data.
        let mut damaged = zip.clone();
        damaged[30 + "readme.txt".len()] ^= 1;
        assert!(unzip(&damaged).unwrap_err().contains("damaged"));
        // Nothing outside the folder, nor in a folder.
        for name in ["..\\evil.exe", "../evil.exe", "sub/file.txt", "C:evil"] {
            let zip = zip_of(&[(name, b"x", false)]);
            assert!(unzip(&zip).unwrap_err().contains("not a plain file name"));
        }
        assert!(unzip(b"not a zip").is_err());
        assert!(unzip(&zip[..zip.len() - 5]).is_err());
    }

    #[test]
    fn the_cables_are_the_agents() {
        let speakers = vec!["Speakers (Realtek(R) Audio)".to_string()];
        let microphones = vec!["Microphone Array (Realtek(R) Audio)".to_string()];
        assert_eq!(cable(&speakers, &microphones), None);
        let mut with_vb = speakers.clone();
        with_vb.push("CABLE In 16ch (VB-Audio Virtual Cable)".into());
        let mut vb_microphones = microphones.clone();
        vb_microphones.push("CABLE Output (VB-Audio Virtual Cable)".into());
        assert_eq!(
            cable(&with_vb, &vb_microphones).map(|found| found.0),
            Some(0)
        );
        // Its speaker alone (its microphone turned off) is no cable to play a microphone into.
        assert_eq!(cable(&with_vb, &microphones), None);
        let voicemeeter = (
            vec!["VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)".to_string()],
            vec!["VoiceMeeter Output (VB-Audio VoiceMeeter VAIO)".to_string()],
        );
        assert_eq!(
            cable(&voicemeeter.0, &voicemeeter.1).map(|found| found.0),
            Some(1)
        );
    }
}
