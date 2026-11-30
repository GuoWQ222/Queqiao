//! The macOS program: unix.rs, shared with Linux, on a worker thread while the main thread runs AppKit's event loop
//! (queqiao_display::run_main_loop: the session windows, the login form and the device list are made there). What the
//! session needs from this system: the error text, the device (the window's presenter finds Metal itself).
//!
//! The rest of the viewer's macOS parts are the display crate's (crate queqiao_display, mac/): the file chooser
//! (NSOpenPanel), Finder at a received file (NSWorkspace), the keys a session sends (the Mac shortcuts, Command, the
//! system's shortcuts through an event tap) and the boss key (system_keys.rs: Carbon's hot keys).

use queqiao_capture::{Context, Device};

pub(crate) fn describe(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The device a session draws with, and its name (Windows: a D3D11 device on the best GPU). The presenter draws with
/// Metal on the system's GPU, the CPU where it cannot (its description says which, in the report).
pub(crate) fn create_device() -> Result<(Device, Context, String), String> {
    Ok((Device, Context, "Metal or the CPU (macOS)".into()))
}

pub(crate) fn main() {
    queqiao_display::run_main_loop(|| crate::unix::program())
}
