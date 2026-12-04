//! Queqiao's virtual screens ("Super Screen"), one API shape on each system:
//! - Windows (`win.rs`): Queqiao's indirect display driver (drivers/queqiao-idd), its monitors added through IOCTLs
//!   and arranged with the display-configuration (CCD) API.
//! - macOS (`mac.rs`): the system's own virtual displays (CoreGraphics' CGVirtualDisplay, looked up at run time),
//!   arranged with CoreGraphics' display configuration (mirroring, origins); no driver to install.
//!
//! Linux has no crate part: GNOME's virtual monitor comes through queqiao-portal.
//!
//! Copyright (c) 2026 GuoWQ222. Part of Queqiao; see the LICENSE file of the Queqiao repository.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;

/// The arrangement a virtual screen replaces, kept in a file so that a crash cannot leave it (macOS; plain data, so
/// tested on every system).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod layout;
/// The virtual screen kept the only one while the system settles (macOS' Super Screen; plain code).
pub mod settle;
/// A virtual screen's description and its helper's answers, as they go between processes (macOS; plain code).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod spec;

#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(windows)]
pub use win::*;

#[cfg(test)]
mod inf_tests {
    /// The Windows driver's INF (drivers/queqiao-idd), as the installer carries it.
    const INF: &str = include_str!("../../../drivers/queqiao-idd/driver/QueqiaoIdd.inf");

    /// Windows 10 (1803 and later, as the INF says) has no WUDFRD.inf: an Include of it found nothing there, the device
    /// got no function driver and every install on Windows 10 failed (0xE0000219, a user's PC, 2026-12-04). The INF
    /// names its function driver itself.
    #[test]
    fn inf_needs_nothing_only_newer_windows_has() {
        let lines: Vec<String> = INF
            .lines()
            .map(|line| {
                line.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
            })
            .collect();
        assert!(
            !lines.iter().any(|line| line.starts_with("include")),
            "the INF includes another INF"
        );
        let service = lines
            .iter()
            .find(|line| line.starts_with("addservice") && line.contains("wudfrd"))
            .expect("the INF names WUDFRd as a service");
        let flags = service
            .split(',')
            .nth(1)
            .map(|flags| flags.trim().trim_start_matches("0x"))
            .and_then(|flags| u32::from_str_radix(flags, 16).ok())
            .expect("the service's flags");
        assert_ne!(
            flags & 0x2,
            0,
            "WUDFRd is not the device's function driver (SPSVCINST_ASSOCSERVICE)"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("servicebinary") && line.contains("wudfrd.sys"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("%provider% = queqiaoidd, ntamd64.10.0...17134"))
        );
    }
}
