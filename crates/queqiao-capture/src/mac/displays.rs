//! The Mac's screens (Quartz Display Services): which are on, each one's size in pixels and in points, its scale,
//! refresh rate, place and rotation, and notice when they change.
//!
//! Places: macOS lays its screens out in one global space measured in points (the main screen's top-left corner is
//! 0, 0 and y grows downwards; CGEvent and the pointer use it). A screen of scale 2 (Retina) has twice as many pixels
//! each way as points. [`crate::OutputInfo`]'s `left` and `top` are the screen's corner in its own pixels (points times
//! its scale): a point is `(left + x) / scale` for pixel `x` of the picture, without knowing the other screens.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayChangeSummaryFlags, CGDisplayCopyDisplayMode,
    CGDisplayIsBuiltin, CGDisplayIsMain, CGDisplayMirrorsDisplay, CGDisplayMode,
    CGDisplayRegisterReconfigurationCallback, CGDisplayRotation, CGError, CGGetActiveDisplayList,
};

/// One screen as macOS shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// Quartz's number for it (`CGDirectDisplayID`; ScreenCaptureKit's `SCDisplay.displayID`).
    pub id: u32,
    /// Its size in pixels, as captured (turned as the screen is).
    pub width: u32,
    pub height: u32,
    /// Its place and size in the global display space, in points.
    pub x: f64,
    pub y: f64,
    pub points_width: f64,
    pub points_height: f64,
    /// Pixels per point (2 on Retina screens; can be fractional for scaled modes).
    pub scale: f64,
    pub refresh_hz: f64,
    /// Clockwise rotation in degrees (0, 90, 180, 270).
    pub rotation: u32,
    /// The main screen (the menu bar's; its top-left corner is the origin).
    pub primary: bool,
    /// A laptop's own screen.
    pub builtin: bool,
}

impl Display {
    /// The name `OutputInfo::output` gives it (and `screen_index_named` takes).
    pub fn name(&self) -> String {
        if self.builtin {
            format!("built-in display {}", self.id)
        } else {
            format!("display {}", self.id)
        }
    }

    /// The screen's top-left corner in its own pixels (see the module's notes).
    pub fn pixel_origin(&self) -> (i32, i32) {
        (
            (self.x * self.scale).round() as i32,
            (self.y * self.scale).round() as i32,
        )
    }
}

/// The screens that show the desktop, the main one first: the active ones, without those mirroring another (a
/// mirror shows the same pictures as the screen it mirrors).
pub fn displays() -> Vec<Display> {
    let mut count = 0u32;
    if unsafe { CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) } != CGError(0) {
        return Vec::new();
    }
    let mut ids = vec![0 as CGDirectDisplayID; count as usize];
    if unsafe { CGGetActiveDisplayList(count, ids.as_mut_ptr(), &mut count) } != CGError(0) {
        return Vec::new();
    }
    ids.truncate(count as usize);
    let mut list: Vec<Display> = ids
        .into_iter()
        .filter(|&id| CGDisplayMirrorsDisplay(id) == 0)
        .filter_map(display)
        .collect();
    // The main screen first (Quartz lists it first already; this keeps it so whatever the order).
    list.sort_by_key(|display| !display.primary);
    list
}

/// One screen's description, if it is there.
pub fn display(id: CGDirectDisplayID) -> Option<Display> {
    let bounds = CGDisplayBounds(id);
    if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
        return None;
    }
    let mode = CGDisplayCopyDisplayMode(id);
    let mode = mode.as_deref();
    let rotation = (CGDisplayRotation(id).round() as i64).rem_euclid(360) as u32;
    // The mode's sizes are the screen unturned; the bounds are turned. Pixels per point from the mode.
    let (mode_points, mode_pixels) = (
        CGDisplayMode::width(mode) as f64,
        CGDisplayMode::pixel_width(mode) as f64,
    );
    let scale = if mode_points > 0.0 && mode_pixels > 0.0 {
        mode_pixels / mode_points
    } else {
        1.0
    };
    // A variable-refresh built-in panel can report zero. Keep that unknown
    // so the stream can follow the compositor on ProMotion displays.
    let refresh = CGDisplayMode::refresh_rate(mode);
    let (mut width, mut height) = (
        (bounds.size.width * scale).round() as u32,
        (bounds.size.height * scale).round() as u32,
    );
    // Captured at another size (set_picture_size): its pixels per point are the pictures'.
    let mut scale = scale;
    if let Some(size) = picture_size(id, (bounds.size.width, bounds.size.height)) {
        (width, height) = size;
        scale = f64::from(size.0) / bounds.size.width;
    }
    Some(Display {
        id,
        width,
        height,
        x: bounds.origin.x,
        y: bounds.origin.y,
        points_width: bounds.size.width,
        points_height: bounds.size.height,
        scale,
        refresh_hz: refresh,
        rotation,
        primary: CGDisplayIsMain(id),
        builtin: CGDisplayIsBuiltin(id),
    })
}

