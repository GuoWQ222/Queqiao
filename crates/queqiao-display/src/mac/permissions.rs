//! The system permissions Queqiao needs on macOS (settings::PERMISSIONS: Screen & System Audio Recording,
//! Accessibility, Input Monitoring, Microphone, Full Disk Access): whether each is allowed, for the Settings page's
//! "System permissions" tab, and the way to each list in System Settings. macOS keeps them per program and asks the
//! person; Queqiao cannot change them, only ask (the system's own question, once) and open the list. Builds that are
//! signed ad hoc lose them with each update (signed with one certificate each time, they are kept): the page shows
//! that at once.
//!
//! "Allow all" (`allow_all`) opens the lists one after the other instead of one prompt after another (the user,
//! 2026-12-06: "dealing with them one by one is exhausting"): the first one still missing, and once Queqiao is on in it
//! (`walk_on`, every 2 s while the page shows) the next. Screen Recording is last: it takes effect in a new process,
//! so the agent restarts by itself once it is allowed (PresenceEvent::CheckScreenRecording).

use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_foundation::{NSBundle, NSString, NSURL};

use std::sync::Mutex;

use crate::settings::{ALLOW_ALL_ORDER, PERMISSIONS, PermissionKind};

/// "Allow all": the permissions still to allow, the first one's list open in System Settings (empty: none under way).
static WALK: Mutex<Vec<PermissionKind>> = Mutex::new(Vec::new());

/// Each permission of settings::PERMISSIONS allowed or not, in its order (None: macOS does not say).
pub(crate) fn states() -> Vec<Option<bool>> {
    PERMISSIONS
        .iter()
        .map(|permission| state(permission.kind))
        .collect()
}

/// Whether `kind` is allowed now (None: not known, as Full Disk Access where the test file is missing).
pub(crate) fn state(kind: PermissionKind) -> Option<bool> {
    match kind {
        PermissionKind::ScreenRecording => {
            Some(objc2_core_graphics::CGPreflightScreenCaptureAccess())
        }
        // SAFETY: a plain query of this process's state.
        PermissionKind::Accessibility => {
            Some(unsafe { objc2_application_services::AXIsProcessTrusted() })
        }
        PermissionKind::InputMonitoring => {
            use objc2_io_kit::{IOHIDAccessType, IOHIDCheckAccess, IOHIDRequestType};
            match IOHIDCheckAccess(IOHIDRequestType::ListenEvent) {
                IOHIDAccessType::Granted => Some(true),
                IOHIDAccessType::Denied => Some(false),
                _ => None,
            }
        }
        PermissionKind::Microphone => {
            // SAFETY: AVMediaTypeAudio is AVFoundation's constant.
            let status = unsafe {
                AVCaptureDevice::authorizationStatusForMediaType(
                    AVMediaTypeAudio.expect("AVFoundation's audio media type"),
                )
            };
            match status {
                AVAuthorizationStatus::Authorized => Some(true),
                AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted => Some(false),
                _ => None,
            }
        }
        // No call says it: the person's TCC database is readable only with it.
        PermissionKind::FullDiskAccess => {
            let home = std::env::var_os("HOME")?;
            let database = std::path::Path::new(&home)
                .join("Library/Application Support/com.apple.TCC/TCC.db");
            if !database.exists() {
                return None;
            }
            Some(std::fs::File::open(database).is_ok())
        }
    }
}

/// The permission's list in System Settings (Privacy & Security).
fn settings_url(pane: &str) -> String {
    format!("x-apple.systempreferences:com.apple.preference.security?{pane}")
}

/// "Open" on the page: macOS's own question first where there is one and it was not answered (it also puts Queqiao in
/// the list), then System Settings at the permission's list.
pub(crate) fn open(kind: PermissionKind) {
    if state(kind) != Some(true) {
        ask(kind);
    }
    if let Some(permission) = PERMISSIONS.iter().find(|p| p.kind == kind) {
        open_url(&settings_url(permission.pane));
    }
}

/// "Allow all...": the lists of those of ALLOW_ALL_ORDER not allowed yet, one after the other, from the first.
pub(crate) fn allow_all() {
    let missing: Vec<PermissionKind> = ALLOW_ALL_ORDER
        .iter()
        .copied()
        .filter(|kind| state(*kind) != Some(true))
        .collect();
    let first = missing.first().copied();
    if let Ok(mut walk) = WALK.lock() {
        *walk = missing;
    }
    if let Some(kind) = first {
        open(kind);
    }
}

/// "Allow all" going on (called every 2 s while the page shows): the list open now done with, the next one opens.
/// Screen Recording, last, stays: this process never sees it allowed (the agent restarts for it).
pub(crate) fn walk_on() {
    let next = {
        let Ok(mut walk) = WALK.lock() else {
            return;
        };
        match walk.first().copied() {
            Some(current) if state(current) == Some(true) => {
                walk.remove(0);
                walk.first().copied()
            }
            _ => None,
        }
    };
    if let Some(kind) = next {
        open(kind);
    }
}

/// Asks macOS for `kind` (its dialog shows once; later it only answers).
fn ask(kind: PermissionKind) {
    match kind {
        PermissionKind::ScreenRecording => {
            objc2_core_graphics::CGRequestScreenCaptureAccess();
        }
        PermissionKind::Accessibility => ask_accessibility(),
        PermissionKind::InputMonitoring => {
            objc2_io_kit::IOHIDRequestAccess(objc2_io_kit::IOHIDRequestType::ListenEvent);
        }
        PermissionKind::Microphone => {
            // Without its reason in Info.plist macOS ends the program that asks: only an app bundle that has one.
            let reason = NSBundle::mainBundle()
                .objectForInfoDictionaryKey(&NSString::from_str("NSMicrophoneUsageDescription"));
            if reason.is_some() {
                let done = block2::RcBlock::new(|_granted: objc2::runtime::Bool| {});
                // SAFETY: AVMediaTypeAudio is AVFoundation's constant; the block outlives the call (AVFoundation
                // copies it).
                unsafe {
                    AVCaptureDevice::requestAccessForMediaType_completionHandler(
                        AVMediaTypeAudio.expect("AVFoundation's audio media type"),
                        &done,
                    );
                }
            }
        }
        PermissionKind::FullDiskAccess => {}
    }
}

/// Accessibility asked for with the system's prompt (which opens its list).
fn ask_accessibility() {
    use objc2_application_services::{AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt};
    use objc2_core_foundation::{CFBoolean, CFDictionary};
    // SAFETY: the option's key is HIServices' constant and its value a CFBoolean, as the call expects.
    unsafe {
        let options =
            CFDictionary::from_slices(&[kAXTrustedCheckOptionPrompt], &[CFBoolean::new(true)]);
        AXIsProcessTrustedWithOptions(Some(options.as_opaque()));
    }
}

/// Sending the system's shortcuts was turned on (Settings > Keyboard): Accessibility and Input Monitoring asked for
/// where they are not allowed yet.
pub(crate) fn ask_for_shortcuts() {
    if state(PermissionKind::Accessibility) != Some(true) {
        ask_accessibility();
    }
    if state(PermissionKind::InputMonitoring) != Some(true) {
        ask(PermissionKind::InputMonitoring);
    }
}

/// Opens `url` with its program (System Settings for x-apple.systempreferences:).
pub(super) fn open_url(url: &str) {
    let url = url.to_string();
    let _ = super::main_loop::on_main(move |_mtm| {
        if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
            objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&url);
        }
    });
}
