//! The resolution of the controlled PC's screens: the sizes a screen offers, a change to one of them for the session
//! (the controlling side's choice: a sharper picture, or the size of its own window), and the screen's own size back
//! afterwards.
//!
//! - Windows: the display's modes (EnumDisplaySettingsEx) and a change for the session only (ChangeDisplaySettingsEx
//!   with CDS_FULLSCREEN: nothing written to the registry, so a restart or a new sign-in has the person's own size
//!   whatever happens); back with the registry's mode.
//! - Linux, X11: RandR (the output's modes, the CRTC set to one, the screen's size made to fit); back to the mode it
//!   had. GNOME on Wayland: mutter's display settings (queqiao_portal::display_config), applied "temporarily" (never
//!   saved). One screen at a time; a PC with several screens side by side keeps its layout (refused there for now).
//! - macOS: CoreGraphics' display modes (CGDisplayCopyAllDisplayModes, with the low-resolution twins of HiDPI modes),
//!   sizes in pixels as elsewhere; a change made for this process only (CGConfigureDisplayWithDisplayMode,
//!   kCGConfigureForAppOnly: macOS puts the mode back by itself when the agent ends, a crash too), back to the exact
//!   mode it had. Of two modes of a size (HiDPI or not) the screen keeps the density it has ([`closest_mode`]).
//!
//! A change made is remembered in a file ([`pending_restore`]): a Queqiao that ended without putting the size back
//! (a crash) puts it back when it starts again.

/// A screen's sizes: what it shows now, and those it can be switched to (largest first, each once).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayModes {
    pub current: (u32, u32),
    pub sizes: Vec<(u32, u32)>,
}

/// Sizes at most this many (the menu's length).
pub const MAX_SIZES: usize = 24;

/// The sizes offered: no smaller than 800 x 600, each once, largest first.
pub fn tidy(mut sizes: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    sizes.retain(|(w, h)| *w >= 800 && *h >= 600 && *w <= 16384 && *h <= 16384);
    sizes.sort_by_key(|&(w, h)| std::cmp::Reverse((w * h, w)));
    sizes.dedup();
    sizes.truncate(MAX_SIZES);
    sizes
}

/// One mode of a screen as macOS lists it: its size in pixels and in points (the pixels over the screen's density,
/// twice as many for HiDPI), and its refresh rate (Hz; 0 where the screen gives none, as built-in panels may).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenMode {
    pub pixels: (u32, u32),
    pub points: (u32, u32),
    pub refresh: f64,
}

impl ScreenMode {
    /// More pixels than points: macOS' "Retina" look.
    pub fn hidpi(&self) -> bool {
        self.pixels.0 > self.points.0
    }

    fn same_refresh(&self, other: &ScreenMode) -> bool {
        (self.refresh - other.refresh).abs() < 0.5
    }

    /// The refresh rate for ordering (millihertz).
    fn refresh_key(&self) -> u32 {
        (self.refresh.max(0.0) * 1000.0).round() as u32
    }
}

/// Which of `modes` to switch to for a picture of `wanted` pixels, with the screen now at `now`: that size where the
/// screen has it, else the largest inside it, else the smallest. Of the modes of that size, the one of the density
/// the screen has now (HiDPI or not: the person's chosen look stays; going back to the screen's own size then finds
/// its own mode), then of the refresh rate it has now, then the highest.
pub fn closest_mode(modes: &[ScreenMode], wanted: (u32, u32), now: &ScreenMode) -> Option<usize> {
    let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let size = if modes.iter().any(|m| m.pixels == wanted) {
        wanted
    } else {
        modes
            .iter()
            .map(|m| m.pixels)
            .filter(|(w, h)| *w <= wanted.0 && *h <= wanted.1)
            .max_by_key(|&(w, h)| (area((w, h)), w))
            .or_else(|| modes.iter().map(|m| m.pixels).min_by_key(|&p| area(p)))?
    };
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.pixels == size)
        .max_by_key(|(_, m)| {
            (
                m.hidpi() == now.hidpi(),
                m.same_refresh(now),
                m.refresh_key(),
            )
        })
        .map(|(index, _)| index)
}

