//! What a device keeps between starts, in `%APPDATA%\Queqiao` (Linux: `$XDG_CONFIG_HOME/queqiao`, usually
//! `~/.config/queqiao`; macOS: `~/Library/Application Support/Queqiao`):
//! - `device.json`: the device's id and name, shared by its agent and viewer;
//! - `<role>.json`: the server, the pinned certificate fingerprint and the refresh token, which is
//!   encrypted with Windows' DPAPI for the current user (another user or PC cannot read it). On Linux and macOS with
//!   this person's own key and ChaCha20-Poly1305; the key is kept in the desktop's keyring (the Secret Service: GNOME
//!   Keyring, KWallet) or macOS' login keychain where there is one, else in `protect.key`, readable by them only
//!   (`protect_key`).

use std::path::PathBuf;

use queqiao_core::account::Role;
use queqiao_transport::Error;
use serde::{Deserialize, Serialize};
#[cfg(windows)]
use windows::Win32::Foundation::{HLOCAL, LocalFree};
#[cfg(windows)]
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
#[cfg(windows)]
use windows::core::PCWSTR;

use crate::keys::DeviceKey;
use crate::tls::err;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub id: String,
    pub name: String,
    /// The device's own key (kept in its own DPAPI-protected file, not in device.json).
    #[serde(skip)]
    pub key: Option<DeviceKey>,
    /// Made for a test or probe: its key and its pins of other devices live in memory only.
    #[serde(skip)]
    pub in_memory: bool,
    /// For a device in memory: the pins it starts with (the agent at the sign-in screen gets the person's).
    #[serde(skip)]
    pub preset_pins: Option<Vec<(String, String)>>,
}

impl DeviceIdentity {
    /// A device that exists only in memory (tests, probes): a new id from `label`, a new key.
    pub fn in_memory(label: &str) -> Result<DeviceIdentity, Error> {
        Ok(DeviceIdentity {
            id: format!("{label}-{}", random_hex(8)),
            name: label.to_string(),
            key: Some(DeviceKey::generate()?),
            in_memory: true,
            preset_pins: None,
        })
    }

    /// This device as handed over by the Queqiao service (the agent at the sign-in screen): all in memory.
    pub fn handed_over(
        id: &str,
        name: &str,
        pkcs8: &[u8],
        pins: Vec<(String, String)>,
    ) -> Result<DeviceIdentity, Error> {
        Ok(DeviceIdentity {
            id: id.to_string(),
            name: name.to_string(),
            key: Some(DeviceKey::from_pkcs8(pkcs8)?),
            in_memory: true,
            preset_pins: Some(pins),
        })
    }

    /// The tag sent with a password login (see `ClientMessage::Login`'s `machine`): this device's place, unless it is
    /// kept in memory (a test's or a probe's, or handed over by the service, whose own folder is not the person's),
    /// which replaces nothing.
    pub fn machine(&self) -> String {
        if self.in_memory {
            String::new()
        } else {
            machine_tag()
        }
    }

    /// This PC's identity: made once (random id, the computer's name), then reused; with its key.
    pub fn load_or_create() -> Result<DeviceIdentity, Error> {
        let mut identity = DeviceIdentity::load_or_create_file()?;
        identity.key = Some(DeviceKey::load_or_create()?);
        Ok(identity)
    }

    /// A new device for this PC: a new id and key (its name kept), in place of its files. For a PC whose device belongs
    /// to another account: logging out leaves it there, shown offline on that account's devices (the user,
    /// 2026-11-27: "Logging out doesnt mean removal from the device list on other computers, but only offline"), so
    /// logging in to a different account takes a new device. Logging in to the earlier account again later, the server
    /// puts it in the old one's place (the same PC: Store::same_machine).
    pub fn renew(&self) -> Result<DeviceIdentity, Error> {
        if self.in_memory {
            return Err(Error("a device in memory is not renewed".into()));
        }
        let key = DeviceKey::replace()?;
        let identity = DeviceIdentity {
            id: random_hex(16),
            name: self.name.clone(),
            key: None,
            in_memory: false,
            preset_pins: None,
        };
        let path = folder()?.join("device.json");
        std::fs::write(path, serde_json::to_string_pretty(&identity).map_err(err)?)?;
        Ok(DeviceIdentity {
            key: Some(key),
            ..identity
        })
    }

