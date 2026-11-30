//! The pointer on macOS, sent apart from the pictures as on Windows and Linux: its shape from the system cursor
//! (`NSCursor.currentSystemCursor`, drawn at the captured screen's scale into B, G, R, A rows, alpha premultiplied: the
//! "colour" kind X11 gives too), and its place in the global display space.
//!
//! Apple marks `currentSystemCursor` deprecated and says it will be nil in a later macOS. Where it is nil, capture
//! draws the pointer into the pictures instead (ScreenCaptureKit's `showsCursor`), and the viewer is told to hide its
//! own (see `Duplicator::take_pointer_visible`).

use std::ffi::c_void;
use std::time::{Duration, Instant};

use objc2_app_kit::NSCursor;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGEvent, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};

use super::runtime;
use crate::PointerShapeRaw;

/// The largest pointer shape sent (the session sends at most 128 x 128): larger cursors (accessibility sizes) are
/// drawn smaller to fit.
const LARGEST: f64 = 128.0;

/// How often the shape is looked at when the system cannot say cheaply that it changed.
const POLL: Duration = Duration::from_millis(50);

/// Whether this macOS still gives the system cursor's shape.
pub(crate) fn system_cursor_available() -> bool {
    #[allow(deprecated)]
    objc2::rc::autoreleasepool(|_| NSCursor::currentSystemCursor().is_some())
}

/// The pointer's place in the global display space, in points (top-left origin; the screens' `x`, `y` and points).
pub fn pointer_position() -> Option<(f64, f64)> {
    let event = CGEvent::new(None)?;
    let at = CGEvent::location(Some(&event));
    Some((at.x, at.y))
}

/// Watches the system cursor's shape for one captured screen.
pub(crate) struct PointerWatch {
    /// Pixels per point of the captured screen: the shape is drawn at it.
    scale: f64,
    /// The window server's cursor counter, where this macOS has it: it changes with every new cursor.
    seed: Option<unsafe extern "C" fn() -> i32>,
    last_seed: Option<i32>,
    last_look: Option<Instant>,
    last_shape: Option<PointerShapeRaw>,
    shape_new: bool,
    visible: Option<bool>,
    visible_new: bool,
}

impl PointerWatch {
    pub(crate) fn new(scale: f64) -> PointerWatch {
        // CGSCurrentCursorSeed: a private function of the window server's client library; looked up, never linked.
        let seed = runtime::symbol(c"CGSCurrentCursorSeed").map(|address| unsafe {
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(address)
        });
        PointerWatch {
            scale: scale.max(1.0),
            seed,
            last_seed: None,
            last_look: None,
            last_shape: None,
            shape_new: false,
            visible: None,
            visible_new: false,
        }
    }

    /// Looks at the cursor when it may have changed (its seed moved, or `POLL` passed without a seed).
    fn look(&mut self) {
        let now = Instant::now();
        if let Some(seed) = self.seed {
            let current = unsafe { seed() };
            if self.last_seed == Some(current) {
                return;
            }
            self.last_seed = Some(current);
        } else if self
            .last_look
            .is_some_and(|last| now.duration_since(last) < POLL)
        {
            return;
        }
        self.last_look = Some(now);
        // The cursor and its image come autoreleased: a pool of this call's own, as capture runs on a thread of its own.
        let scale = self.scale;
        let Some(shape) = objc2::rc::autoreleasepool(|_| system_cursor_shape(scale)) else {
            return;
        };
        let visible = shape
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] != 0);
        if self.visible != Some(visible) {
            self.visible = Some(visible);
            self.visible_new = true;
        }
        if visible && self.last_shape.as_ref() != Some(&shape) {
            self.last_shape = Some(shape);
            self.shape_new = true;
        }
    }

    /// A new shape since it was last taken.
    pub(crate) fn take_shape(&mut self) -> Option<PointerShapeRaw> {
        self.look();
        if !self.shape_new {
            return None;
        }
        self.shape_new = false;
        self.last_shape.clone()
    }

    /// The visibility (a fully transparent cursor is a hidden one), when it changed since it was last taken.
    pub(crate) fn take_visible(&mut self) -> Option<bool> {
        self.look();
        if !self.visible_new {
            return None;
        }
        self.visible_new = false;
        self.visible
    }
}

/// The system cursor drawn at `scale` pixels per point (smaller if that is over `LARGEST`), with its hot spot.
fn system_cursor_shape(scale: f64) -> Option<PointerShapeRaw> {
    #[allow(deprecated)]
    let cursor = NSCursor::currentSystemCursor()?;
    let image = cursor.image();
    let hot_spot = cursor.hotSpot();
    let size = image.size();
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let fit = (LARGEST / (size.width * scale))
        .min(LARGEST / (size.height * scale))
        .min(1.0);
    let scale = scale * fit;
    let width = (size.width * scale).round().max(1.0) as usize;
    let height = (size.height * scale).round().max(1.0) as usize;
    let mut proposed = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    );
    let picture = unsafe { image.CGImageForProposedRect_context_hints(&mut proposed, None, None) }?;
    let mut data = vec![0u8; width * height * 4];
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    // B, G, R, A in memory, alpha premultiplied (32-bit little-endian words, alpha first).
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0;
    let context = unsafe {
        CGBitmapContextCreate(
            data.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            space.as_deref(),
            info,
        )
    }?;
    CGContext::draw_image(
        Some(&context),
        CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width as f64, height as f64),
        ),
        Some(&picture),
    );
    drop(context);
    // The hot spot is measured from the image's top-left corner, in points; the bitmap's first row is its top.
    Some(PointerShapeRaw {
        kind: 2,
        width: width as u32,
        height: height as u32,
        pitch: width as u32 * 4,
        hot_x: (hot_spot.x * scale).round() as i32,
        hot_y: (hot_spot.y * scale).round() as i32,
        data,
    })
}
