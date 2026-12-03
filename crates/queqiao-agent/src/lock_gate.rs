//! The lock screen: while this PC is locked, a viewer sees and operates nothing of it until it gives this PC's Windows
//! password ("verify that it is you; this does not unlock it"), with a few tries. Someone helping from another account
//! is never asked (the person at the PC unlocks it).
//!
//! The account's own devices are no longer asked on Windows and Linux (the user, 2026-12-02: "No Queqiao check"; a
//! laptop's lock screen showed Queqiao's own password prompt, and its owner did not know which password it wanted, and a
//! Windows Hello PIN was refused): the gate is open for them ([`LockGate::open_for_account`]), they see the lock and
//! sign-in screens as they are (through the service's desktop helper) and unlock them there with the PIN or password
//! Windows (or the Linux greeter) asks for. A Mac's lock screen cannot be pictured, so there the password is still given
//! to Queqiao, which types it (mac/unlock.rs). Tests that check the gate (test_locked) keep it.
//!
//! The password is checked by Windows itself (LogonUserW, for the account signed in here); a few tries per session and
//! per PC, so that guessing never reaches Windows' own lockout of the account.
//!
//! On Linux (docs/LINUX.md) the gate is the same; the session counts as locked when logind says so (LockedHint), and
//! the password is checked by PAM: by the Queqiao service where it started this agent (it decides whose password it
//! is), else by this agent for its own account. On macOS (docs/MACOS.md) the window server says whether the screen is
//! locked, Open Directory checks the password (the service's check first, as on Linux), and a right one is then typed
//! at the lock screen (mac/unlock.rs).

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Wrong passwords a session may give.
pub const SESSION_TRIES: u32 = 5;
/// Wrong passwords for this PC in all sessions, in FAILURE_WINDOW.
const PC_TRIES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);

/// When wrong passwords were given here (all sessions), in Unix seconds; loaded from FAILURES_FILE when first needed. The
/// file keeps them for a new agent too: a restart (one a viewer asked for, a crash) gave five new tries before, so a
/// device of the account could guess without the limit (the security check of 2026-11-29, M-A). Wrong test passwords
/// (`check` with `expected`) are counted but not written there.
static FAILURES: Mutex<Option<Vec<u64>>> = Mutex::new(None);
const FAILURES_FILE: &str = "lock_failures.txt";
/// The agent for the sign-in screen: the Windows account ("DOMAIN\user") of the one who set it up.
static SIGN_IN_OWNER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The agent for the sign-in screen: whose Windows password it asks for.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn set_sign_in_owner(account: &str) {
    let _ = SIGN_IN_OWNER.set(account.to_string());
}

pub struct LockGate {
    /// Tests: locked from the start (nothing is really locked); the sign-in screen: always.
    simulated: bool,
    /// The sign-in screen (nobody signed in): the account whose password opens it (empty: not known, nothing does).
    owner: Option<String>,
    engaged: bool,
    verified: bool,
    told: bool,
    wrong: u32,
    checked: Option<Instant>,
}

impl LockGate {
    /// The sign-in screen with nobody signed in: closed from the start, opened by the password of the one who set it
    /// up.
    pub fn signed_out() -> LockGate {
        LockGate {
            owner: Some(SIGN_IN_OWNER.get().cloned().unwrap_or_default()),
            ..LockGate::new(true)
        }
    }

    pub fn signed_out_mode(&self) -> bool {
        self.owner.is_some()
    }

    pub fn new(simulated: bool) -> LockGate {
        LockGate {
            owner: None,
            simulated,
            engaged: false,
            verified: false,
            told: false,
            wrong: 0,
            checked: None,
        }
    }

    /// Open for this session whatever the lock: the viewer unlocks this PC at its own lock screen (a device of the
    /// account, Windows and Linux).
    pub fn open_for_account(&mut self) {
        self.verified = true;
    }

    /// Looks whether this PC is locked (twice a second at most). True when the gate has just closed: the viewer is
    /// to be asked for the password now.
    pub fn refresh(&mut self) -> bool {
        if self
            .checked
            .is_some_and(|at| at.elapsed() < Duration::from_millis(500))
        {
            return false;
        }
        self.checked = Some(Instant::now());
        let engaged = self.simulated || session_locked().unwrap_or(false);
        if engaged != self.engaged {
            self.engaged = engaged;
            self.told = false;
        }
        let ask = self.closed() && !self.told;
        if ask {
            self.told = true;
        }
        ask
    }