    fn load_or_create_file() -> Result<DeviceIdentity, Error> {
        let path = folder()?.join("device.json");
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(identity) = serde_json::from_str::<DeviceIdentity>(&text)
        {
            return Ok(identity);
        }
        let identity = DeviceIdentity {
            id: random_hex(16),
            name: this_pc_name(),
            key: None,
            in_memory: false,
            preset_pins: None,
        };
        // The agent and the viewer may start at the same moment: the first file written wins.
        let created = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| {
                use std::io::Write;
                file.write_all(serde_json::to_string_pretty(&identity)?.as_bytes())
            });
        match created {
            Ok(()) => Ok(identity),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                std::thread::sleep(std::time::Duration::from_millis(100));
                let text = std::fs::read_to_string(&path)?;
                serde_json::from_str(&text).map_err(err)
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// The account server a new installation's login form offers, and its certificate's fingerprint: given when Queqiao
/// is built for a server (QUEQIAO_DEFAULT_SERVER as host:port, QUEQIAO_DEFAULT_PIN), else empty (typed in the form).
/// The person can still type another server there.
pub const DEFAULT_SERVER: &str = match option_env!("QUEQIAO_DEFAULT_SERVER") {
    Some(server) => server,
    None => "",
};
pub const DEFAULT_PIN: &str = match option_env!("QUEQIAO_DEFAULT_PIN") {
    Some(pin) => pin,
    None => "",
};

/// The login of one program (agent or viewer) on this PC.
#[derive(Clone, Debug)]
pub struct SavedLogin {
    /// host:port of queqiao-server.
    pub server: String,
    /// SHA-256 of the server's certificate (hex).
    pub pin: String,
    pub refresh_token: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredLogin {
    server: String,
    pin: String,
    /// The refresh token, DPAPI-encrypted, hex.
    refresh_token: Option<String>,
}

/// No login yet: the server Queqiao was built for, if any.
impl Default for SavedLogin {
    fn default() -> Self {
        SavedLogin {
            server: DEFAULT_SERVER.to_string(),
            pin: DEFAULT_PIN.to_string(),
            refresh_token: None,
        }
    }
}

impl SavedLogin {
    pub fn load(role: Role) -> Option<SavedLogin> {
        let text = std::fs::read_to_string(folder().ok()?.join(file_name(role))).ok()?;
        let stored: StoredLogin = serde_json::from_str(&text).ok()?;
        let refresh_token = stored
            .refresh_token
            .and_then(|hex| unhex(&hex))
            .and_then(|sealed| unprotect(&sealed).ok())
            .and_then(|plain| String::from_utf8(plain).ok());
        Some(SavedLogin {
            server: stored.server,
            pin: stored.pin,
            refresh_token,
        })
    }

    pub fn save(&self, role: Role) -> Result<(), Error> {
        let refresh_token = match &self.refresh_token {
            Some(token) => Some(hex(&protect(token.as_bytes())?)),
            None => None,
        };
        let stored = StoredLogin {
            server: self.server.clone(),
            pin: self.pin.clone(),
            refresh_token,
        };
        let path = folder()?.join(file_name(role));
        std::fs::write(path, serde_json::to_string_pretty(&stored).map_err(err)?)?;
        Ok(())
    }
}

/// The saved login of each program. A test build (the agent's and viewer's test-switches) keeps its own, so tests on a
/// PC never touch the login of the person there: they did, and the login form then offered a test server and its
/// fingerprint (2026-11-23).
fn file_name(role: Role) -> &'static str {
    match (role, cfg!(feature = "test-files")) {
        (Role::Agent, false) => "agent.json",
        (Role::Viewer, false) => "viewer.json",
        (Role::Agent, true) => "agent.test.json",
        (Role::Viewer, true) => "viewer.test.json",
    }
}

/// This PC's name as the account lists it: Windows' computer name.
#[cfg(windows)]
fn this_pc_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into())
}

