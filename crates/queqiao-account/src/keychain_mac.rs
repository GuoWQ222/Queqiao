//! The person's login keychain on macOS (docs/MACOS.md), with the API of Linux' keyring.rs: where this person's key for
//! sealed data (`config::protect`: the saved login's refresh token, the device key, the fixed help code) is kept. As
//! DPAPI and the Secret Service keep theirs, the keychain keeps it encrypted with the person's login password and out
//! of the home folder's plain files: a copy of the home folder (a backup, a stolen disk) holds it only sealed.
//!
//! One generic password item ("Queqiao", account "sealing key"), the key in hex. It is read and written through the
//! system's own `security` tool, which the item trusts: Queqiao's builds are signed ad hoc, so an item trusting
//! Queqiao itself would ask the person again after every update ("wants to use your confidential information"), and an
//! agent started unattended would wait on that question, logged out. The key goes to the tool on its standard input,
//! never on a command line (which other users' `ps` shows). A tool that does not answer in time is ended. Only the
//! account's own login keychain, named outright, and only for a program running as the person in their own home.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SECURITY: &str = "/usr/bin/security";
const SERVICE: &str = "Queqiao";
const ACCOUNT: &str = "sealing key";
/// How long the keychain may take (one that would ask the person fails rather than waits).
const WAIT: Duration = Duration::from_secs(10);
/// `security`'s exit code when the item is not there (errSecItemNotFound's low byte).
const NOT_FOUND: i32 = 44;

fn error(context: &str, error: impl std::fmt::Display) -> String {
    format!("the keychain ({context}): {error}")
}

/// The person's login keychain, named outright (so `security` never looks for a default one, which with a home that
/// has none asks the person to make one and waits). None, and the key stays in its file, for a program with a folder
/// of its own (XDG_CONFIG_HOME: the phones' core, the tests), one whose HOME is not its account's (sudo, tests), and
/// an account without a login keychain (root at the login window).
fn login_keychain() -> Option<std::path::PathBuf> {
    if std::env::var_os("XDG_CONFIG_HOME").is_some() {
        return None;
    }
    let home = queqiao_core::platform::account_home()?;
    if queqiao_core::platform::home_folder()? != home {
        return None;
    }
    let keychain = home.join("Library/Keychains/login.keychain-db");
    keychain.is_file().then_some(keychain)
}

/// Runs `security` with `args` and `input` on its standard input: its exit code and output, within WAIT.
fn security(args: &[&str], input: &str) -> Result<(i32, String), String> {
    let mut child = Command::new(SECURITY)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| error("security", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input.as_bytes())
            .map_err(|e| error("security", e))?;
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut output = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    use std::io::Read;
                    let _ = stdout.read_to_string(&mut output);
                }
                return Ok((status.code().unwrap_or(-1), output));
            }
            Ok(None) if started.elapsed() < WAIT => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error("security", "no answer in time"));
            }
            Err(e) => return Err(error("security", e)),
        }
    }
}

/// This person's key from the keychain: Ok(None) when the keychain is there but holds none, Err when it cannot be used
/// (no keychain for this account, as root at the login window; locked).
pub(crate) fn load() -> Result<Option<Vec<u8>>, String> {
    let keychain = login_keychain().ok_or("no login keychain for this program")?;
    let keychain = keychain.to_string_lossy();
    let (code, output) = security(
        &[
            "find-generic-password",
            "-s",
            SERVICE,
            "-a",
            ACCOUNT,
            "-w",
            &keychain,
        ],
        "",
    )?;
    match code {
        0 => crate::config::unhex(output.trim())
            .map(Some)
            .ok_or_else(|| "the keychain holds something else than a key for Queqiao".into()),
        NOT_FOUND => Ok(None),
        code => Err(error("find-generic-password", format!("exit code {code}"))),
    }
}

/// Keeps `key` in the login keychain (replacing an earlier one).
pub(crate) fn store(key: &[u8]) -> Result<(), String> {
    // -U: update an item that is there. The command and the key on standard input (`security -i` reads commands).
    let keychain = login_keychain().ok_or("no login keychain for this program")?;
    // `security -i` splits its commands at spaces unless quoted: the keychain's path in quotes (it holds no quote).
    let keychain = keychain.to_string_lossy();
    if keychain.contains('"') {
        return Err(error("add-generic-password", "an unusual keychain path"));
    }
    let command = format!(
        "add-generic-password -U -s \"{SERVICE}\" -a \"{ACCOUNT}\" -l \"Queqiao (the key of its saved login)\" -w {} \"{keychain}\"\n",
        crate::config::hex(key)
    );
    // Whether it was kept is read back (config.rs), whatever the tool says.
    match security(&["-i"], &command)? {
        (0, _) => Ok(()),
        (code, _) => Err(error("add-generic-password", format!("exit code {code}"))),
    }
}
