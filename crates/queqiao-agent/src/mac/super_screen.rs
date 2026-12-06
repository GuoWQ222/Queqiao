//! Super Screen on macOS (the session's Command::SuperScreen; Windows' is in session.rs, Linux's in
//! linux/super_screen.rs, with the same calls): a virtual screen of macOS' own (queqiao_vdisplay's CGVirtualDisplay
//! part) at the viewer's size and refresh rate, made the main screen; this Mac's own screens mirror it, so every
//! window and the menu bar are on it, and they go dark meanwhile (as Windows' and GNOME's turn off), which the viewer
//! does not see. The layout before is kept in a file: off, at the session's end, or at the next start after a crash
//! ([`pending_restore`]), the screens go back to their places.
//!
//! Its scale: 100 % and 200 % (HiDPI) at the viewer's size; a scale between (or above) as macOS makes its scaled
//! resolutions on a 4K monitor: the screen also gets a HiDPI mode of the points that scale gives (150 % of 3840 x
//! 2034: 2560 x 1356 points, drawn at 5120 x 2712), and the capture takes it at the viewer's size ([`drawn_at`]).
//! Before, 150 % was taken as 200 %, which left the desktop as small as this Mac's own 1080p screen (found with a 4K
//! viewer, 2026-12-06).
//!
//! The virtual screen lives as long as this process holds it: should the agent end however it ends, macOS removes it
//! and the screens' colours come back by themselves; their places come back at the next start.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use queqiao_core::text::trf;
use queqiao_vdisplay::settle::{Settle, keep_only};
use queqiao_vdisplay::{Mode, MonitorConfig, MonitorInfo, VirtualDisplay, topology};

/// The largest side of a Super Screen (macOS' virtual screens go to 8192 pixels; the viewer asks for up to 3840 x 2160
/// or its own window).
pub(crate) const MAX_SIDE: u32 = 8192;
/// The smallest (as Windows' driver).
const MIN_SIDE: u32 = 360;
/// Super Screen's monitor id: the virtual screen's serial number, the same each time, so macOS treats it as the same
/// screen.
const MONITOR_ID: u32 = 1;

/// The Super Screen that is on: the screens' owner, and the screen.
struct On {
    driver: VirtualDisplay,
    info: MonitorInfo,
}

static SUPER: Mutex<Option<On>> = Mutex::new(None);

/// Why a Super Screen of `mode` cannot be made (the note for the viewer), or None.
fn refusal(mode: (u32, u32, u32)) -> Option<String> {
    let (width, height, refresh) = mode;
    if width > MAX_SIDE || height > MAX_SIDE {
        return Some(trf(
            "Super Screen goes up to {max} x {max}.",
            &[("max", &MAX_SIDE.to_string())],
        ));
    }
    if width < MIN_SIDE || height < MIN_SIDE || !(24..=240).contains(&refresh) {
        return Some(format!(
            "a Super Screen of {width}x{height} at {refresh} Hz is not possible"
        ));
    }
    None
}

/// The physical size the virtual screen reports: a density matching `scale` (96 DPI at 100 %), as on Windows.
fn size_mm(size: (u32, u32), scale: u16) -> (u32, u32) {
    let dpi = 96.0 * f64::from(scale.max(100)) / 100.0;
    let mm = |pixels: u32| (f64::from(pixels) * 25.4 / dpi).round() as u32;
    (mm(size.0), mm(size.1))
}

/// The report's line for a scale asked and the one taken.
fn scale_line(asked: u16, taken: u16) -> String {
    format!("Super Screen: scale {taken} % (asked {asked} %)")
}

/// The virtual screen's size in pixels (the size the viewer asked for).
fn pixels(info: &MonitorInfo) -> (u32, u32) {
    (info.preferred.width, info.preferred.height)
}

/// The size macOS draws a Super Screen of `size` at for `scale` %, when not `size` itself (100 % and 200 %): twice the
/// points that scale gives (`size` * 200 / scale, even), as macOS draws a scaled resolution; None past MAX_SIDE (the
/// nearest of 100 % and 200 % then) or below MIN_SIDE.
fn drawn_at(size: (u32, u32), scale: u16) -> Option<(u32, u32)> {
    if scale == 100 || scale == 200 || scale == 0 {
        return None;
    }
    let side = |pixels: u32| {
        let points = (f64::from(pixels) * 100.0 / f64::from(scale)).round() as u32;
        points * 2
    };
    let drawn = (side(size.0), side(size.1));
    (drawn != size
        && drawn.0 <= MAX_SIDE
        && drawn.1 <= MAX_SIDE
        && drawn.0 >= MIN_SIDE
        && drawn.1 >= MIN_SIDE)
        .then_some(drawn)
}

