//! What macOS must allow before a viewer sees and controls this Mac (docs/MACOS.md), and the precise reason each viewer
//! is given when it does not:
//!
//! - Screen Recording ("Screen & System Audio Recording"): checked with CGPreflightScreenCaptureAccess. A grant takes
//!   effect only for a process started after it, so a fresh copy of this program is asked as well
//!   (`--permission-probe`): granted there but not here means "granted, not yet in effect", and Queqiao restarts
//!   itself (launchd starts it again) between sessions.
//! - Accessibility: the viewer's mouse and keyboard (AXIsProcessTrusted); it takes effect at once. Without it the
//!   session still shows the screen, and the viewer is told why its input does nothing.
//!
//! Asking is the main window's: while either is missing it opens at its checklist of permissions (queqiao-display's
//! mac/permissions.rs), which asks the system and opens each list in System Settings.
//! - A display: a Mac with none connected (a Mac mini without a monitor) has no screen to capture.
//!
//! Signed ad hoc, each build is a new program to macOS and both permissions must be given again after an update;
//! signed with one certificate each time (package_macos.sh --sign), they are kept. After a change of signature the old
//! entries stay switched on in System Settings without counting (`forget_stale_grants` clears them).

use std::process::{Command, Stdio};
use std::time::Duration;

/// The option of a process started only to report the permissions (and end).
pub const PROBE_OPTION: &str = "--permission-probe";

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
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
        Some(answer) if answer.screen => ScreenAccess::NotYetEffective,
        _ => ScreenAccess::Missing,
    }
}

/// Whether the viewer's input reaches this Mac (Accessibility).
pub fn accessibility() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Input Monitoring in a new process, after the person allowed it in System Settings.
pub fn input_monitoring_after_restart() -> bool {
    probe().is_some_and(|answer| answer.input_monitoring)
}

/// macOS keeps each permission for the designated requirement of the program it was given to. After an update signed
/// differently (from an ad hoc build to one signed with the certificate, or ad hoc to ad hoc) the old entries stay,
/// switched on in System Settings, but no longer match: macOS answers "not allowed", and turning them on again does
/// nothing (2026-12-06, the first build signed with the certificate: "Failed to match existing code requirement").
/// So the requirement is noted at each start, and when it changed (or none was noted and Screen Recording or
/// Accessibility is missing) Queqiao's own entries are reset once, before the checklist asks: it puts fresh ones in
/// the lists. Only for the installed app (a build run from its folder has another identity). Whether they were reset.
pub fn forget_stale_grants(lines: &mut Vec<String>) -> bool {
    let Ok(program) = std::env::current_exe() else {
        return false;
    };
    if !program.to_string_lossy().contains(".app/Contents/MacOS/") {
        return false;
    }
    let Some((identifier, requirement)) = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=1", "--requirements", "-"])
        .arg(&program)
        .stdin(Stdio::null())
        .output()
        .ok()
        .and_then(|output| {
            parse_signature(&format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stderr),
                String::from_utf8_lossy(&output.stdout)
            ))
        })
    else {
        return false;
    };
    if !identifier.starts_with("com.queqiao.") {
        return false;
    }
    let Ok(folder) = queqiao_core::config_folder() else {
        return false;
    };
    let note = folder.join("signature.txt");
    let noted = std::fs::read_to_string(&note).ok();
    let reset = match noted.as_deref().map(str::trim) {
        Some(noted) => noted != requirement,
        None => screen_recording() != ScreenAccess::Granted || !accessibility(),
    };
    if reset {
        let done = Command::new("/usr/bin/tccutil")
            .args(["reset", "All", &identifier])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        lines.push(format!(
            "permissions: {} since the last start: {identifier}'s entries {}",
            if noted.is_some() {
                "signed differently"
            } else {
                "not noted, some missing"
            },
            if done {
                "reset (the checklist asks again)"
            } else {
                "could not be reset (tccutil failed)"
            }
        ));
    }
    let _ = std::fs::write(&note, &requirement);
    reset
}

/// codesign's identifier and designated requirement ("Identifier=..." and "designated => ...", commented out with "#"
/// where it is implicit, as for code signed ad hoc).
fn parse_signature(text: &str) -> Option<(String, String)> {
    let identifier = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("Identifier="))?;
    let requirement = text.lines().find_map(|line| {
        let line = line.trim();
        line.strip_prefix("designated => ")
            .or_else(|| line.strip_prefix("# designated => "))
    })?;
    (!identifier.is_empty() && !requirement.is_empty()).then(|| {
        (
            identifier.trim().to_string(),
            requirement.trim().to_string(),
        )
    })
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

/// The permission states a fresh copy of this program can see.
struct ProbeAnswer {
    screen: bool,
    input_monitoring: bool,
}

/// A fresh copy of this program, asked for the permissions a new process can use.
fn probe() -> Option<ProbeAnswer> {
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

/// The probe's answer: "screen=1 accessibility=0 input=1".
fn parse_probe(text: &str) -> Option<ProbeAnswer> {
    let value = |name: &str| {
        text.split_whitespace()
            .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
            .and_then(|value| match value {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            })
    };
    let _accessibility = value("accessibility")?;
    Some(ProbeAnswer {
        screen: value("screen")?,
        input_monitoring: value("input")?,
    })
}

/// The probe's side: what this process has, printed for the process that started it.
pub fn answer_probe() -> String {
    use objc2_io_kit::{IOHIDAccessType, IOHIDCheckAccess, IOHIDRequestType};
    format!(
        "screen={} accessibility={} input={}",
        u8::from(objc2_core_graphics::CGPreflightScreenCaptureAccess()),
        u8::from(accessibility()),
        u8::from(matches!(
            IOHIDCheckAccess(IOHIDRequestType::ListenEvent),
            IOHIDAccessType::Granted
        ))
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
    fn the_signature_is_read_from_codesign() {
        let signed = "Executable=/Applications/Queqiao.app/Contents/MacOS/queqiao-agent\n\
                      Identifier=com.queqiao.mac\nFormat=app bundle with Mach-O thin (arm64)\n\
                      designated => identifier \"com.queqiao.mac\" and certificate leaf = H\"6b70\"\n";
        assert_eq!(
            parse_signature(signed),
            Some((
                "com.queqiao.mac".into(),
                "identifier \"com.queqiao.mac\" and certificate leaf = H\"6b70\"".into()
            ))
        );
        let ad_hoc = "Identifier=com.queqiao.mac\n# designated => cdhash H\"ab12\"\n";
        assert_eq!(
            parse_signature(ad_hoc).map(|(_, requirement)| requirement),
            Some("cdhash H\"ab12\"".into())
        );
        assert_eq!(parse_signature("code object is not signed at all"), None);
    }

    #[test]
    fn the_probe_answer_is_read_strictly() {
        let answer = parse_probe("screen=1 accessibility=0 input=1\n").unwrap();
        assert!(answer.screen && answer.input_monitoring);
        let answer = parse_probe("accessibility=1 screen=0 input=0").unwrap();
        assert!(!answer.screen && !answer.input_monitoring);
        assert!(parse_probe("screen=yes accessibility=0 input=1").is_none());
        assert!(parse_probe("screen=1 accessibility=0").is_none());
        assert!(parse_probe("").is_none());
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