/// Which of `modes` gives a picture of `pixels` the scale nearest to `scale` percent (points = pixels * 100 / scale:
/// 200 % is HiDPI, 100 % one point a pixel); the refresh rate as `now`'s where it can, else the highest. Besides the
/// modes of those pixels, a HiDPI mode of their shape drawn at another size counts, as macOS' scaled resolutions do
/// (150 % of 3840 x 2160: 2560 x 1440 points drawn at 5120 x 2880, the picture taken at 3840 x 2160); of two as near,
/// the one of those pixels. None when the screen has no mode of those pixels.
pub fn scaled_mode(
    modes: &[ScreenMode],
    pixels: (u32, u32),
    scale: u16,
    now: &ScreenMode,
) -> Option<usize> {
    if !modes.iter().any(|m| m.pixels == pixels) {
        return None;
    }
    let wanted = f64::from(pixels.0) * 100.0 / f64::from(scale.max(1));
    let drawn_larger = |m: &ScreenMode| {
        m.pixels.0 == 2 * m.points.0
            && m.pixels.1 == 2 * m.points.1
            && m.points.0 > 0
            && (f64::from(m.points.1) * f64::from(pixels.0) / f64::from(m.points.0)
                - f64::from(pixels.1))
            .abs()
                <= 2.0
    };
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.pixels == pixels || drawn_larger(m))
        .min_by(|(_, a), (_, b)| {
            let off = |m: &ScreenMode| (f64::from(m.points.0) - wanted).abs();
            off(a)
                .total_cmp(&off(b))
                .then_with(|| (b.pixels == pixels).cmp(&(a.pixels == pixels)))
                .then_with(|| b.same_refresh(now).cmp(&a.same_refresh(now)))
                .then_with(|| b.refresh_key().cmp(&a.refresh_key()))
        })
        .map(|(index, _)| index)
}

/// The scale in percent of pictures of `pixels` taken of a screen in `mode` (their pixels over its points).
pub fn picture_scale(pixels: (u32, u32), mode: &ScreenMode) -> u16 {
    (u64::from(pixels.0) * 100 / u64::from(mode.points.0.max(1))).min(u64::from(u16::MAX)) as u16
}

/// A mode's scale in percent (its pixels over its points).
pub fn scale_of(mode: &ScreenMode) -> u16 {
    (u64::from(mode.pixels.0) * 100 / u64::from(mode.points.0.max(1))).min(u64::from(u16::MAX))
        as u16
}

/// Where a change waiting to be undone is noted (the screen's name per line).
fn marker() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| std::path::PathBuf::from(home).join("Library/Application Support"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".local/state"))
        });
    Some(base?.join("Queqiao").join("display_mode_changed.txt"))
}

fn note_changed(screen: &str, original: (u32, u32)) {
    let Some(path) = marker() else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if !text
        .lines()
        .any(|line| line.split('\t').next() == Some(screen))
    {
        text.push_str(&format!("{screen}\t{}\t{}\n", original.0, original.1));
        let _ = std::fs::write(&path, text);
    }
}

fn note_restored(screen: &str) {
    let Some(path) = marker() else {
        return;
    };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let rest: String = text
        .lines()
        .filter(|line| line.split('\t').next() != Some(screen))
        .map(|line| format!("{line}\n"))
        .collect();
    if rest.is_empty() {
        let _ = std::fs::remove_file(&path);
    } else {
        let _ = std::fs::write(&path, rest);
    }
}

/// Changes a crashed Queqiao left: each put back (its screen's name and size before, as noted).
pub fn pending_restore() -> Vec<String> {
    let Some(path) = marker() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut done = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let (Some(screen), Some(w), Some(h)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let original = (w.parse().unwrap_or(0), h.parse().unwrap_or(0));
        let outcome = platform::restore_named(screen, original);
        done.push(match outcome {
            Ok(()) => format!("the size of screen {screen} put back after an earlier session"),
            Err(error) => format!("the size of screen {screen} not put back: {error}"),
        });
        note_restored(screen);
    }
    done
}

/// Screen `index`'s sizes (as `screens` counts them).
pub fn display_modes(index: usize) -> Result<DisplayModes, String> {
    platform::modes(index)
}

/// Screen `index` to `width` x `height` (one of its sizes) for the session; what it had is noted to come back.
pub fn set_display_mode(index: usize, width: u32, height: u32) -> Result<(), String> {
    let (name, original) = platform::name_and_size(index)?;
    platform::set(index, width, height)?;
    note_changed(&name, original);
    Ok(())
}

/// Screen `index` back to the size it had before `set_display_mode`.
pub fn restore_display_mode(index: usize, original: (u32, u32)) -> Result<(), String> {
    let (name, _) = platform::name_and_size(index)?;
    let result = platform::restore_named(&name, original);
    note_restored(&name);
    result
}

/// macOS: the screens as the capture counts them (CGDirectDisplayIDs): the active ones, the main one first, without
/// those mirroring another (they show its picture). Super Screen finds its virtual screen's index here.
#[cfg(target_os = "macos")]
pub fn screen_ids() -> Vec<u32> {
    platform::displays()
}