/// Polls `found` every 100 ms for up to 8 s.
fn wait_for<T>(mut found: impl FnMut() -> Option<T>) -> Option<T> {
    let started = Instant::now();
    loop {
        if let Some(value) = found() {
            return Some(value);
        }
        if started.elapsed() > Duration::from_secs(8) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Super Screen on at `mode` (width, height, refresh rate) and `scale` (%): checked first, then `before` (the session's
/// own resolution change put back, as on Windows and Linux), then the virtual screen made, made the only one and
/// kept so, its scale set, this Mac's own screens darkened. The screen index to capture.
pub(crate) fn enter(
    mode: (u32, u32, u32),
    scale: u16,
    lines: &mut Vec<String>,
    before: impl FnOnce() -> Option<String>,
) -> Result<usize, String> {
    if let Some(note) = refusal(mode) {
        return Err(note);
    }
    queqiao_vdisplay::available().map_err(|error| {
        trf(
            "This Mac cannot make a virtual screen, so Super Screen is not available: {why}",
            &[("why", &error.message())],
        )
    })?;
    if let Some(line) = before() {
        lines.push(line);
    }
    let mut on = SUPER
        .lock()
        .map_err(|_| "the Super Screen lock broke".to_string())?;
    let (width, height, refresh) = mode;
    let (width_mm, height_mm) = size_mm((width, height), scale);
    let mut config = MonitorConfig::new(MONITOR_ID, Mode::new(width, height, refresh))
        .physical_size_mm(width_mm, height_mm)
        .hidpi(true);
    if let Some((drawn_width, drawn_height)) = drawn_at((width, height), scale) {
        config = config.extra_modes(&[Mode::new(drawn_width, drawn_height, refresh)]);
    }
    // On already at another size or scale: the same virtual screen takes the new modes (made anew if larger); the
    // size it was captured at goes (its display id may be another's after).
    let made = match on.take() {
        Some(previous) => {
            queqiao_capture::set_picture_size(previous.info.display_id, None);
            previous
                .driver
                .update_modes(&config)
                .map(|info| On {
                    driver: previous.driver,
                    info,
                })
                .map_err(|error| error.message())
        }
        None => VirtualDisplay::open()
            .and_then(|driver| {
                let info = driver.add_monitor(&config)?;
                Ok(On { driver, info })
            })
            .map_err(|error| {
                trf(
                    "macOS did not make the virtual screen: {why}",
                    &[("why", &error.message())],
                )
            }),
    };
    let made = match made {
        Ok(made) => made,
        Err(error) => {
            drop(on);
            leave(lines);
            return Err(error);
        }
    };
    match arrange(&made.info, scale, lines) {
        Ok(index) => {
            *on = Some(made);
            Ok(index)
        }
        // Not left beside this Mac's own screens when it cannot be the only one: the viewer would see an empty screen
        // while every window stays on the Mac's.
        Err(error) => {
            *on = Some(made);
            drop(on);
            leave(lines);
            Err(error)
        }
    }
}

/// The virtual screen (just made) made the only one and kept so, its scale set, this Mac's own screens dark; its index
/// among the screens the capture counts.
fn arrange(info: &MonitorInfo, scale: u16, lines: &mut Vec<String>) -> Result<usize, String> {
    // macOS sets a new screen up in a moment: until then the configuration may be refused.
    let mut last = String::new();
    let made_only = wait_for(|| match topology::only(info) {
        Ok(()) => Some(()),
        Err(error) => {
            last = error.message();
            None
        }
    });
    if made_only.is_none() {
        return Err(format!(
            "the virtual screen could not be made the only one: {last}"
        ));
    }
    let again = keep_only(
        Settle::default(),
        || topology::others_active(info).map_err(|e| e.message()),
        || topology::only(info).map_err(|e| e.message()),
    )?;
    if again > 0 {
        lines.push(format!(
            "Super Screen: macOS showed this Mac's own screens again {again} time(s) as it set the virtual one up; it was made the only screen again"
        ));
    }
    lines.push(set_scale(info, scale));
    lines.push(match topology::set_dark(info, true) {
        Ok(()) => "Super Screen: this Mac's own screens are dark".into(),
        Err(error) => format!(
            "Super Screen: this Mac's own screens show the virtual one (not darkened: {})",
            error.message()
        ),
    });
    wait_for(|| queqiao_capture::display_mode::screen_index_of(info.display_id)).ok_or_else(|| {
        "macOS did not list the virtual screen among the screens to capture".to_string()
    })
}

/// The Super Screen's scale set, and the size it is captured at (the viewer's, also when macOS draws it larger): a
/// line for the report.
fn set_scale(info: &MonitorInfo, scale: u16) -> String {
    let size = pixels(info);
    match queqiao_capture::display_mode::set_scale(info.display_id, size, scale) {
        Ok((taken, drawn)) => {
            let larger = drawn != size;
            queqiao_capture::set_picture_size(info.display_id, larger.then_some(size));
            let line = scale_line(scale, taken);
            if larger {
                format!(
                    "{line}; drawn at {}x{} and captured at {}x{}",
                    drawn.0, drawn.1, size.0, size.1
                )
            } else {
                line
            }
        }
        Err(error) => {
            queqiao_capture::set_picture_size(info.display_id, None);
            format!("Super Screen: the scale of {scale} % was not taken ({error})")
        }
    }
}

/// Super Screen off (or the session's end; nothing if it is not on and no layout waits): this Mac's screens bright
/// and in their places again, the virtual screen gone, the layout checked once more after it went (macOS arranges the
/// screens anew then). What was done goes into the report.
pub(crate) fn leave(lines: &mut Vec<String>) {
    let on = SUPER.lock().ok().and_then(|mut on| on.take());
    if on.is_none() && !topology::saved_layout() {
        return;
    }
    if let Some(on) = &on {
        queqiao_capture::set_picture_size(on.info.display_id, None);
        let _ = topology::set_dark(&on.info, false);
    }
    // First the layout (the virtual screen moved aside), so that the person's own main screen is the main one again
    // and the windows go back to it; then the virtual screen goes.
    let _ = topology::restore();
    if let Some(on) = on {
        // Waits until macOS has taken the screen away; one left would stay an empty screen beside the Mac's own.
        if let Err(error) = on.driver.remove_monitor(0) {
            lines.push(format!("Super Screen off: {}", error.message()));
        }
    }
    lines.push(match topology::restore() {
        Ok(()) => {
            topology::forget();
            "Super Screen off: this Mac's own screens are back in their places".into()
        }
        Err(error) => format!(
            "Super Screen off, but this Mac's screens are not all back in their places ({}); the next start tries again",
            error.message()
        ),
    });
}

/// During Super Screen, the display having changed (a screen woke or was plugged in): when one of this Mac's screens
/// shows anything but the virtual one, the virtual one made the only one again, so that the viewer does not get an
/// empty screen while the windows are on the Mac's. A line for the report, or None.
pub(crate) fn kept_only() -> Option<String> {
    let guard = SUPER.lock().ok()?;
    let info = guard.as_ref()?.info;
    drop(guard);
    if !topology::others_active(&info).ok()? {
        return None;
    }
    Some(match topology::only(&info) {
        Ok(()) => {
            let _ = topology::set_dark(&info, true);
            // macOS applies it in a moment; the capture opens on it after.
            std::thread::sleep(Duration::from_millis(300));
            "Super Screen: macOS showed this Mac's own screens again; the virtual screen made the only one again"
                .to_string()
        }
        Err(error) => format!(
            "Super Screen: macOS showed this Mac's own screens again, and the virtual screen could not be made the only one: {}",
            error.message()
        ),
    })
}

/// The privacy alternative where the privacy screen cannot be hidden from the capture: "turn off the display", a
/// Super Screen of the main screen's own size (and scale), so this Mac's own screens go dark while the viewer sees
/// the desktop as it was. The screen index to capture.
#[allow(dead_code)] // the privacy screen's fallback where capture cannot leave its window out (before macOS 12.3)
pub(crate) fn display_off(lines: &mut Vec<String>) -> Result<usize, String> {
    use queqiao_capture::display_mode::{scale_of, screen_ids, screen_mode};
    let main = screen_ids()
        .first()
        .copied()
        .ok_or("this Mac shows no screen")?;
    let own = screen_mode(main).ok_or("the main screen's mode cannot be read")?;
    // Its refresh rate (built-in panels may give none: 60 Hz then) and the scale it has now (HiDPI or not).
    let refresh = if own.refresh >= 24.0 {
        (own.refresh.round() as u32).min(240)
    } else {
        60
    };
    enter(
        (own.pixels.0, own.pixels.1, refresh),
        scale_of(&own),
        lines,
        || None,
    )
}

/// At start-up: the layout a crashed session left (Super Screen was on) put back. Lines for the log.
pub(crate) fn pending_restore() -> Vec<String> {
    topology::pending_restore()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scale_between_is_drawn_at_twice_its_points() {
        // A 4K viewer's window at 150 %: 2560 x 1356 points, drawn at 5120 x 2712.
        assert_eq!(drawn_at((3840, 2034), 150), Some((5120, 2712)));
        assert_eq!(drawn_at((3840, 2160), 125), Some((6144, 3456)));
        // 175 %: 2194 x 1234 points.
        assert_eq!(drawn_at((3840, 2160), 175), Some((4388, 2468)));
        // Above 200 %: drawn smaller than asked.
        assert_eq!(drawn_at((3840, 2160), 300), Some((2560, 1440)));
        // 100 % and 200 % are the screen's own size; 0 is no scale asked.
        assert_eq!(drawn_at((3840, 2160), 100), None);
        assert_eq!(drawn_at((3840, 2160), 200), None);
        assert_eq!(drawn_at((3840, 2160), 0), None);
        // Past what macOS makes: the nearest of 100 % and 200 % instead.
        assert_eq!(drawn_at((7680, 4320), 150), None);
    }
}
