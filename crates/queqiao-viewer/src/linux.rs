//! The Linux program (docs/LINUX.md steps 3 and 5): unix.rs, shared with macOS. Also what the session needs from this
//! system: the error text, the device (nothing to open: pictures are drawn on the CPU).

use queqiao_capture::{Context, Device};

pub(crate) fn describe(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The device a session draws with, and its name (Windows: a D3D11 device on the best GPU).
pub(crate) fn create_device() -> Result<(Device, Context, String), String> {
    Ok((Device::default(), Context, "the CPU (X11)".into()))
}

pub(crate) fn main() {
    crate::unix::program()
}
