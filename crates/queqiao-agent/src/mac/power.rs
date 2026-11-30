//! The viewer's Lock and Restart commands on macOS (docs/MACOS.md), as power.rs does on Windows: locking is the
//! system's own "Lock Screen" (SACLockScreenImmediate in the private login framework, looked up when needed; where it
//! is missing the viewer is told why); restarting and shutting down need root, so the Queqiao service does them after
//! the same delay as Windows' (it checks that this agent serves the person at the Mac's screen).

use std::time::Duration;

use queqiao_local::ToService;

/// Seconds between the command and the restart (the viewer is told; as on Windows).
pub const RESTART_DELAY: u32 = 10;

/// The framework that has the system's lock (the menu's Lock Screen and Ctrl+Cmd+Q use it).
const LOGIN_FRAMEWORK: &str =
    "/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";

pub fn lock() -> Result<(), String> {
    let lock = crate::mac::symbol(LOGIN_FRAMEWORK, "SACLockScreenImmediate")
        .ok_or("this macOS has no lock function Queqiao knows (SACLockScreenImmediate)")?;
    // int SACLockScreenImmediate(void): 0 on success.
    let lock: extern "C" fn() -> i32 = unsafe { std::mem::transmute(lock) };
    match lock() {
        0 => Ok(()),
        code => Err(format!("the system did not lock the screen ({code})")),
    }
}

/// Restarts the Mac after [`RESTART_DELAY`] seconds (the Queqiao service does it; programs are asked to quit as at
/// a restart from the Apple menu).
pub fn restart() -> Result<(), String> {
    power(true)
}

/// Shuts the Mac down after [`RESTART_DELAY`] seconds, as [`restart`].
#[allow(dead_code)]
pub fn shut_down() -> Result<(), String> {
    power(false)
}

fn power(restart: bool) -> Result<(), String> {
    crate::mac::daemon::ask(
        &ToService::Power {
            restart,
            delay: RESTART_DELAY,
        },
        Duration::from_secs(10),
    )
    .map(|_| ())
}