    /// This PC is locked now (or at its sign-in screen), whether or not the password was given.
    pub fn locked(&self) -> bool {
        self.engaged
    }

    /// The picture and input wait (locked, and no password given in this session yet).
    pub fn closed(&self) -> bool {
        self.engaged && !self.verified
    }

    /// Tries left for this session (fewer when this PC had wrong passwords lately).
    pub fn tries_left(&self) -> u8 {
        // At a sign-in screen set up before owners were noted: no password can be checked.
        if self.owner.as_deref() == Some("") {
            return 0;
        }
        let session = SESSION_TRIES.saturating_sub(self.wrong) as usize;
        let pc = PC_TRIES.saturating_sub(recent_failures());
        session.min(pc) as u8
    }

    /// A password from the viewer: right (the gate opens for this session) or wrong (one try less). `expected` is the
    /// tests' password instead of Windows' check.
    pub fn check(&mut self, password: &str, expected: Option<&str>) -> bool {
        let owner = self.owner.clone();
        self.check_with(
            password,
            |password| match expected {
                Some(test) => password == test,
                None => password_ok(password, owner.as_deref()),
            },
            expected.is_none(),
        )
    }

    /// The same, with the password checked by `verify` (Linux: the Queqiao service's PAM check).
    pub fn check_by(&mut self, password: &str, verify: impl FnOnce(&str) -> bool) -> bool {
        self.check_with(password, verify, true)
    }

    fn check_with(
        &mut self,
        password: &str,
        verify: impl FnOnce(&str) -> bool,
        keep: bool,
    ) -> bool {
        if self.tries_left() == 0 {
            return false;
        }
        let right = verify(password);
        if right {
            self.verified = true;
        } else {
            self.wrong += 1;
            with_failures(|failures| {
                failures.push(unix_now());
                if keep {
                    save_failures(failures);
                }
            });
        }
        right
    }
}

/// Whether this PC is locked now (before a session's gate first looks): its sound waits from the start then.
pub fn locked_now() -> bool {
    session_locked().unwrap_or(false)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The recent failures (older ones dropped), loaded from the file the first time.
fn with_failures<T>(use_them: impl FnOnce(&mut Vec<u64>) -> T) -> Option<T> {
    let mut failures = FAILURES.lock().ok()?;
    let failures = failures.get_or_insert_with(load_failures);
    let now = unix_now();
    failures.retain(|&at| now.saturating_sub(at) < FAILURE_WINDOW.as_secs() && at <= now);
    Some(use_them(failures))
}

fn failures_path() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        return None;
    }
    queqiao_account::data_folder()
        .ok()
        .map(|folder| folder.join(FAILURES_FILE))
}

fn load_failures() -> Vec<u64> {
    failures_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| {
            text.lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn save_failures(failures: &[u64]) {
    if let Some(path) = failures_path() {
        let text: Vec<String> = failures.iter().map(u64::to_string).collect();
        let _ = std::fs::write(path, text.join("\n"));
    }
}

fn recent_failures() -> usize {
    with_failures(|failures| failures.len()).unwrap_or(PC_TRIES)
}

/// Whether this program's Windows session is locked (WTS session flags); None when Windows does not say.
#[cfg(windows)]
fn session_locked() -> Option<bool> {
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSFreeMemory, WTSINFOEXW,
        WTSQuerySessionInformationW, WTSSessionInfoEx,
    };
    use windows::core::PWSTR;
    // WTS_SESSIONSTATE_LOCK and WTS_SESSIONSTATE_UNLOCK (wtsapi32.h).
    const LOCK: i32 = 0;
    const UNLOCK: i32 = 1;
    let mut buffer = PWSTR::null();
    let mut bytes = 0u32;
    unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
    }
    .ok()?;
    let flags = (bytes as usize >= size_of::<WTSINFOEXW>() && !buffer.is_null()).then(|| {
        let info = unsafe { &*(buffer.0 as *const WTSINFOEXW) };
        unsafe { info.Data.WTSInfoExLevel1.SessionFlags }
    });
    unsafe { WTSFreeMemory(buffer.0.cast()) };
    match flags? {
        LOCK => Some(true),
        UNLOCK => Some(false),
        _ => None,
    }
}

