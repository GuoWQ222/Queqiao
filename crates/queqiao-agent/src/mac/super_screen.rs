//! Super Screen on macOS (the session's Command::SuperScreen; Windows' is in session.rs, Linux's in
//! linux/super_screen.rs, with the same calls): a virtual screen of macOS' own (queqiao_vdisplay's CGVirtualDisplay
//! part) at the viewer's size and refresh rate, made the main screen; this Mac's own screens mirror it, so every
//! window and the menu bar are on it, and they go dark meanwhile (as Windows' and GNOME's turn off), which the viewer
//! does not see. The layout before is kept in a file: off, at the session's end, or at the next start after a crash
//! ([`pending_restore`]), the screens go back to their places.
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

/// The report's line for a scale asked and the one macOS took (it has 100 % and HiDPI's 200 %).
fn scale_line(asked: u16, taken: u16) -> String {
    format!("Super Screen: scale {taken} % (asked {asked} %; macOS offers 100 % and 200 %)")
}

/// The virtual screen's size in pixels (the size the viewer asked for).
fn pixels(info: &MonitorInfo) -> (u32, u32) {
    (info.preferred.width, info.preferred.height)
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
    let config = MonitorConfig::new(MONITOR_ID, Mode::new(width, height, refresh))
        .physical_size_mm(width_mm, height_mm)
        .hidpi(true);
    // On already at another size: the same virtual screen takes the new size (made anew if larger).
    let made = match on.take() {
        Some(previous) => previous
            .driver
            .update_modes(&config)
            .map(|info| On {
                driver: previous.driver,
                info,
            })
            .map_err(|error| error.message()),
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
    lines.push(
        match queqiao_capture::display_mode::set_scale(info.display_id, pixels(info), scale) {
            Ok(taken) => scale_line(scale, taken),
            Err(error) => format!("Super Screen: the scale of {scale} % was not taken ({error})"),
        },
    );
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

/// Only the scale of the Super Screen that is on changes: a line for the report.
pub(crate) fn rescale(scale: u16) -> Result<String, String> {
    let info = SUPER
        .lock()
        .ok()
        .and_then(|on| on.as_ref().map(|on| on.info))
        .ok_or("Super Screen is not on")?;
    queqiao_capture::display_mode::set_scale(info.display_id, pixels(&info), scale)
        .map(|taken| scale_line(scale, taken))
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
