//! Super Screen on macOS: PLACEHOLDER of the agent area, replaced whole by the displays area's module (a virtual
//! display for the session, CGVirtualDisplay looked up at run time). It has the Linux module's API, which session.rs
//! calls, and refuses with a reason until then.

/// Super Screen on at `mode` (width, height, refresh rate) and `scale` (percent); `before` puts back the session's own
/// resolution change first. The screen index to open.
pub(crate) fn enter(
    mode: (u32, u32, u32),
    scale: u16,
    lines: &mut Vec<String>,
    before: impl FnOnce() -> Option<String>,
) -> Result<usize, String> {
    let _ = (mode, scale, lines, before);
    Err("Super Screen is not built for macOS yet".into())
}

/// Only the scale of the Super Screen that is on changes: a line for the report.
pub(crate) fn rescale(scale: u16) -> Result<String, String> {
    let _ = scale;
    Err("Super Screen is not built for macOS yet".into())
}

/// Super Screen off (or the session's end; nothing if it is not on).
pub(crate) fn leave(lines: &mut Vec<String>) {
    let _ = lines;
}