/// Whether `password` is the Windows password of `account` ("DOMAIN\user"), or of the account signed in here
/// (Windows checks it).
#[cfg(windows)]
fn password_ok(password: &str, account: Option<&str>) -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
    use windows::Win32::Security::{
        LOGON32_LOGON_INTERACTIVE, LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT, LogonUserW,
    };
    use windows::core::{PCWSTR, PWSTR};
    let account = match account {
        Some(account) => account.to_string(),
        None => {
            let mut buffer = vec![0u16; 512];
            let mut size = buffer.len() as u32;
            if !unsafe {
                GetUserNameExW(
                    NameSamCompatible,
                    Some(PWSTR(buffer.as_mut_ptr())),
                    &mut size,
                )
            } {
                return false;
            }
            String::from_utf16_lossy(&buffer[..size as usize])
        }
    };
    let (domain, user) = account.split_once('\\').unwrap_or((".", account.as_str()));
    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (user, domain, password) = (wide(user), wide(domain), wide(password));
    // A network logon first (no profile loaded); an interactive one for accounts that only allow that.
    [LOGON32_LOGON_NETWORK, LOGON32_LOGON_INTERACTIVE]
        .into_iter()
        .any(|kind| {
            let mut token = HANDLE::default();
            let ok = unsafe {
                LogonUserW(
                    PCWSTR(user.as_ptr()),
                    PCWSTR(domain.as_ptr()),
                    PCWSTR(password.as_ptr()),
                    kind,
                    LOGON32_PROVIDER_DEFAULT,
                    &mut token,
                )
            }
            .is_ok();
            if ok {
                let _ = unsafe { CloseHandle(token) };
            }
            ok
        })
}

/// Whether this login session is locked, as logind says (LockedHint, which the desktop's screen locker sets); None
/// without logind (containers) or a session of its own.
#[cfg(target_os = "linux")]
fn session_locked() -> Option<bool> {
    let session = std::env::var("XDG_SESSION_ID").ok()?;
    let output = std::process::Command::new("loginctl")
        .args(["show-session", &session, "--property=LockedHint", "--value"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    match String::from_utf8_lossy(&output.stdout).trim() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// This agent's own account's password, as PAM checks it (pam_unix checks a person's own password for them). The
/// sign-in screen's owner's password is the service's to check: without it, nothing opens that gate.
#[cfg(target_os = "linux")]
fn password_ok(password: &str, account: Option<&str>) -> bool {
    if account.is_some() {
        return false;
    }
    crate::linux::own_account()
        .is_some_and(|user| queqiao_core::pam::password_ok(&user, password).unwrap_or(false))
}

/// Whether this Mac's screen is locked (the window server's session; docs/MACOS.md); None at the login window, where
/// the agent for it is closed from the start anyway (`LockGate::signed_out`).
#[cfg(target_os = "macos")]
fn session_locked() -> Option<bool> {
    crate::mac::session_state::screen_locked()
}

/// The password of the login window's owner (the one who set it up) or of this agent's own account, as Open Directory
/// checks it. The agents ask the Queqiao service first where it runs (it counts wrong ones for all of them).
#[cfg(target_os = "macos")]
fn password_ok(password: &str, account: Option<&str>) -> bool {
    let Some(user) = account.map(str::to_string).or_else(crate::mac::own_account) else {
        return false;
    };
    queqiao_core::directory::password_ok(&user, password).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_opens_with_the_right_password_and_counts_wrong_ones() {
        let mut gate = LockGate::new(true);
        assert!(
            gate.refresh(),
            "a simulated lock closes the gate and asks at once"
        );
        assert!(gate.closed());
        assert!(!gate.refresh(), "asked once, not again");
        assert_eq!(gate.tries_left(), 5);
        assert!(!gate.check("wrong", Some("right")));
        assert_eq!(gate.tries_left(), 4);
        assert!(gate.check("right", Some("right")));
        assert!(!gate.closed(), "open for the rest of the session");
        // Wrong ones count for this PC too: a new session has fewer tries.
        let mut other = LockGate::new(true);
        for _ in 0..3 {
            assert!(!other.check("wrong", Some("right")));
        }
        let fresh = LockGate::new(true);
        assert_eq!(
            fresh.tries_left(),
            1,
            "4 wrong in all: one left for this PC"
        );
        assert!(other.check("right", Some("right")));
    }

    #[test]
    fn the_sign_in_screen_needs_a_known_owner() {
        // Set up before owners were noted: nothing opens it.
        let gate = LockGate {
            owner: Some(String::new()),
            ..LockGate::new(true)
        };
        assert!(gate.signed_out_mode());
        assert_eq!(gate.tries_left(), 0);
    }
}