/// This Mac's name as the account lists it: its computer name (System Settings > General > Sharing), else the host
/// name without ".local".
#[cfg(target_os = "macos")]
fn this_pc_name() -> String {
    let computer = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|name| !name.is_empty());
    computer.unwrap_or_else(|| {
        let mut buffer = [0u8; 256];
        let named = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0;
        let length = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
        let host = String::from_utf8_lossy(&buffer[..length]).into_owned();
        let host = host.trim_end_matches(".local").to_string();
        if named && !host.is_empty() {
            host
        } else {
            "Mac".into()
        }
    })
}

/// This PC's name as the account lists it: the host name (the kernel's, as `hostname` prints it).
#[cfg(all(unix, not(target_os = "macos")))]
fn this_pc_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map(|name| name.trim().to_string())
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Linux PC".into())
}
/// `%APPDATA%\Queqiao` (Linux: `~/.config/queqiao`, this person's only), where this device keeps its files
/// ([`queqiao_core::config_folder`]).
pub fn folder() -> Result<PathBuf, Error> {
    Ok(queqiao_core::config_folder()?)
}

/// Sealed data on Linux: "QQS1", a 12-byte nonce, then ChaCha20-Poly1305 of the data with this person's key.
#[cfg(unix)]
const SEALED: &[u8; 4] = b"QQS1";

/// This person's key for `protect` on Linux: 32 random bytes, kept in the desktop's keyring (the Secret Service: GNOME
/// Keyring, KWallet) where there is one, as DPAPI keeps Windows' tied to the person's password; else in `protect.key`
/// (0600 in the 0700 folder: another user cannot read it, but a copy of the home folder holds it beside what it seals).
/// A key file from before goes into the keyring once it is there (read back first, then the file is removed); from
/// then on `protect.keyring` (no secret) says so, and a keyring that cannot be used later is an error instead of a new
/// key in a file, which would not open what the keyring's key sealed. Test builds keep theirs in the file (and never
/// wait on a keyring's prompt). Read once per process.
#[cfg(unix)]
fn protect_key() -> Result<ring::aead::LessSafeKey, Error> {
    static KEY: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);
    let mut kept = KEY.lock().map_err(|_| Error("the key's lock".into()))?;
    let bytes = match kept.as_ref() {
        Some(bytes) => bytes.clone(),
        None => {
            let bytes = protect_key_bytes()?;
            *kept = Some(bytes.clone());
            bytes
        }
    };
    let key = ring::aead::UnboundKey::new(&ring::aead::CHACHA20_POLY1305, &bytes)
        .map_err(|_| Error("this person's key is not a key".into()))?;
    Ok(ring::aead::LessSafeKey::new(key))
}

/// Where `crate::keyring` keeps the key, as the person reads it: the Secret Service's keyring, or macOS' login
/// keychain (keychain_mac.rs, with the same API). Not on HarmonyOS (`target_os = "linux"`, `target_env = "ohos"`).
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
const KEYRING: &str = "the desktop's keyring";
#[cfg(target_os = "macos")]
const KEYRING: &str = "the login keychain";

#[cfg(any(
    all(target_os = "linux", not(target_env = "ohos")),
    target_os = "macos"
))]
fn protect_key_bytes() -> Result<Vec<u8>, Error> {
    let folder = folder()?;
    let path = folder.join("protect.key");
    let marker = folder.join("protect.keyring");
    let note = format!("This person's key for Queqiao's saved login is kept in {KEYRING}.\n");
    // Unit tests keep out of the developer's own keyring, unless scripts/keyring_test_linux.sh gives them one.
    if cfg!(feature = "test-files")
        || (cfg!(test) && std::env::var_os("QUEQIAO_TEST_KEYRING").is_none())
    {
        return file_key(&path);
    }
    match crate::keyring::load() {
        Ok(Some(key)) if key.len() == 32 => {
            if std::fs::read(&path).is_ok_and(|bytes| bytes == key) {
                let _ = std::fs::remove_file(&path);
            }
            let _ = std::fs::write(&marker, &note);
            Ok(key)
        }
        Ok(Some(_)) => Err(Error(format!(
            "{KEYRING} holds something else than a key for Queqiao"
        ))),
        Ok(None) => {
            // The keyring is there and holds none yet: this person's key (from the file, or new) goes into it.
            let key = file_key(&path)?;
            // Read back before the file goes: a keyring that did not keep it leaves the file as it is.
            if let Ok(Some(back)) =
                crate::keyring::store(&key).and_then(|()| crate::keyring::load())
                && back == key
            {
                let _ = std::fs::write(&marker, &note);
                let _ = std::fs::remove_file(&path);
            }
            Ok(key)
        }
        Err(error) if marker.exists() && !path.exists() => Err(Error(format!(
            "this person's key is kept in {KEYRING}, which cannot be used now: {error}"
        ))),
        Err(_) => file_key(&path),
    }
}