/// The screens captured at another size than their own pixels, by display id: a Super Screen that macOS draws larger
/// than the viewer's size, as it draws a scaled resolution on a 4K monitor ("looks like 2560 x 1440": drawn at
/// 5120 x 2880, shown at 3840 x 2160), is captured at the viewer's size.
static PICTURE_SIZES: Mutex<Vec<(CGDirectDisplayID, (u32, u32))>> = Mutex::new(Vec::new());

/// Display `id` captured at `size` pixels from now on (by the captures opened after), or at its own (None). A size
/// of another shape than the screen's is not taken.
pub fn set_picture_size(id: CGDirectDisplayID, size: Option<(u32, u32)>) {
    if let Ok(mut sizes) = PICTURE_SIZES.lock() {
        sizes.retain(|(display, _)| *display != id);
        if let Some(size) = size.filter(|size| size.0 > 0 && size.1 > 0) {
            sizes.push((id, size));
        }
    }
}

/// The size display `id` is captured at, if another than its own: when it has the shape of `points` (the screen's
/// size in points; a size left from before a change of shape is not used).
fn picture_size(id: CGDirectDisplayID, points: (f64, f64)) -> Option<(u32, u32)> {
    let size = PICTURE_SIZES
        .lock()
        .ok()?
        .iter()
        .find(|(display, _)| *display == id)?
        .1;
    same_shape(size, points).then_some(size)
}

/// Whether a picture of `size` pixels shows a screen of `points` evenly (within a pixel each way).
fn same_shape(size: (u32, u32), points: (f64, f64)) -> bool {
    if points.0 <= 0.0 || points.1 <= 0.0 {
        return false;
    }
    let per_point = f64::from(size.0) / points.0;
    (points.1 * per_point - f64::from(size.1)).abs() <= 1.0
}

/// Counts the screen changes macOS told of (a screen added, removed, moved, mirrored or set to another mode).
static GENERATION: AtomicU64 = AtomicU64::new(0);

type Listener = Box<dyn Fn() + Send + Sync>;

static LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());

/// Quartz's notice of a change: once before it (skipped) and once after, for each screen it touched.
unsafe extern "C-unwind" fn reconfigured(
    _display: CGDirectDisplayID,
    flags: CGDisplayChangeSummaryFlags,
    _user_info: *mut c_void,
) {
    if flags.contains(CGDisplayChangeSummaryFlags::BeginConfigurationFlag) {
        return;
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    // A listener that panics must not unwind into Quartz.
    let _ = std::panic::catch_unwind(|| {
        if let Ok(listeners) = LISTENERS.lock() {
            for listener in listeners.iter() {
                listener();
            }
        }
    });
}

fn register() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| unsafe {
        CGDisplayRegisterReconfigurationCallback(Some(reconfigured), std::ptr::null_mut());
    });
}

/// A number that grows with every screen change macOS tells of. macOS delivers these notices through the program's
/// run loop on the main thread, so they come only while the program's event loop runs (the agent's and viewer's do);
/// capture also checks its own screen's size itself, so it notices a change without them.
pub fn screens_generation() -> u64 {
    register();
    GENERATION.load(Ordering::SeqCst)
}

/// Calls `listener` after each screen change (on the thread macOS tells it on: keep it short, never block).
pub fn on_screens_changed(listener: impl Fn() + Send + Sync + 'static) {
    register();
    if let Ok(mut listeners) = LISTENERS.lock() {
        listeners.push(Box::new(listener));
    }
}

#[cfg(test)]
mod tests {
    use super::same_shape;

    #[test]
    fn a_picture_size_counts_only_for_a_screen_of_its_shape() {
        // A Super Screen asked at 3840 x 2034 and drawn at 150 %: 2560 x 1356 points.
        assert!(same_shape((3840, 2034), (2560.0, 1356.0)));
        // Rounded sizes: within a pixel.
        assert!(same_shape((3840, 2035), (2560.0, 1356.0)));
        // The screen turned or set to another shape: not that size.
        assert!(!same_shape((3840, 2034), (1356.0, 2560.0)));
        assert!(!same_shape((3840, 2034), (2560.0, 1600.0)));
        assert!(!same_shape((3840, 2034), (0.0, 0.0)));
    }
}
