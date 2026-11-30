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
