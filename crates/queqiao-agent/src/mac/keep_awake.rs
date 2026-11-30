//! Keeping the Mac awake (docs/MACOS.md).
//!
//! - During a session: a power assertion that keeps the Mac from sleeping while idle (IOPMAssertionCreateWithName,
//!   "PreventUserIdleSystemSleep"; the display may still sleep), released when the session ends. When the session
//!   starts, the display is woken as by a person at the Mac (IOPMAssertionDeclareUserActivity): a sleeping display
//!   would give the capture nothing to show.
//! - The person's "keep this Mac awake" setting (never, always, only on the power adapter) is the system's own sleep
//!   setting, which only root may change: the Queqiao service sets it with pmset (and puts back what was there).

use std::time::Duration;

use objc2_core_foundation::CFString;
use objc2_io_kit::{
    IOPMAssertionCreateWithName, IOPMAssertionDeclareUserActivity, IOPMAssertionID,
    IOPMAssertionRelease, IOPMUserActiveType, kIOPMAssertionLevelOn,
};
use queqiao_local::{AwakeMode, ToService};

/// IOReturn's success.
const SUCCESS: i32 = 0;

/// Held for a session: the Mac does not fall asleep meanwhile.
pub struct SessionAwake {
    assertion: IOPMAssertionID,
}

impl SessionAwake {
    /// Wakes the display and keeps the Mac awake until dropped; a line for the report either way.
    pub fn start(lines: &mut Vec<String>) -> Option<SessionAwake> {
        if let Err(error) = wake_display() {
            lines.push(format!("keep awake: the display was not woken: {error}"));
        }
        let kind = CFString::from_str("PreventUserIdleSystemSleep");
        let name = CFString::from_str("Queqiao: this Mac is controlled remotely");
        let mut assertion: IOPMAssertionID = 0;
        let result = unsafe {
            IOPMAssertionCreateWithName(
                Some(&kind),
                kIOPMAssertionLevelOn,
                Some(&name),
                &mut assertion,
            )
        };
        if result != SUCCESS {
            lines.push(format!(
                "keep awake: the system refused the power assertion ({result:#x}); the Mac may sleep during the session"
            ));
            return None;
        }
        lines.push("keep awake: the Mac does not sleep during the session".into());
        Some(SessionAwake { assertion })
    }
}

impl Drop for SessionAwake {
    fn drop(&mut self) {
        IOPMAssertionRelease(self.assertion);
    }
}

/// The display wakes (and the screen saver ends) as if a person at the Mac had touched it.
pub fn wake_display() -> Result<(), String> {
    let name = CFString::from_str("Queqiao: a remote session starts");
    let mut assertion: IOPMAssertionID = 0;
    // kIOPMUserActiveLocal: activity as by a person at the Mac (the display wakes).
    let result = unsafe {
        IOPMAssertionDeclareUserActivity(Some(&name), IOPMUserActiveType(0), &mut assertion)
    };
    if result != SUCCESS {
        return Err(format!("IOPMAssertionDeclareUserActivity: {result:#x}"));
    }
    // The activity counts at once; the assertion it leaves times out by itself, released here all the same.
    IOPMAssertionRelease(assertion);
    Ok(())
}

/// The person's "keep this Mac awake" setting, made the system's by the Queqiao service; its answer for the report.
pub fn set_mode(mode: AwakeMode) -> Result<String, String> {
    crate::mac::daemon::ask(&ToService::KeepAwake(mode), Duration::from_secs(10))
}

/// The setting as the agent's settings file keeps it ("never", "always", "power").
pub fn mode_from_word(word: &str) -> AwakeMode {
    match word {
        "always" => AwakeMode::Always,
        "power" => AwakeMode::OnPower,
        _ => AwakeMode::Never,
    }
}
