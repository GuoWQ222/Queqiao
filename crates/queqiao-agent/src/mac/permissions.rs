//! What macOS must allow before a viewer sees and controls this Mac (docs/MACOS.md), and the precise reason each viewer
//! is given when it does not:
//!
//! - Screen Recording ("Screen & System Audio Recording"): checked with CGPreflightScreenCaptureAccess, asked for once
//!   with CGRequestScreenCaptureAccess (the system's own prompt). A grant takes effect only for a process started after
//!   it, so a fresh copy of this program is asked as well (`--permission-probe`): granted there but not here means
//!   "granted, not yet in effect", and Queqiao restarts itself (launchd starts it again) between sessions.
//! - Accessibility: the viewer's mouse and keyboard (AXIsProcessTrustedWithOptions, which also opens the system's
//!   prompt); it takes effect at once. Without it the session still shows the screen, and the viewer is told why its
//!   input does nothing.
//! - A display: a Mac with none connected (a Mac mini without a monitor) has no screen to capture.
//!
//! Builds are signed ad hoc (no Developer ID yet), so macOS takes each update for a new program: both permissions
//! must be given again after an update (the person is told so).

use std::ffi::c_void;
use std::process::{Command, Stdio};
use std::time::Duration;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFString};

/// The option of a process started only to report the permissions (and end).
pub const PROBE_OPTION: &str = "--permission-probe";

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
}

/// Screen Recording for this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenAccess {
    Granted,
    /// Granted in System Settings since this process started: in effect once Queqiao starts again.
    NotYetEffective,
    Missing,
}

/// Screen Recording as this process has it, and (when not) as a process started now would.
pub fn screen_recording() -> ScreenAccess {
    if objc2_core_graphics::CGPreflightScreenCaptureAccess() {
        return ScreenAccess::Granted;
    }
    match probe() {
        Some((true, _)) => ScreenAccess::NotYetEffective,
        _ => ScreenAccess::Missing,
    }
}

/// Asks for Screen Recording the system's way (its prompt, once per program; later System Settings only).
pub fn ask_screen_recording() -> bool {
    objc2_core_graphics::CGRequestScreenCaptureAccess()
}

/// Whether the viewer's input reaches this Mac (Accessibility).
pub fn accessibility() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Asks for Accessibility the system's way (its prompt pointing at System Settings); whether it is granted already.
pub fn ask_accessibility() -> bool {
    let key = CFString::from_str("AXTrustedCheckOptionPrompt");
    let options =
        CFDictionary::<CFString, CFBoolean>::from_slices(&[&key], &[CFBoolean::new(true)]);
    let options: *const CFDictionary<CFString, CFBoolean> = &*options;
    unsafe { AXIsProcessTrustedWithOptions(options.cast()) }
}

/// How many displays are connected (online: also those asleep or mirrored).
pub fn displays() -> u32 {
    let mut count = 0u32;
    let result =
        unsafe { objc2_core_graphics::CGGetOnlineDisplayList(0, std::ptr::null_mut(), &mut count) };
    if result == objc2_core_graphics::CGError::Success {
        count
    } else {
        0
    }
}

/// A fresh copy of this program, asked for (Screen Recording, Accessibility) as a process started now has them.
fn probe() -> Option<(bool, bool)> {
    let program = std::env::current_exe().ok()?;
    let mut child = Command::new(program)
        .arg(PROBE_OPTION)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // It answers at once; one that hangs is not waited for.
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    use std::io::Read;
    child.stdout.take()?.read_to_string(&mut text).ok()?;
    parse_probe(&text)
}

/// The probe's answer: "screen=1 accessibility=0".
fn parse_probe(text: &str) -> Option<(bool, bool)> {
    let value = |name: &str| {
        text.split_whitespace()
            .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
            .and_then(|value| match value {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            })
    };
    Some((value("screen")?, value("accessibility")?))
}

/// The probe's side: what this process has, printed for the process that started it.
pub fn answer_probe() -> String {
    format!(
        "screen={} accessibility={}",
        u8::from(objc2_core_graphics::CGPreflightScreenCaptureAccess()),
        u8::from(accessibility())
    )
}

/// Why a viewer cannot see this Mac now (the session is refused with it), or None. `restarts`: Queqiao starts again by
/// itself to put a fresh grant in effect.
pub fn capture_refusal(restarts: bool) -> Option<String> {
    refusal(displays(), screen_recording(), restarts)
}

/// The reason for `displays` connected and `screen` access (`restarts`: Queqiao restarts itself to put a grant in
/// effect), or None.
pub fn refusal(displays: u32, screen: ScreenAccess, restarts: bool) -> Option<String> {
    if displays == 0 {
        return Some("no display is connected to that Mac, so there is no screen to show (connect a display, or a display emulator plug)".into());
    }
    match screen {
        ScreenAccess::Granted => None,
        ScreenAccess::NotYetEffective if restarts => Some("Screen Recording was allowed for Queqiao on that Mac but is not in effect yet: Queqiao restarts there now, connect again in a few seconds".into()),
        ScreenAccess::NotYetEffective => Some("Screen Recording was allowed for Queqiao on that Mac but is not in effect yet: quit Queqiao there and open it again".into()),
        ScreenAccess::Missing => Some("Queqiao may not record that Mac's screen: allow it there in System Settings > Privacy & Security > Screen & System Audio Recording (after each update of Queqiao again)".into()),
    }
}

/// Why the viewer's mouse and keyboard do nothing on this Mac (told when the session starts), or None.
pub fn input_refusal() -> Option<String> {
    (!accessibility()).then(|| "Queqiao may not control that Mac's mouse and keyboard: allow it there in System Settings > Privacy & Security > Accessibility (after each update of Queqiao again); the screen is shown meanwhile".into())
}

/// The state of both, for the report.
pub fn report() -> String {
    format!(
        "permissions: Screen Recording {}, Accessibility {}, displays {}",
        match screen_recording() {
            ScreenAccess::Granted => "granted",
            ScreenAccess::NotYetEffective => "granted, in effect after a restart",
            ScreenAccess::Missing => "missing",
        },
        if accessibility() {
            "granted"
        } else {
            "missing"
        },
        displays()
    )
}

/// System Settings' pages for each permission (the main window's permission rows open them).
#[allow(dead_code)]
pub const SETTINGS_SCREEN_RECORDING: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
#[allow(dead_code)]
pub const SETTINGS_ACCESSIBILITY: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_answer_is_read_strictly() {
        assert_eq!(
            parse_probe("screen=1 accessibility=0\n"),
            Some((true, false))
        );
        assert_eq!(parse_probe("accessibility=1 screen=0"), Some((false, true)));
        assert_eq!(parse_probe("screen=yes accessibility=0"), None);
        assert_eq!(parse_probe(""), None);
    }

    #[test]
    fn each_reason_is_its_own() {
        let reasons = [
            refusal(0, ScreenAccess::Granted, true),
            refusal(1, ScreenAccess::Missing, true),
            refusal(1, ScreenAccess::NotYetEffective, true),
            refusal(1, ScreenAccess::NotYetEffective, false),
        ];
        assert!(reasons.iter().all(Option::is_some));
        for (index, reason) in reasons.iter().enumerate() {
            assert!(!reasons[..index].contains(reason));
        }
        assert_eq!(refusal(2, ScreenAccess::Granted, false), None);
        assert!(
            reasons[0]
                .as_deref()
                .is_some_and(|text| text.contains("no display"))
        );
    }
}