/// Elsewhere (the BSDs, the phones: Android, iOS, HarmonyOS): the key file, in the app's own folder there.
#[cfg(all(
    unix,
    not(target_os = "macos"),
    any(not(target_os = "linux"), target_env = "ohos")
))]
fn protect_key_bytes() -> Result<Vec<u8>, Error> {
    file_key(&folder()?.join("protect.key"))
}

/// The key in `path` (0600), made the first time.
#[cfg(unix)]
fn file_key(path: &std::path::Path) -> Result<Vec<u8>, Error> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let bytes = match std::fs::read(path) {
        Ok(bytes) if bytes.len() == 32 => bytes,
        Ok(_) => return Err(Error(format!("{} is not a key", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut fresh = vec![0u8; 32];
            getrandom::fill(&mut fresh).map_err(|e| Error(format!("random: {e}")))?;
            // create_new: two programs starting at once do not both write one; the second reads the first's.
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
            {
                Ok(mut file) => {
                    file.write_all(&fresh)?;
                    file.sync_all()?;
                    fresh
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    std::fs::read(path)?
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    };
    if bytes.len() != 32 {
        return Err(Error(format!("{} is not a key", path.display())));
    }
    Ok(bytes)
}

#[cfg(unix)]
pub(crate) fn protect(data: &[u8]) -> Result<Vec<u8>, Error> {
    let key = protect_key()?;
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| Error(format!("random: {e}")))?;
    let mut sealed = data.to_vec();
    key.seal_in_place_append_tag(
        ring::aead::Nonce::assume_unique_for_key(nonce),
        ring::aead::Aad::from(SEALED),
        &mut sealed,
    )
    .map_err(|_| Error("sealing failed".into()))?;
    let mut out = SEALED.to_vec();
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

#[cfg(unix)]
pub(crate) fn unprotect(data: &[u8]) -> Result<Vec<u8>, Error> {
    let rest = data
        .strip_prefix(SEALED)
        .filter(|rest| rest.len() >= 12 + 16)
        .ok_or_else(|| Error("not sealed data".into()))?;
    let (nonce, sealed) = rest.split_at(12);
    let nonce = ring::aead::Nonce::try_assume_unique_for_key(nonce)
        .map_err(|_| Error("not sealed data".into()))?;
    let mut opened = sealed.to_vec();
    let plain = protect_key()?
        .open_in_place(nonce, ring::aead::Aad::from(SEALED), &mut opened)
        .map_err(|_| Error("sealed with another key, or changed".into()))?;
    Ok(plain.to_vec())
}

#[cfg(windows)]
pub(crate) fn protect(data: &[u8]) -> Result<Vec<u8>, Error> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    }
    .map_err(|e| Error(format!("DPAPI: {}", e.message())))?;
    Ok(take_blob(output))
}

#[cfg(windows)]
pub(crate) fn unprotect(data: &[u8]) -> Result<Vec<u8>, Error> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    }
    .map_err(|e| Error(format!("DPAPI: {}", e.message())))?;
    Ok(take_blob(output))
}

/// Copies a blob that Windows allocated and frees it.
#[cfg(windows)]
fn take_blob(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let bytes = unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize) }.to_vec();
    unsafe { LocalFree(Some(HLOCAL(blob.pbData.cast()))) };
    bytes
}