/// macOS: the index (as [`screen_ids`] counts them) of display `id`.
#[cfg(target_os = "macos")]
pub fn screen_index_of(id: u32) -> Option<usize> {
    platform::displays()
        .iter()
        .position(|display| *display == id)
}

/// macOS: every mode of display `id` (with the low-resolution twins of HiDPI modes), as [`ScreenMode`]s.
#[cfg(target_os = "macos")]
pub fn screen_modes(id: u32) -> Vec<ScreenMode> {
    platform::all(id)
        .into_iter()
        .map(|(mode, _)| mode)
        .collect()
}

/// macOS: the mode display `id` has now.
#[cfg(target_os = "macos")]
pub fn screen_mode(id: u32) -> Option<ScreenMode> {
    platform::current(id).ok().map(|(mode, _)| mode)
}

/// macOS: display `id` (a Super Screen) pictured at `pixels` (its size: macOS may have taken another of its modes when
/// it was made or given new ones) at the scale nearest `scale` percent ([`scaled_mode`]: HiDPI for 200 %, a scaled
/// resolution drawn at another size for a scale between), for this process; the scale the pictures have then, and the
/// pixels macOS draws the screen at (`pixels`, or the larger size of a scaled resolution: to be captured at `pixels`).
#[cfg(target_os = "macos")]
pub fn set_scale(id: u32, pixels: (u32, u32), scale: u16) -> Result<(u16, (u32, u32)), String> {
    platform::set_scale(id, pixels, scale)
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Graphics::Gdi::{
        CDS_FULLSCREEN, CDS_TYPE, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
        DM_BITSPERPEL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
        ENUM_DISPLAY_SETTINGS_FLAGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsExW,
    };
    use windows::core::PCWSTR;

    use super::{DisplayModes, tidy};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    /// The GDI name of screen `index` ("\\.\DISPLAY1"), from the DXGI output the capture opens.
    fn device(index: usize) -> Result<String, String> {
        let screens = crate::win::screen_names().map_err(|e| e.to_string())?;
        screens
            .get(index)
            .cloned()
            .ok_or_else(|| format!("screen {index} not found ({} attached)", screens.len()))
    }

    fn mode(name: &[u16], number: u32) -> Option<DEVMODEW> {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        unsafe {
            EnumDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                ENUM_DISPLAY_SETTINGS_MODE(number),
                &mut mode,
                ENUM_DISPLAY_SETTINGS_FLAGS(0),
            )
        }
        .as_bool()
        .then_some(mode)
    }

    fn current(name: &[u16]) -> Result<DEVMODEW, String> {
        mode(name, ENUM_CURRENT_SETTINGS.0)
            .ok_or_else(|| "the screen's mode cannot be read".to_string())
    }

    /// The modes at the screen's colour depth and orientation (its sizes at any refresh rate).
    fn all(name: &[u16], now: &DEVMODEW) -> Vec<DEVMODEW> {
        let orientation = unsafe { now.Anonymous1.Anonymous2.dmDisplayOrientation };
        (0..4096)
            .map_while(|number| mode(name, number))
            .filter(|m| m.dmBitsPerPel == now.dmBitsPerPel)
            .filter(|m| unsafe { m.Anonymous1.Anonymous2.dmDisplayOrientation } == orientation)
            .collect()
    }

    pub(super) fn name_and_size(index: usize) -> Result<(String, (u32, u32)), String> {
        let name = device(index)?;
        let now = current(&wide(&name))?;
        Ok((name, (now.dmPelsWidth, now.dmPelsHeight)))
    }

    pub(super) fn modes(index: usize) -> Result<DisplayModes, String> {
        let name = wide(&device(index)?);
        let now = current(&name)?;
        let sizes = all(&name, &now)
            .iter()
            .map(|m| (m.dmPelsWidth, m.dmPelsHeight))
            .collect();
        Ok(DisplayModes {
            current: (now.dmPelsWidth, now.dmPelsHeight),
            sizes: tidy(sizes),
        })
    }

    pub(super) fn set(index: usize, width: u32, height: u32) -> Result<(), String> {
        let name = wide(&device(index)?);
        let now = current(&name)?;
        // The size asked for, at the refresh rate it has now where it can, else its highest.
        let mut chosen = all(&name, &now)
            .into_iter()
            .filter(|m| m.dmPelsWidth == width && m.dmPelsHeight == height)
            .max_by_key(|m| {
                (
                    m.dmDisplayFrequency == now.dmDisplayFrequency,
                    m.dmDisplayFrequency,
                )
            })
            .ok_or_else(|| format!("that screen has no {width}x{height} mode"))?;
        chosen.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY;
        let result = unsafe {
            ChangeDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                Some(&chosen),
                None,
                CDS_FULLSCREEN,
                None,
            )
        };
        if result == DISP_CHANGE_SUCCESSFUL {
            Ok(())
        } else {
            Err(format!("Windows did not change the mode ({})", result.0))
        }
    }

    /// Back to the registry's mode (the person's own): a session's change never went there.
    pub(super) fn restore_named(name: &str, _original: (u32, u32)) -> Result<(), String> {
        let name = wide(name);
        let result = unsafe {
            ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), None, None, CDS_TYPE(0), None)
        };
        if result == DISP_CHANGE_SUCCESSFUL {
            Ok(())
        } else {
            Err(format!("Windows did not put the mode back ({})", result.0))
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use x11rb::connection::Connection;
    use x11rb::protocol::randr::{self, ConnectionExt as _};
    use x11rb::rust_connection::RustConnection;

    use super::{DisplayModes, tidy};

    /// A Wayland session: its X server is XWayland's, which cannot change the real screen; GNOME's display settings
    /// do it there (queqiao_portal::display_config), for the one screen the session shows.
    fn wayland() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
    }

    fn wayland_screen(index: usize) -> Result<(), String> {
        if index == 0 {
            Ok(())
        } else {
            Err(format!("screen {} is not the one shown", index + 1))
        }
    }

    fn connect() -> Result<(RustConnection, u32), String> {
        let (connection, number) = x11rb::connect(None).map_err(|e| format!("X11: {e}"))?;
        let root = connection.setup().roots[number].root;
        Ok((connection, root))
    }

    /// The monitor's output, its CRTC and the CRTC's state; and the screen's resources.
    struct Target {
        output_name: String,
        crtc: u32,
        info: randr::GetCrtcInfoReply,
        output_modes: Vec<u32>,
        resources: randr::GetScreenResourcesCurrentReply,
    }

    fn x(error: impl std::fmt::Display) -> String {
        format!("X11 RandR: {error}")
    }

    fn target(connection: &RustConnection, root: u32, index: usize) -> Result<Target, String> {
        let monitors = connection
            .randr_get_monitors(root, true)
            .map_err(x)?
            .reply()
            .map_err(x)?
            .monitors;
        let monitor = monitors
            .get(index)
            .ok_or_else(|| format!("screen {index} not found"))?;
        let output = *monitor.outputs.first().ok_or("that screen has no output")?;
        let resources = connection
            .randr_get_screen_resources_current(root)
            .map_err(x)?
            .reply()
            .map_err(x)?;
        let output_info = connection
            .randr_get_output_info(output, resources.config_timestamp)
            .map_err(x)?
            .reply()
            .map_err(x)?;
        if output_info.crtc == 0 {
            return Err("that screen is off".into());
        }
        let active = resources
            .crtcs
            .iter()
            .filter_map(|crtc| {
                connection
                    .randr_get_crtc_info(*crtc, resources.config_timestamp)
                    .ok()?
                    .reply()
                    .ok()
            })
            .filter(|info| info.mode != 0)
            .count();
        if active > 1 {
            return Err("this PC shows several screens: their layout stays as it is".into());
        }
        let info = connection
            .randr_get_crtc_info(output_info.crtc, resources.config_timestamp)
            .map_err(x)?
            .reply()
            .map_err(x)?;
        Ok(Target {
            output_name: String::from_utf8_lossy(&output_info.name).into_owned(),
            crtc: output_info.crtc,
            info,
            output_modes: output_info.modes,
            resources,
        })
    }

    fn size_of_mode(
        resources: &randr::GetScreenResourcesCurrentReply,
        mode: u32,
    ) -> Option<(u32, u32)> {
        resources
            .modes
            .iter()
            .find(|m| m.id == mode)
            .map(|m| (u32::from(m.width), u32::from(m.height)))
    }

    pub(super) fn name_and_size(index: usize) -> Result<(String, (u32, u32)), String> {
        if wayland() {
            wayland_screen(index)?;
            return queqiao_portal::display_config::name_and_size();
        }
        let (connection, root) = connect()?;
        let target = target(&connection, root, index)?;
        Ok((
            target.output_name,
            (u32::from(target.info.width), u32::from(target.info.height)),
        ))
    }

    pub(super) fn modes(index: usize) -> Result<DisplayModes, String> {
        if wayland() {
            wayland_screen(index)?;
            let (current, sizes) = queqiao_portal::display_config::modes()?;
            return Ok(DisplayModes {
                current,
                sizes: tidy(sizes),
            });
        }
        let (connection, root) = connect()?;
        let target = target(&connection, root, index)?;
        let sizes = target
            .output_modes
            .iter()
            .filter_map(|mode| size_of_mode(&target.resources, *mode))
            .collect();
        Ok(DisplayModes {
            current: (u32::from(target.info.width), u32::from(target.info.height)),
            sizes: tidy(sizes),
        })
    }

    /// The CRTC to the output's `width` x `height` mode (its highest refresh rate), the screen sized to fit it.
    fn apply(
        connection: &RustConnection,
        root: u32,
        target: &Target,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let rate = |m: &randr::ModeInfo| {
            let total = u64::from(m.htotal) * u64::from(m.vtotal);
            (u64::from(m.dot_clock) * 1000)
                .checked_div(total)
                .unwrap_or(0)
        };
        let mode = target
            .resources
            .modes
            .iter()
            .filter(|m| target.output_modes.contains(&m.id))
            .filter(|m| u32::from(m.width) == width && u32::from(m.height) == height)
            .max_by_key(|m| rate(m))
            .ok_or_else(|| format!("that screen has no {width}x{height} mode"))?;
        let outputs = target.info.outputs.clone();
        let (w, h) = (mode.width, mode.height);
        // The screen's size in millimetres at 96 dots per inch (what desktops assume).
        let mm = |pixels: u16| ((f64::from(pixels) * 25.4 / 96.0).round() as u32).max(1);
        let grow = u32::from(w) > u32::from(target.info.width)
            || u32::from(h) > u32::from(target.info.height);
        let screen = |connection: &RustConnection| {
            connection
                .randr_set_screen_size(root, w, h, mm(w), mm(h))
                .map_err(x)?
                .check()
                .map_err(x)
        };
        // Larger: the screen first, then the CRTC (it must fit); smaller: the other way round.
        if grow {
            screen(connection)?;
        }
        let reply = connection
            .randr_set_crtc_config(
                target.crtc,
                x11rb::CURRENT_TIME,
                target.resources.config_timestamp,
                target.info.x,
                target.info.y,
                mode.id,
                target.info.rotation,
                &outputs,
            )
            .map_err(x)?
            .reply()
            .map_err(x)?;
        if reply.status != randr::SetConfig::SUCCESS {
            return Err(format!(
                "the X server refused the mode ({:?})",
                reply.status
            ));
        }
        if !grow {
            screen(connection)?;
        }
        connection.flush().map_err(x)?;
        Ok(())
    }

    pub(super) fn set(index: usize, width: u32, height: u32) -> Result<(), String> {
        if wayland() {
            wayland_screen(index)?;
            return queqiao_portal::display_config::set(width, height);
        }
        let (connection, root) = connect()?;
        let target = target(&connection, root, index)?;
        apply(&connection, root, &target, width, height)
    }

    /// The output named `name` back to `original`.
    pub(super) fn restore_named(name: &str, original: (u32, u32)) -> Result<(), String> {
        if wayland() {
            let _ = name;
            return queqiao_portal::display_config::restore(original);
        }
        let (connection, root) = connect()?;
        let monitors = connection
            .randr_get_monitors(root, true)
            .map_err(x)?
            .reply()
            .map_err(x)?
            .monitors;
        for index in 0..monitors.len() {
            if let Ok(target) = target(&connection, root, index)
                && target.output_name == name
            {
                if (u32::from(target.info.width), u32::from(target.info.height)) == original {
                    return Ok(());
                }
                return apply(&connection, root, &target, original.0, original.1);
            }
        }
        Err(format!("output {name} not found"))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::sync::Mutex;

    use objc2::rc::autoreleasepool;
    use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString};
    use objc2_core_graphics::{
        CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration,
        CGConfigureDisplayWithDisplayMode, CGConfigureOption, CGDirectDisplayID,
        CGDisplayConfigRef, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode,
        CGDisplayMirrorsDisplay, CGDisplayMode, CGDisplayModelNumber, CGDisplaySerialNumber,
        CGDisplayVendorNumber, CGError, CGGetActiveDisplayList, CGMainDisplayID,
        CGRestorePermanentDisplayConfiguration, kCGDisplayShowDuplicateLowResolutionModes,
        kCGNullDirectDisplay,
    };

    use super::{DisplayModes, ScreenMode, closest_mode, picture_scale, scaled_mode, tidy};

    /// Each changed screen's own mode (its name, the mode's number and description), to go back to exactly that
    /// one: of two modes of a size, the person's (HiDPI or not, its refresh rate).
    static OWN: Mutex<Vec<(String, i32, ScreenMode)>> = Mutex::new(Vec::new());

    pub(super) fn displays() -> Vec<u32> {
        let mut ids = [0u32; 32];
        let mut count = 0u32;
        let error =
            unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        if error != CGError::Success {
            return Vec::new();
        }
        let main = CGMainDisplayID();
        let mut list: Vec<u32> = ids[..(count as usize).min(ids.len())]
            .iter()
            .copied()
            .filter(|id| CGDisplayMirrorsDisplay(*id) == kCGNullDirectDisplay)
            .collect();
        // The main screen first (macOS lists it first too; made sure of).
        list.sort_by_key(|id| *id != main);
        list
    }

    fn display(index: usize) -> Result<CGDirectDisplayID, String> {
        let list = displays();
        list.get(index)
            .copied()
            .ok_or_else(|| format!("screen {index} not found ({} attached)", list.len()))
    }

    /// The screen's name for the note of a change: "vendor-model-serial", the same for it whatever its number.
    fn name(display: CGDirectDisplayID) -> String {
        format!(
            "{}-{}-{}",
            CGDisplayVendorNumber(display),
            CGDisplayModelNumber(display),
            CGDisplaySerialNumber(display)
        )
    }

    fn describe(mode: &CGDisplayMode) -> ScreenMode {
        let mode = Some(mode);
        ScreenMode {
            pixels: (
                CGDisplayMode::pixel_width(mode) as u32,
                CGDisplayMode::pixel_height(mode) as u32,
            ),
            points: (
                CGDisplayMode::width(mode) as u32,
                CGDisplayMode::height(mode) as u32,
            ),
            refresh: CGDisplayMode::refresh_rate(mode),
        }
    }

    /// The screen's modes that a desktop can use, with the low-resolution twins of HiDPI modes (macOS leaves those
    /// out unless asked).
    pub(super) fn all(display: CGDirectDisplayID) -> Vec<(ScreenMode, CFRetained<CGDisplayMode>)> {
        // A pool of its own, as every CoreGraphics call here: the agent's threads drain none (a virtual screen's
        // object handed out autoreleased would outlive its release).
        autoreleasepool(|_| all_now(display))
    }

    fn all_now(display: CGDirectDisplayID) -> Vec<(ScreenMode, CFRetained<CGDisplayMode>)> {
        let key: &CFString = unsafe { kCGDisplayShowDuplicateLowResolutionModes };
        let options =
            CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[CFBoolean::new(true)]);
        let Some(list) =
            (unsafe { CGDisplayCopyAllDisplayModes(display, Some(options.as_opaque())) })
        else {
            return Vec::new();
        };
        // The array holds display modes (CGDisplayCopyAllDisplayModes' documented contents).
        let list = unsafe { CFRetained::cast_unchecked::<CFArray<CGDisplayMode>>(list) };
        list.iter()
            .filter(|mode| CGDisplayMode::is_usable_for_desktop_gui(Some(mode)))
            .map(|mode| (describe(&mode), mode))
            .collect()
    }

    pub(super) fn current(
        display: CGDirectDisplayID,
    ) -> Result<(ScreenMode, CFRetained<CGDisplayMode>), String> {
        let mode = autoreleasepool(|_| CGDisplayCopyDisplayMode(display))
            .ok_or("the screen's mode cannot be read")?;
        Ok((describe(&mode), mode))
    }

    /// The screen to `mode`, for this process only: macOS puts the person's own mode back when the agent ends.
    fn apply(display: CGDirectDisplayID, mode: &CGDisplayMode) -> Result<(), String> {
        autoreleasepool(|_| apply_now(display, mode))
    }

    fn apply_now(display: CGDirectDisplayID, mode: &CGDisplayMode) -> Result<(), String> {
        let mut config: CGDisplayConfigRef = std::ptr::null_mut();
        let error = unsafe { CGBeginDisplayConfiguration(&mut config) };
        if error != CGError::Success || config.is_null() {
            return Err(format!(
                "macOS did not start a display configuration ({})",
                error.0
            ));
        }
        let error = unsafe { CGConfigureDisplayWithDisplayMode(config, display, Some(mode), None) };
        if error != CGError::Success {
            unsafe { CGCancelDisplayConfiguration(config) };
            return Err(format!("macOS refused the mode ({})", error.0));
        }
        let error =
            unsafe { CGCompleteDisplayConfiguration(config, CGConfigureOption::ForAppOnly) };
        if error != CGError::Success {
            return Err(format!("macOS did not change the mode ({})", error.0));
        }
        Ok(())
    }

    pub(super) fn name_and_size(index: usize) -> Result<(String, (u32, u32)), String> {
        let display = display(index)?;
        Ok((name(display), current(display)?.0.pixels))
    }

    pub(super) fn modes(index: usize) -> Result<DisplayModes, String> {
        let display = display(index)?;
        let (now, _) = current(display)?;
        Ok(DisplayModes {
            current: now.pixels,
            sizes: tidy(all(display).iter().map(|(mode, _)| mode.pixels).collect()),
        })
    }

    pub(super) fn set(index: usize, width: u32, height: u32) -> Result<(), String> {
        let display = display(index)?;
        let (now, now_mode) = current(display)?;
        let modes = all(display);
        if !modes.iter().any(|(mode, _)| mode.pixels == (width, height)) {
            return Err(format!("that screen has no {width}x{height} mode"));
        }
        let described: Vec<ScreenMode> = modes.iter().map(|(mode, _)| *mode).collect();
        let chosen = closest_mode(&described, (width, height), &now)
            .ok_or_else(|| format!("that screen has no {width}x{height} mode"))?;
        let screen = name(display);
        if let Ok(mut own) = OWN.lock()
            && !own.iter().any(|(at, _, _)| *at == screen)
        {
            own.push((
                screen,
                CGDisplayMode::io_display_mode_id(Some(&now_mode)),
                now,
            ));
        }
        apply(display, &modes[chosen].1)
    }

    /// The screen named `name` back to its own mode: the very one it had (noted at the change), else the mode of
    /// `original`'s size closest to the one it has. After a crash macOS has put the mode back by itself already; if
    /// not, the person's own display settings are applied again.
    pub(super) fn restore_named(name_wanted: &str, original: (u32, u32)) -> Result<(), String> {
        let own = OWN.lock().ok().and_then(|mut own| {
            let at = own.iter().position(|(at, _, _)| at == name_wanted)?;
            Some(own.remove(at))
        });
        let Some(display) = displays().into_iter().find(|id| name(*id) == name_wanted) else {
            return Err(format!("screen {name_wanted} not found"));
        };
        let (now, _) = current(display)?;
        let modes = all(display);
        let chosen = match own {
            Some((_, number, mode)) => modes
                .iter()
                .position(|(m, cg)| {
                    CGDisplayMode::io_display_mode_id(Some(cg)) == number && *m == mode
                })
                .or_else(|| {
                    let described: Vec<ScreenMode> = modes.iter().map(|(m, _)| *m).collect();
                    closest_mode(&described, mode.pixels, &mode)
                }),
            None if now.pixels == original => return Ok(()),
            None => {
                CGRestorePermanentDisplayConfiguration();
                return Ok(());
            }
        };
        let chosen = chosen.ok_or("the screen's own mode is not there any more")?;
        if modes[chosen].0 == now {
            return Ok(());
        }
        apply(display, &modes[chosen].1)
    }

    pub(super) fn set_scale(
        display: CGDirectDisplayID,
        pixels: (u32, u32),
        scale: u16,
    ) -> Result<(u16, (u32, u32)), String> {
        let (now, _) = current(display)?;
        let modes = all(display);
        let described: Vec<ScreenMode> = modes.iter().map(|(m, _)| *m).collect();
        let chosen = scaled_mode(&described, pixels, scale, &now)
            .ok_or_else(|| format!("the screen has no mode of {}x{} pixels", pixels.0, pixels.1))?;
        if modes[chosen].0 != now {
            apply(display, &modes[chosen].1)?;
        }
        let mode = modes[chosen].0;
        Ok((picture_scale(pixels, &mode), mode.pixels))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(pixels: (u32, u32), points: (u32, u32), refresh: f64) -> ScreenMode {
        ScreenMode {
            pixels,
            points,
            refresh,
        }
    }

    /// A Retina laptop's list: HiDPI modes, their low-resolution twins, one native 1x mode, two refresh rates.
    fn laptop() -> Vec<ScreenMode> {
        vec![
            mode((2880, 1800), (1440, 900), 60.0),
            mode((2880, 1800), (1440, 900), 120.0),
            mode((1440, 900), (1440, 900), 60.0),
            mode((3360, 2100), (1680, 1050), 60.0),
            mode((1680, 1050), (1680, 1050), 60.0),
            mode((2048, 1280), (1024, 640), 60.0),
            mode((1024, 640), (1024, 640), 60.0),
            mode((2880, 1800), (2880, 1800), 60.0),
        ]
    }

    #[test]
    fn a_mode_of_the_size_asked_keeps_the_screens_density_and_refresh_rate() {
        let modes = laptop();
        // Now HiDPI 1440 x 900 points at 120 Hz.
        let now = modes[1];
        // Its own size: its own mode, not the 1x one of the same pixels, nor the 60 Hz one.
        assert_eq!(closest_mode(&modes, (2880, 1800), &now), Some(1));
        // A size only a 1x mode has: that one.
        assert_eq!(closest_mode(&modes, (1680, 1050), &now), Some(4));
        // A 1x screen asked for its own size keeps 1x.
        let flat = modes[7];
        assert_eq!(closest_mode(&modes, (2880, 1800), &flat), Some(7));
        assert!(modes[1].hidpi() && !modes[7].hidpi());
    }

    #[test]
    fn a_size_the_screen_lacks_gives_the_largest_inside_it_else_the_smallest() {
        let modes = laptop();
        let now = modes[0];
        // 1920 x 1200: the largest inside is 1680 x 1050.
        assert_eq!(
            closest_mode(&modes, (1920, 1200), &now).map(|i| modes[i].pixels),
            Some((1680, 1050))
        );
        // Smaller than any: the smallest.
        assert_eq!(
            closest_mode(&modes, (800, 600), &now).map(|i| modes[i].pixels),
            Some((1024, 640))
        );
        assert_eq!(closest_mode(&[], (800, 600), &now), None);
    }

    #[test]
    fn the_scale_picks_the_density_with_the_same_pixels() {
        // A virtual screen of 2560 x 1440 offered at 1x and HiDPI.
        let modes = vec![
            mode((2560, 1440), (2560, 1440), 60.0),
            mode((2560, 1440), (1280, 720), 60.0),
            mode((1280, 720), (1280, 720), 60.0),
        ];
        let now = modes[0];
        assert_eq!(scaled_mode(&modes, (2560, 1440), 200, &now), Some(1));
        assert_eq!(scaled_mode(&modes, (2560, 1440), 100, &now), Some(0));
        // macOS has only these two: 125 % is nearer 100, 175 % nearer 200, 300 % is HiDPI.
        assert_eq!(scaled_mode(&modes, (2560, 1440), 125, &now), Some(0));
        assert_eq!(scaled_mode(&modes, (2560, 1440), 175, &now), Some(1));
        assert_eq!(scaled_mode(&modes, (2560, 1440), 300, &now), Some(1));
        assert_eq!(scale_of(&modes[1]), 200);
        assert_eq!(scale_of(&modes[0]), 100);
        assert_eq!(scaled_mode(&modes, (1920, 1080), 100, &now), None);
    }

    #[test]
    fn a_scale_between_takes_the_mode_drawn_larger() {
        // A Super Screen of 3840 x 2034 made for 150 %: its own size at 1x and HiDPI, and 5120 x 2712 (HiDPI: 2560 x
        // 1356 points), with the halves macOS lists too.
        let modes = vec![
            mode((3840, 2034), (3840, 2034), 60.0),
            mode((3840, 2034), (1920, 1017), 60.0),
            mode((5120, 2712), (2560, 1356), 60.0),
            mode((5120, 2712), (5120, 2712), 60.0),
            mode((2560, 1356), (2560, 1356), 60.0),
            mode((1920, 1017), (1920, 1017), 60.0),
        ];
        let now = modes[0];
        let pixels = (3840, 2034);
        assert_eq!(scaled_mode(&modes, pixels, 150, &now), Some(2));
        assert_eq!(picture_scale(pixels, &modes[2]), 150);
        // 100 % and 200 % stay at the screen's own pixels.
        assert_eq!(scaled_mode(&modes, pixels, 100, &now), Some(0));
        assert_eq!(scaled_mode(&modes, pixels, 200, &now), Some(1));
        assert_eq!(picture_scale(pixels, &modes[1]), 200);
        // 175 %: 1920 points is nearer than 2560.
        assert_eq!(scaled_mode(&modes, pixels, 175, &now), Some(1));
        // A mode of another shape is not taken.
        let other = vec![modes[0], mode((5120, 2880), (2560, 1440), 60.0)];
        assert_eq!(scaled_mode(&other, pixels, 150, &now), Some(0));
    }

    #[test]
    fn sizes_are_offered_once_and_largest_first() {
        let sizes = tidy(vec![
            (1920, 1080),
            (640, 480),
            (2560, 1440),
            (1920, 1080),
            (1280, 720),
            (1600, 900),
            (1280, 1024),
        ]);
        assert_eq!(
            sizes,
            // 640 x 480 is below the smallest offered.
            [
                (2560, 1440),
                (1920, 1080),
                (1600, 900),
                (1280, 1024),
                (1280, 720)
            ]
        );
    }
}