pub(crate) fn random_hex(count: usize) -> String {
    let mut bytes = vec![0u8; count];
    getrandom::fill(&mut bytes).expect("the system random number generator");
    hex(&bytes)
}

/// Where this device's identity is kept, as a tag: this PC's machine id and the folder of `device.json` (one for each
/// person on the PC, so two people's devices on one PC never replace each other), hashed with a fixed salt so the
/// server never learns the machine id. A reinstall makes a new device id at the same place: the server lets it
/// replace the earlier device of that place (2026-11-26: both stayed in the list, one offline). Empty when the
/// machine id cannot be read.
pub fn machine_tag() -> String {
    use sha2::{Digest, Sha256};
    let Some(id) = machine_id().filter(|id| !id.trim().is_empty()) else {
        return String::new();
    };
    let place = folder()
        .map(|folder| folder.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut hash = Sha256::new();
    hash.update(b"queqiao device place v1\0");
    hash.update(id.trim().as_bytes());
    hash.update(b"\0");
    hash.update(place.as_bytes());
    hex(&hash.finalize())
}

/// Windows' id of this installation (`MachineGuid`, made when Windows is set up).
#[cfg(windows)]
fn machine_id() -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    use windows::core::w;
    let mut buffer = [0u16; 128];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Cryptography"),
            w!("MachineGuid"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if read.is_err() {
        return None;
    }
    let length = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..length]))
}

/// This Mac's hardware id (IOPlatformUUID, as `ioreg` lists it).
#[cfg(target_os = "macos")]
fn machine_id() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    // ... "IOPlatformUUID" = "12345678-ABCD-..."
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find(|line| line.contains("\"IOPlatformUUID\""))
        .and_then(|line| line.rsplit('"').nth(1))
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// systemd's (or D-Bus's) id of this installation.
#[cfg(not(any(windows, target_os = "macos")))]
fn machine_id() -> Option<String> {
    std::fs::read_to_string("/etc/machine-id")
        .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
        .ok()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_and_hex() {
        let sealed = protect(b"refresh token").unwrap();
        assert_ne!(sealed, b"refresh token");
        assert_eq!(unprotect(&sealed).unwrap(), b"refresh token");
        // Changed or cut short: refused, not opened.
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(unprotect(&changed).is_err());
        assert!(unprotect(&sealed[..sealed.len() / 2]).is_err());
        assert_eq!(unhex(&hex(&[0, 255, 16])), Some(vec![0, 255, 16]));
        assert_eq!(random_hex(16).len(), 32);
    }

    #[test]
    fn the_machine_tag_is_steady_and_hides_the_id() {
        let id = machine_id().expect("this PC's machine id");
        let tag = machine_tag();
        assert_eq!(tag.len(), 64, "{tag}");
        assert_eq!(tag, machine_tag());
        assert!(!tag.contains(&id.trim().to_ascii_lowercase().replace('-', "")));
        // Tests' devices in memory send none.
        assert!(
            DeviceIdentity::in_memory("probe")
                .unwrap()
                .machine()
                .is_empty()
        );
    }

    /// Against a real keyring, in a home of its own (scripts/keyring_test_linux.sh): an earlier key file goes into the
    /// keyring (read back, then the file is removed), what it sealed still opens, and keeping a key again replaces the
    /// one item.
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    #[test]
    #[ignore]
    fn the_key_file_moves_into_the_keyring() {
        let folder = folder().unwrap();
        let file = folder.join("protect.key");
        let old: Vec<u8> = (200..232).collect();
        std::fs::write(&file, &old).unwrap();
        let sealed = protect(b"saved login").unwrap();
        assert!(!file.exists(), "the key file is still there");
        assert!(folder.join("protect.keyring").exists());
        assert_eq!(crate::keyring::load().unwrap(), Some(old));
        assert_eq!(unprotect(&sealed).unwrap(), b"saved login");
        let other: Vec<u8> = (0..32).collect();
        crate::keyring::store(&other).unwrap();
        assert_eq!(crate::keyring::load().unwrap(), Some(other));
    }
}
