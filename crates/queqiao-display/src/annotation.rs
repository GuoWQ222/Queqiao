//! Drawing on the controlled PC's screen (annotation, 2026-11-28, for help sessions): the viewer's pen strokes shown to
//! the person at that PC in a window over the shown screen, on top of everything, that never takes a click, a key or
//! the focus. Screen capture does take it in (no display affinity is set on it, unlike the privacy screen's), so the
//! viewer sees the strokes in the picture as the person there does.
//!
//! The strokes arrive as `protocol::Annotation`, positions 0..=65535 across the screen as the pointer's. What they are
//! (`Strokes`) and how a line is drawn into a picture with smooth edges (`Canvas`) are the same everywhere; the window
//! is each system's: Windows a layered window with per-pixel alpha (below), Linux an X11 window shaped to the strokes
//! (linux/annotation.rs), macOS a transparent window whose layer shows the strokes (mac/annotation.rs). Each window
//! lives on a thread of its own, which the session's loop never waits for: its queue is bounded, and ending it never
//! waits for what is still queued (the security check of 2026-11-28, M-4).
//!
//! What a viewer can make this PC do is bounded too: steps a second (`Pace`), points, strokes and ink kept
//! (`Strokes`). The drawing never covers the session banner (Windows: it lies just below it; X11: the banner's
//! rectangle is cut out of its shape), and on Windows no stroke is fully opaque (M-5).

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use queqiao_core::protocol::{Annotation, MAX_STROKE_WIDTH};

#[cfg(target_os = "linux")]
use crate::linux::annotation as painter;
#[cfg(target_os = "macos")]
use crate::mac::annotation as painter;
#[cfg(windows)]
use windows_painter as painter;

/// Where the drawing goes: the shown screen in desktop pixels (as the agent's injector has it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawingArea {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// The most points kept in all strokes together, and the most strokes: a viewer cannot make this PC hold more (about
/// 200 kB). A hand drawing without a pause reaches 50,000 points after 7 minutes. What comes beyond is not drawn (the
/// viewer clears).
pub const MAX_POINTS: usize = 50_000;
pub const MAX_STROKES: usize = 1_000;
/// The most ink kept: the area all strokes cover, in screens (a stroke across the whole screen with the viewer's pen
/// is about 0.005, at the widest pen 0.09). It bounds the work of drawing them all again (another screen shown).
pub const MAX_INK: f32 = 20.0;

/// Steps taken a second at most, with as many at once (a viewer sends up to 120 points a second, a person a few
/// strokes): points, strokes begun or cleared, and ink (screens; a person drawing fast with the widest pen makes
/// under 1). What comes faster is not drawn: the PC's work for a drawing stays small whatever a viewer sends.
pub const POINTS_A_SECOND: f32 = 240.0;
pub const STROKES_A_SECOND: f32 = 20.0;
pub const INK_A_SECOND: f32 = 2.0;
/// Steps waiting for the window, at most (more: everything is drawn again once it has room).
const QUEUE: usize = 1024;
/// Steps the window takes between two looks at its messages and its picture.
pub(crate) const BATCH: usize = 64;

/// The session banner's window (Windows: its HWND; 0: none), which the drawing lies below.
static BANNER_WINDOW: AtomicUsize = AtomicUsize::new(0);
/// The session banner's rectangle on the screen (X11: left, top, width, height in pixels), cut out of the drawing.
static BANNER_RECT: Mutex<Option<(i32, i32, u32, u32)>> = Mutex::new(None);

/// Where the drawing lies against the session banner, as its window last found (the agent's report says it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerPlace {
    /// Not looked yet.
    Unknown,
    /// The banner above it (Windows), or its rectangle cut out of it (X11).
    Below,
    /// No banner on this screen.
    NoBanner,
    /// Over the banner: it should never be.
    Covering,
}

impl BannerPlace {
    pub(crate) fn code(self) -> u8 {
        self as u8
    }

    pub(crate) fn from_code(code: u8) -> BannerPlace {
        match code {
            1 => BannerPlace::Below,
            2 => BannerPlace::NoBanner,
            3 => BannerPlace::Covering,
            _ => BannerPlace::Unknown,
        }
    }
}

/// The banner's window (Windows), or none since it went.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn set_banner_window(window: Option<usize>) {
    BANNER_WINDOW.store(window.unwrap_or(0), Ordering::Relaxed);
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn banner_window() -> Option<usize> {
    Some(BANNER_WINDOW.load(Ordering::Relaxed)).filter(|&window| window != 0)
}

/// Where the banner is on the screen now (X11: its view tells each frame), or none since it went.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn set_banner_rect(rect: Option<(i32, i32, u32, u32)>) {
    if let Ok(mut banner) = BANNER_RECT.lock() {
        *banner = rect;
    }
}

#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn banner_rect() -> Option<(i32, i32, u32, u32)> {
    BANNER_RECT.lock().ok().and_then(|banner| *banner)
}

/// The ink of a stroke's step (see MAX_INK): its length and round ends times its width, as parts of the screen.
pub(crate) fn ink(from: (u16, u16), to: (u16, u16), width: u8) -> f32 {
    let (dx, dy) = (
        f32::from(from.0) - f32::from(to.0),
        f32::from(from.1) - f32::from(to.1),
    );
    let length = (dx * dx + dy * dy).sqrt() / 65535.0;
    let thick = f32::from(width) / 1080.0;
    (length + thick) * thick
}

/// A level that fills at `rate` a second up to `most`, and that steps take from.
#[derive(Clone, Copy, Debug)]
struct Bucket {
    level: f32,
    rate: f32,
    most: f32,
    at: Option<Instant>,
}

impl Bucket {
    fn new(rate: f32, most: f32) -> Bucket {
        Bucket {
            level: most,
            rate,
            most,
            at: None,
        }
    }

    fn fill(&mut self, now: Instant) {
        if let Some(at) = self.at {
            let seconds = now.saturating_duration_since(at).as_secs_f32();
            self.level = (self.level + seconds * self.rate).min(self.most);
        }
        self.at = Some(now);
    }

    /// Takes `amount` if there is that much.
    fn take(&mut self, now: Instant, amount: f32) -> bool {
        self.fill(now);
        let enough = self.level >= amount;
        if enough {
            self.level -= amount;
        }
        enough
    }
}

/// How fast a viewer's steps are taken (see POINTS_A_SECOND).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pace {
    points: Bucket,
    strokes: Bucket,
    ink: Bucket,
}

impl Default for Pace {
    fn default() -> Self {
        Pace {
            points: Bucket::new(POINTS_A_SECOND, POINTS_A_SECOND),
            strokes: Bucket::new(STROKES_A_SECOND, STROKES_A_SECOND),
            ink: Bucket::new(INK_A_SECOND, 2.0 * INK_A_SECOND),
        }
    }
}

impl Pace {
    /// Whether this step is taken now (On, End and Off always are).
    pub(crate) fn allows(&mut self, annotation: Annotation, now: Instant) -> bool {
        match annotation {
            Annotation::Point { .. } => {
                self.ink.fill(now);
                self.ink.level > 0.0 && self.points.take(now, 1.0)
            }
            Annotation::Begin { .. } | Annotation::Clear => self.strokes.take(now, 1.0),
            Annotation::On | Annotation::End | Annotation::Off => true,
        }
    }

    /// The ink of a step taken (it may leave the level below nothing: then points wait until it fills again).
    pub(crate) fn spend(&mut self, ink: f32) {
        self.ink.level -= ink;
    }
}

/// One stroke as it came: its colour (0xRRGGBB), its width (pixels of a 1080-line screen) and its points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stroke {
    pub(crate) colour: u32,
    pub(crate) width: u8,
    pub(crate) points: Vec<(u16, u16)>,
}

/// What a step of drawing changes on the screen, for the window to draw only that.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    /// A stroke's first point: a dot.
    Dot {
        at: (u16, u16),
        colour: u32,
        width: u8,
    },
    /// A stroke goes on from one point to the next.
    Line {
        from: (u16, u16),
        to: (u16, u16),
        colour: u32,
        width: u8,
    },
    Clear,
    /// Everything drawn again into `area` (the shown screen moved or changed its size).
    Redraw {
        area: DrawingArea,
        strokes: Vec<Stroke>,
    },
    /// The window goes and its thread ends.
    Quit,
}

/// The strokes drawn so far, and the one being drawn.
#[derive(Default)]
pub(crate) struct Strokes {
    pub(crate) list: Vec<Stroke>,
    /// The last stroke is still being drawn (it began and has not ended).
    open: bool,
    points: usize,
    /// The ink of all strokes (see MAX_INK).
    ink: f32,
}

impl Strokes {
    /// Takes one step; what it changes on the screen (`On` and `End` change nothing; `Off` takes everything away).
    pub(crate) fn apply(&mut self, annotation: Annotation) -> Option<Op> {
        match annotation {
            Annotation::On | Annotation::End => {
                self.open = false;
                None
            }
            Annotation::Begin { colour, width } => {
                self.open = self.list.len() < MAX_STROKES;
                if self.open {
                    self.list.push(Stroke {
                        colour: colour & 0xFF_FFFF,
                        width: width.clamp(1, MAX_STROKE_WIDTH),
                        points: Vec::new(),
                    });
                }
                None
            }
            Annotation::Point { x, y } => {
                if !self.open || self.points >= MAX_POINTS {
                    return None;
                }
                let stroke = self.list.last_mut()?;
                let previous = stroke.points.last().copied();
                if previous == Some((x, y)) {
                    return None;
                }
                let ink = ink(previous.unwrap_or((x, y)), (x, y), stroke.width);
                if self.ink + ink > MAX_INK {
                    return None;
                }
                self.ink += ink;
                stroke.points.push((x, y));
                self.points += 1;
                let (colour, width) = (stroke.colour, stroke.width);
                Some(match previous {
                    None => Op::Dot {
                        at: (x, y),
                        colour,
                        width,
                    },
                    Some(from) => Op::Line {
                        from,
                        to: (x, y),
                        colour,
                        width,
                    },
                })
            }
            Annotation::Clear | Annotation::Off => {
                self.list.clear();
                self.open = false;
                self.points = 0;
                self.ink = 0.0;
                Some(Op::Clear)
            }
        }
    }

    /// The strokes with at least one point (what the person there sees).
    pub(crate) fn shown(&self) -> usize {
        self.list
            .iter()
            .filter(|stroke| !stroke.points.is_empty())
            .count()
    }
}

/// The pixel a protocol position stands for on a screen `size` pixels wide (or high), as the agent's injector maps
/// the pointer (so a stroke lies where the pointer would be).
pub(crate) fn pixel_index(value: u16, size: u32) -> i32 {
    (i64::from(size.saturating_sub(1)) * i64::from(value) / 65535) as i32
}

/// [`pixel_index`]'s pixel at its centre (Windows draws there; X11 draws on whole pixels).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn pixel(value: u16, size: u32) -> f32 {
    pixel_index(value, size) as f32 + 0.5
}

/// A stroke's width in this screen's pixels: given for a 1080-line screen, scaled to the short side of this one.
pub(crate) fn screen_width(width: u8, area: DrawingArea) -> f32 {
    let short = area.width.min(area.height).max(1) as f32;
    (f32::from(width) * short / 1080.0).max(1.0)
}

/// The drawing over the shown screen: a window of this system's (see the module's notes), with the strokes so far.
/// Dropped, the window goes.
pub struct DrawingOverlay {
    strokes: Strokes,
    area: DrawingArea,
    painter: painter::Painter,
    pace: Pace,
    /// Steps not taken (faster than `Pace` allows).
    dropped: u32,
    /// The window's queue was full: everything is drawn again once it has room (instead of the steps lost).
    behind: bool,
}

impl DrawingOverlay {
    /// The window over `area` (empty: nothing shows yet). Fails where the window cannot be made (no X server, no
    /// SHAPE extension, Windows refusing it): the reason, to tell the viewer.
    pub fn show(area: DrawingArea) -> Result<DrawingOverlay, String> {
        if area.width == 0 || area.height == 0 {
            return Err("the screen has no size".into());
        }
        Ok(DrawingOverlay {
            strokes: Strokes::default(),
            area,
            painter: painter::Painter::start(area, QUEUE)?,
            pace: Pace::default(),
            dropped: 0,
            behind: false,
        })
    }

    /// One step of the viewer's drawing (not taken when it comes faster than `Pace` allows).
    pub fn apply(&mut self, annotation: Annotation) {
        if !self.pace.allows(annotation, Instant::now()) {
            self.dropped += 1;
            return;
        }
        if let Some(op) = self.strokes.apply(annotation) {
            if let Op::Dot { at, width, .. } = op {
                self.pace.spend(ink(at, at, width));
            } else if let Op::Line {
                from, to, width, ..
            } = op
            {
                self.pace.spend(ink(from, to, width));
            }
            self.send(op);
        }
    }

    /// Steps not taken so far (they came faster than a person draws).
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// Where the window lies against the session banner, as it last found.
    pub fn banner_place(&self) -> BannerPlace {
        self.painter.banner_place()
    }

    fn send(&mut self, op: Op) {
        if self.behind {
            self.catch_up();
        } else if !self.painter.send(op) {
            self.behind = true;
        }
    }

    /// After the window's queue was full: everything drawn again, once it has room (each pass of the session).
    pub fn catch_up(&mut self) {
        if self.behind {
            self.behind = !self.painter.send(Op::Redraw {
                area: self.area,
                strokes: self.strokes.list.clone(),
            });
        }
    }

    /// The strokes shown now.
    pub fn strokes(&self) -> usize {
        self.strokes.shown()
    }

    /// The area it covers.
    pub fn area(&self) -> DrawingArea {
        self.area
    }

    /// Over `area` from now on (the shown screen changed, or its resolution did): the strokes drawn again there, at the
    /// same places relative to the screen.
    pub fn move_to(&mut self, area: DrawingArea) {
        if area == self.area || area.width == 0 || area.height == 0 {
            return;
        }
        self.area = area;
        self.behind = true;
        self.catch_up();
    }
}

/// A picture to draw strokes into: premultiplied BGRA pixels (0xAARRGGBB), rows top-down, fully transparent where
/// nothing is drawn (Windows' layered window shows it as it is; the X server draws Linux's strokes itself).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Canvas<'a> {
    pub(crate) pixels: &'a mut [u32],
    pub(crate) width: usize,
    pub(crate) height: usize,
}

/// A rectangle of pixels changed: left and top in it, right and bottom just outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Dirty {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

// macOS draws the whole picture each time (Core Animation composes it): the rectangles are Windows' and X11's.
#[cfg_attr(target_os = "macos", allow(dead_code))]
impl Dirty {
    pub(crate) fn union(self, other: Option<Dirty>) -> Dirty {
        match other {
            None => self,
            Some(other) => Dirty {
                left: self.left.min(other.left),
                top: self.top.min(other.top),
                right: self.right.max(other.right),
                bottom: self.bottom.max(other.bottom),
            },
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Canvas<'_> {
    /// Everything transparent again.
    pub(crate) fn clear(&mut self) {
        self.pixels.fill(0);
    }

    /// A line with round ends from `from` to `to` (pixel positions; the same twice: a dot), `width` pixels thick, in
    /// `colour` (0xRRGGBB, at most MAX_ALPHA opaque), its edges smoothed (each pixel covered by how far its centre is
    /// inside). Only the pixels near the line are visited (a row's stretch of it), so a long wide line costs its own
    /// pixels, not its whole rectangle's. What it changed, if anything.
    pub(crate) fn line(
        &mut self,
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        colour: u32,
    ) -> Option<Dirty> {
        let pen = Pen::new(from, to, width, colour);
        let (left, top, right, bottom) = pen.bounds(self.width, self.height)?;
        for y in top..bottom {
            let Some((low, high)) = row_span(y as f32 + 0.5, from, to, pen.reach) else {
                continue;
            };
            // Pixel centres x + 0.5 within the stretch, a pixel more each side for rounding.
            let first = ((low - 0.5).floor() - 1.0).max(left as f32) as usize;
            let last = ((high - 0.5).ceil() + 2.0).clamp(left as f32, right as f32) as usize;
            for x in first.max(left)..last.min(right) {
                pen.paint(self, x, y);
            }
        }
        Some(Dirty {
            left: left as i32,
            top: top as i32,
            right: right as i32,
            bottom: bottom as i32,
        })
    }
}

/// How opaque a stroke is at most (75 %): what lies under it always shows through, so a drawing can never hide a
/// window or a button entirely and show another in its place (the security check of 2026-11-28, M-5). Strokes over
/// strokes are no more opaque than one.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const MAX_ALPHA: u32 = 191;

/// One line's pen: where it goes, how thick, its colour.
#[cfg_attr(not(windows), allow(dead_code))]
struct Pen {
    from: (f32, f32),
    to: (f32, f32),
    radius: f32,
    /// How far from the line a pixel's centre can be and still be touched (its smoothed edge), and a margin.
    reach: f32,
    length: f32,
    rgb: (u32, u32, u32),
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Pen {
    fn new(from: (f32, f32), to: (f32, f32), width: f32, colour: u32) -> Pen {
        let radius = width / 2.0;
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        Pen {
            from,
            to,
            radius,
            reach: radius + 1.0,
            length: dx * dx + dy * dy,
            rgb: ((colour >> 16) & 0xFF, (colour >> 8) & 0xFF, colour & 0xFF),
        }
    }

    /// The rectangle of pixels the line can touch, within a picture of this size (None: none of it).
    fn bounds(&self, width: usize, height: usize) -> Option<(usize, usize, usize, usize)> {
        let clip = |value: f32, size: usize| (value.max(0.0) as usize).min(size);
        let (from, to, reach) = (self.from, self.to, self.reach);
        let left = clip((from.0.min(to.0) - reach).floor(), width);
        let right = clip((from.0.max(to.0) + reach).ceil(), width);
        let top = clip((from.1.min(to.1) - reach).floor(), height);
        let bottom = clip((from.1.max(to.1) + reach).ceil(), height);
        (left < right && top < bottom).then_some((left, top, right, bottom))
    }

    /// Pixel (x, y) with the pen over it, as much as the pen covers it.
    fn paint(&self, canvas: &mut Canvas<'_>, x: usize, y: usize) {
        let (from, to) = (self.from, self.to);
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        // The nearest point of the line, and how much of this pixel the pen covers.
        let along = if self.length > 0.0 {
            (((px - from.0) * dx + (py - from.1) * dy) / self.length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (nx, ny) = (from.0 + along * dx - px, from.1 + along * dy - py);
        let coverage = (self.radius + 0.5 - (nx * nx + ny * ny).sqrt()).clamp(0.0, 1.0);
        if coverage <= 0.0 {
            return;
        }
        // The pen over what is there (premultiplied: each channel times the alpha already).
        let alpha = (coverage * MAX_ALPHA as f32).round() as u32;
        let pixel = &mut canvas.pixels[y * canvas.width + x];
        let keep = 255 - alpha;
        let mix = |source: u32, shift: u32| {
            let below = (*pixel >> shift) & 0xFF;
            (source * alpha + below * keep + 127) / 255
        };
        let (red, green, blue) = self.rgb;
        let mut out = [mix(255, 24), mix(red, 16), mix(green, 8), mix(blue, 0)];
        // Over another stroke: as opaque as one at most (each channel scaled alike, so it stays premultiplied).
        if out[0] > MAX_ALPHA {
            let total = out[0];
            for channel in &mut out {
                *channel = (*channel * MAX_ALPHA + total / 2) / total;
            }
        }
        *pixel = (out[0] << 24) | (out[1] << 16) | (out[2] << 8) | out[3];
    }
}

/// Where the row of pixel centres at `py` crosses a line from `from` to `to` with round ends, widened to `reach`
/// around it: its leftmost and rightmost x (the shape is convex: one stretch). None where it does not.
#[cfg_attr(not(windows), allow(dead_code))]
fn row_span(py: f32, from: (f32, f32), to: (f32, f32), reach: f32) -> Option<(f32, f32)> {
    let mut span: Option<(f32, f32)> = None;
    let mut add = |low: f32, high: f32| {
        if low <= high {
            span = Some(span.map_or((low, high), |(a, b)| (a.min(low), b.max(high))));
        }
    };
    // The round ends.
    for (cx, cy) in [from, to] {
        let rest = reach * reach - (py - cy) * (py - cy);
        if rest >= 0.0 {
            let half = rest.sqrt();
            add(cx - half, cx + half);
        }
    }
    // The band between them: within `reach` across the line, and between its ends along it.
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = (dx * dx + dy * dy).sqrt();
    if length > 0.0 {
        let ry = py - from.1;
        let (mut low, mut high) = (f32::NEG_INFINITY, f32::INFINITY);
        let mut inside = true;
        // Across: |(x - from.x) * dy - ry * dx| <= reach * length.
        if dy != 0.0 {
            let (a, b) = (
                from.0 + (ry * dx - reach * length) / dy,
                from.0 + (ry * dx + reach * length) / dy,
            );
            (low, high) = (low.max(a.min(b)), high.min(a.max(b)));
        } else {
            inside &= (ry * dx).abs() <= reach * length;
        }
        // Along: 0 <= (x - from.x) * dx + ry * dy <= length².
        if dx != 0.0 {
            let (a, b) = (
                from.0 - ry * dy / dx,
                from.0 + (length * length - ry * dy) / dx,
            );
            (low, high) = (low.max(a.min(b)), high.min(a.max(b)));
        } else {
            inside &= (0.0..=length * length).contains(&(ry * dy));
        }
        if inside && low.is_finite() && high.is_finite() {
            add(low, high);
        }
    }
    span
}

/// Windows: a layered window (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)
/// over the shown screen, its picture a 32-bit bitmap with per-pixel alpha that `Canvas` draws into, put on the screen
/// with UpdateLayeredWindowIndirect (only the changed rectangle, at most 60 times a second). Transparent to input and
/// never activated, so the person's (and the viewer's) clicks and keys reach the programs underneath.
#[cfg(windows)]
mod windows_painter {
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
    use std::sync::{Arc, Once};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush,
        HBITMAP, HDC, HGDIOBJ, SelectObject,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, w};

    use super::{
        BATCH, BannerPlace, Canvas, Dirty, DrawingArea, Op, banner_window, pixel, screen_width,
    };

    const CLASS: PCWSTR = w!("QueqiaoDrawing");
    static REGISTER: Once = Once::new();
    /// At most this often on the screen (strokes come up to 120 points a second).
    const FRAME: Duration = Duration::from_millis(16);
    /// Put back on top of other topmost windows this often (one shown later goes above it).
    const RAISE: Duration = Duration::from_secs(1);

    /// The window's thread: the steps go to it (at most `queue` waiting), it draws them.
    pub(crate) struct Painter {
        steps: SyncSender<Op>,
        quit: Arc<AtomicBool>,
        place: Arc<AtomicU8>,
    }

    impl Painter {
        pub(crate) fn start(area: DrawingArea, queue: usize) -> Result<Painter, String> {
            let (steps, inbox) = mpsc::sync_channel(queue);
            let quit = Arc::new(AtomicBool::new(false));
            let place = Arc::new(AtomicU8::new(BannerPlace::Unknown.code()));
            let (ready, made) = mpsc::sync_channel(1);
            let stop = quit.clone();
            let found = place.clone();
            let thread = std::thread::Builder::new()
                .name("queqiao-drawing".into())
                .spawn(move || match Surface::new(area, found) {
                    Ok(mut surface) => {
                        let _ = ready.send(Ok(()));
                        surface.run(&inbox, &stop);
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                })
                .map_err(|error| format!("the drawing's thread: {error}"))?;
            match made.recv() {
                Ok(Ok(())) => Ok(Painter { steps, quit, place }),
                Ok(Err(error)) => {
                    let _ = thread.join();
                    Err(error)
                }
                Err(_) => Err("the drawing's thread ended".into()),
            }
        }

        /// False when the queue is full (the step is not taken).
        pub(crate) fn send(&self, op: Op) -> bool {
            self.steps.try_send(op).is_ok()
        }

        pub(crate) fn banner_place(&self) -> BannerPlace {
            BannerPlace::from_code(self.place.load(Ordering::Relaxed))
        }
    }

    impl Drop for Painter {
        /// The thread takes its window down and ends by itself, within a step; never waited for, so nothing queued
        /// can hold the session (the security check of 2026-11-28, M-4).
        fn drop(&mut self) {
            self.quit.store(true, Ordering::Relaxed);
            let _ = self.steps.try_send(Op::Quit);
        }
    }

    /// The window and its picture (a DIB section selected into a memory DC).
    struct Surface {
        hwnd: HWND,
        memory: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u32,
        area: DrawingArea,
        /// What changed since the window last showed it; the whole of it after a move (None: nothing).
        dirty: Option<Dirty>,
        whole: bool,
        /// Where it lies against the banner, found after each raise (BannerPlace's code).
        place: Arc<AtomicU8>,
    }

    impl Surface {
        fn new(area: DrawingArea, place: Arc<AtomicU8>) -> Result<Surface, String> {
            // Physical pixels on this thread, whatever the program's DPI setting: the window must cover the screen
            // exactly, and the positions are the screen's pixels.
            let _ =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let instance = unsafe { GetModuleHandleW(None) }.map_err(|error| error.message())?;
            REGISTER.call_once(|| unsafe {
                let class = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(drawing_proc),
                    hInstance: instance.into(),
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                RegisterClassExW(&class);
            });
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_TOPMOST
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE,
                    CLASS,
                    w!("Queqiao drawing"),
                    WS_POPUP,
                    area.left,
                    area.top,
                    area.width as i32,
                    area.height as i32,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
            }
            .map_err(|error| error.message())?;
            let mut surface = Surface {
                hwnd,
                memory: HDC::default(),
                bitmap: HBITMAP::default(),
                old: HGDIOBJ::default(),
                bits: std::ptr::null_mut(),
                area,
                dirty: None,
                whole: true,
                place,
            };
            surface.allocate(area)?;
            // Shown (all transparent) without being activated; never hidden from capture.
            surface.present();
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            surface.raise();
            Ok(surface)
        }

        /// Above other windows, but just below the session banner when there is one: the drawing never covers it (the
        /// security check of 2026-11-28, M-5).
        fn raise(&self) {
            let banner = banner_window()
                .map(|banner| HWND(banner as *mut _))
                .filter(|&banner| unsafe { IsWindow(Some(banner)).as_bool() });
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(banner.unwrap_or(HWND_TOPMOST)),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                )
            };
            // Found again: down the window order from the banner, this window comes after it.
            let place = match banner {
                None => BannerPlace::NoBanner,
                Some(banner) => {
                    let mut current = banner;
                    let mut below = false;
                    for _ in 0..100_000 {
                        match unsafe { GetWindow(current, GW_HWNDNEXT) } {
                            Ok(next) if !next.is_invalid() => {
                                if next == self.hwnd {
                                    below = true;
                                    break;
                                }
                                current = next;
                            }
                            _ => break,
                        }
                    }
                    if below {
                        BannerPlace::Below
                    } else {
                        BannerPlace::Covering
                    }
                }
            };
            self.place.store(place.code(), Ordering::Relaxed);
        }

        /// A transparent picture of `area`'s size; the old one is freed once it exists (failing, the old one stays, so
        /// the pixels are never missing: the security check of 2026-11-28, C-4).
        fn allocate(&mut self, area: DrawingArea) -> Result<(), String> {
            let memory = unsafe { CreateCompatibleDC(None) };
            if memory.is_invalid() {
                return Err("no memory DC for the drawing".into());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: area.width as i32,
                    biHeight: -(area.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = match unsafe {
                CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            } {
                Ok(bitmap) if !bits.is_null() => bitmap,
                Ok(bitmap) => {
                    let _ = unsafe { DeleteObject(bitmap.into()) };
                    let _ = unsafe { DeleteDC(memory) };
                    return Err("the drawing's picture has no pixels".into());
                }
                Err(error) => {
                    let _ = unsafe { DeleteDC(memory) };
                    return Err(error.message());
                }
            };
            self.free_picture();
            self.old = unsafe { SelectObject(memory, bitmap.into()) };
            (self.memory, self.bitmap, self.bits) = (memory, bitmap, bits.cast());
            self.area = area;
            // A new DIB section is all zero: transparent.
            self.whole = true;
            Ok(())
        }

        fn free_picture(&mut self) {
            if !self.memory.is_invalid() {
                unsafe {
                    SelectObject(self.memory, self.old);
                    let _ = DeleteObject(self.bitmap.into());
                    let _ = DeleteDC(self.memory);
                }
            }
            (self.memory, self.bits) = (HDC::default(), std::ptr::null_mut());
        }

        fn canvas(&mut self) -> Canvas<'_> {
            let (width, height) = (self.area.width as usize, self.area.height as usize);
            Canvas {
                // The DIB section's pixels: this thread alone writes them, GDI does not draw into it.
                pixels: unsafe { std::slice::from_raw_parts_mut(self.bits, width * height) },
                width,
                height,
            }
        }

        fn apply(&mut self, op: Op, quit: &AtomicBool) {
            if self.bits.is_null() {
                return;
            }
            let area = self.area;
            let at = |(x, y): (u16, u16)| (pixel(x, area.width), pixel(y, area.height));
            let changed = match op {
                Op::Dot {
                    at: p,
                    colour,
                    width,
                } => self
                    .canvas()
                    .line(at(p), at(p), screen_width(width, area), colour),
                Op::Line {
                    from,
                    to,
                    colour,
                    width,
                } => self
                    .canvas()
                    .line(at(from), at(to), screen_width(width, area), colour),
                Op::Clear => {
                    self.canvas().clear();
                    self.whole = true;
                    None
                }
                Op::Redraw { area, strokes } => {
                    if area != self.area {
                        if self.allocate(area).is_err() {
                            return;
                        }
                        let _ = unsafe {
                            SetWindowPos(
                                self.hwnd,
                                None,
                                area.left,
                                area.top,
                                area.width as i32,
                                area.height as i32,
                                SWP_NOACTIVATE | SWP_NOZORDER,
                            )
                        };
                        self.raise();
                    }
                    self.canvas().clear();
                    let at = |(x, y): (u16, u16)| (pixel(x, area.width), pixel(y, area.height));
                    for stroke in strokes {
                        if quit.load(Ordering::Relaxed) {
                            return;
                        }
                        let width = screen_width(stroke.width, area);
                        let mut previous = None;
                        for point in stroke.points {
                            let from = previous.unwrap_or(point);
                            self.canvas()
                                .line(at(from), at(point), width, stroke.colour);
                            previous = Some(point);
                        }
                    }
                    self.whole = true;
                    None
                }
                Op::Quit => None,
            };
            if let Some(changed) = changed {
                self.dirty = Some(changed.union(self.dirty));
            }
        }

        /// The picture on the screen: the changed rectangle (all of it after a clear or a move).
        fn present(&mut self) {
            let dirty = self.dirty.take();
            let whole = std::mem::take(&mut self.whole);
            if !whole && dirty.is_none() {
                return;
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let position = POINT {
                x: self.area.left,
                y: self.area.top,
            };
            let size = SIZE {
                cx: self.area.width as i32,
                cy: self.area.height as i32,
            };
            let source = POINT::default();
            let rect = dirty.map(|dirty| RECT {
                left: dirty.left,
                top: dirty.top,
                right: dirty.right,
                bottom: dirty.bottom,
            });
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: HDC::default(),
                pptDst: &position,
                psize: &size,
                hdcSrc: self.memory,
                pptSrc: &source,
                crKey: COLORREF(0),
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: match (&rect, whole) {
                    (Some(rect), false) => rect as *const RECT,
                    _ => std::ptr::null(),
                },
            };
            unsafe {
                // The pixels written by hand reach GDI first.
                let _ = GdiFlush();
                let _ = UpdateLayeredWindowIndirect(self.hwnd, &info);
            }
        }

        fn run(&mut self, inbox: &Receiver<Op>, quit: &AtomicBool) {
            let (mut shown_at, mut raised_at) = (Instant::now(), Instant::now());
            'thread: loop {
                if quit.load(Ordering::Relaxed) {
                    break 'thread;
                }
                // The window's own messages (it has few: it takes no input).
                let mut message = MSG::default();
                while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                let pending = self.dirty.is_some() || self.whole;
                let wait = if pending {
                    FRAME.saturating_sub(shown_at.elapsed())
                } else {
                    Duration::from_millis(50)
                };
                match inbox.recv_timeout(wait) {
                    Ok(Op::Quit) | Err(RecvTimeoutError::Disconnected) => break 'thread,
                    Ok(op) => {
                        self.apply(op, quit);
                        // What came meanwhile (a batch at most, so the window still shows and takes its messages),
                        // then one picture for it all.
                        for _ in 1..BATCH {
                            if quit.load(Ordering::Relaxed) {
                                break 'thread;
                            }
                            match inbox.try_recv() {
                                Ok(Op::Quit) => break 'thread,
                                Ok(op) => self.apply(op, quit),
                                Err(_) => break,
                            }
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                }
                if (self.dirty.is_some() || self.whole) && shown_at.elapsed() >= FRAME {
                    self.present();
                    shown_at = Instant::now();
                }
                if raised_at.elapsed() >= RAISE {
                    self.raise();
                    raised_at = Instant::now();
                }
            }
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.hwnd) };
            self.free_picture();
        }
    }

    extern "system" fn drawing_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            // Never takes the focus or a click.
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strokes_draw_dots_then_lines_and_clear() {
        let mut strokes = Strokes::default();
        assert_eq!(strokes.apply(Annotation::On), None);
        // A point before any stroke began draws nothing.
        assert_eq!(strokes.apply(Annotation::Point { x: 1, y: 1 }), None);
        assert_eq!(
            strokes.apply(Annotation::Begin {
                colour: 0xFF_00FF,
                width: 6
            }),
            None
        );
        assert_eq!(strokes.shown(), 0);
        assert_eq!(
            strokes.apply(Annotation::Point { x: 10, y: 20 }),
            Some(Op::Dot {
                at: (10, 20),
                colour: 0xFF_00FF,
                width: 6
            })
        );
        // The same point again changes nothing.
        assert_eq!(strokes.apply(Annotation::Point { x: 10, y: 20 }), None);
        assert_eq!(
            strokes.apply(Annotation::Point { x: 30, y: 40 }),
            Some(Op::Line {
                from: (10, 20),
                to: (30, 40),
                colour: 0xFF_00FF,
                width: 6
            })
        );
        assert_eq!(strokes.apply(Annotation::End), None);
        // After its end a stroke takes no more points.
        assert_eq!(strokes.apply(Annotation::Point { x: 50, y: 60 }), None);
        assert_eq!(strokes.shown(), 1);
        // A stroke that never got a point is not counted.
        strokes.apply(Annotation::Begin {
            colour: 0,
            width: 3,
        });
        strokes.apply(Annotation::End);
        assert_eq!(strokes.shown(), 1);
        assert_eq!(strokes.apply(Annotation::Clear), Some(Op::Clear));
        assert_eq!(strokes.shown(), 0);
    }

    #[test]
    fn a_viewer_cannot_make_this_pc_keep_more_than_the_most() {
        let mut strokes = Strokes::default();
        strokes.apply(Annotation::Begin {
            colour: 0,
            width: 1,
        });
        let mut drawn = 0;
        for i in 0..(MAX_POINTS + 10) {
            let x = (i % 60_000) as u16;
            let y = (i / 60_000) as u16;
            drawn += usize::from(strokes.apply(Annotation::Point { x, y }).is_some());
        }
        assert_eq!(drawn, MAX_POINTS);
        let mut strokes = Strokes::default();
        for _ in 0..(MAX_STROKES + 5) {
            strokes.apply(Annotation::Begin {
                colour: 0,
                width: 1,
            });
            strokes.apply(Annotation::Point { x: 1, y: 1 });
        }
        assert_eq!(strokes.shown(), MAX_STROKES);
    }

    #[test]
    fn positions_map_as_the_pointers_do() {
        assert_eq!(pixel(0, 1920), 0.5);
        assert_eq!(pixel(65535, 1920), 1919.5);
        // 1919 * 32768 / 65535 = 959.5, rounded down as the injector does.
        assert_eq!(pixel(32768, 1920), 959.5);
        let screen = |width, height| DrawingArea {
            left: 0,
            top: 0,
            width,
            height,
        };
        // A stroke looks as thick on any screen: twice the pixels on a 2160-line one.
        assert_eq!(screen_width(5, screen(1920, 1080)), 5.0);
        assert_eq!(screen_width(5, screen(3840, 2160)), 10.0);
        assert_eq!(screen_width(1, screen(640, 360)), 1.0);
    }

    #[test]
    fn a_line_is_three_quarters_opaque_inside_smooth_at_its_edges_and_transparent_elsewhere() {
        let (width, height) = (40, 20);
        let mut pixels = vec![0u32; width * height];
        let mut canvas = Canvas {
            pixels: &mut pixels,
            width,
            height,
        };
        let dirty = canvas
            .line((5.5, 10.5), (30.5, 10.5), 6.0, 0xFF_0000)
            .unwrap();
        // Its rectangle holds it, within the picture.
        assert!(dirty.left <= 2 && dirty.right >= 34 && dirty.top <= 7 && dirty.bottom >= 14);
        assert!(dirty.left >= 0 && dirty.right <= 40 && dirty.top >= 0 && dirty.bottom <= 20);
        let at = |x: usize, y: usize| pixels[y * width + x];
        // On the line: red at MAX_ALPHA (premultiplied BGRA), what is below showing through.
        assert_eq!(at(15, 10), 0xBFBF_0000);
        assert_eq!(at(15, 8), 0xBFBF_0000);
        // Its round end reaches past the end point, not much further.
        assert_eq!(at(32, 10), 0xBFBF_0000);
        assert_eq!(at(36, 10), 0);
        // Far off: untouched.
        assert_eq!(at(15, 1), 0);
        assert_eq!(at(0, 0), 0);
        // At the edge: partly covered, premultiplied (no channel above the alpha).
        let edge = at(15, 13);
        let alpha = edge >> 24;
        assert!(alpha > 0 && alpha < 255, "{edge:#x}");
        assert!(
            (edge >> 16) & 0xFF <= alpha && edge & 0xFFFF == 0,
            "{edge:#x}"
        );
        // A dot is a round spot; a line off the picture changes nothing; clearing empties it.
        let mut pixels = vec![0u32; width * height];
        let mut canvas = Canvas {
            pixels: &mut pixels,
            width,
            height,
        };
        assert!(
            canvas
                .line((10.5, 10.5), (10.5, 10.5), 4.0, 0x00_FF00)
                .is_some()
        );
        assert_eq!(
            canvas.line((-50.0, -50.0), (-40.0, -45.0), 4.0, 0x00_FF00),
            None
        );
        canvas.clear();
        assert!(pixels.iter().all(|&pixel| pixel == 0));
    }

    #[test]
    fn a_line_over_another_colour_mostly_covers_it_and_is_no_more_opaque() {
        let (width, height) = (20, 20);
        let mut pixels = vec![0u32; width * height];
        let mut canvas = Canvas {
            pixels: &mut pixels,
            width,
            height,
        };
        canvas.line((2.5, 10.5), (17.5, 10.5), 8.0, 0x00_00FF);
        canvas.line((10.5, 2.5), (10.5, 17.5), 8.0, 0xFF_FF00);
        let crossing = pixels[10 * width + 10];
        let channel = |shift: u32| (crossing >> shift) & 0xFF;
        // The yellow on top, the blue below still showing a little; as opaque as one stroke.
        assert_eq!(channel(24), MAX_ALPHA, "{crossing:#x}");
        assert!(
            channel(16) == channel(8) && channel(8) > channel(0) && channel(0) > 0,
            "{crossing:#x}"
        );
        assert_eq!(pixels[10 * width + 3], 0xBF00_00BF);
    }

    /// The overlay's line visits only the pixels near it, and paints exactly what visiting its whole rectangle does
    /// (the security check of 2026-11-28, M-4: a long wide line cost its whole rectangle before).
    #[test]
    fn a_line_near_its_pixels_paints_what_its_whole_rectangle_does() {
        fn whole_rectangle(
            canvas: &mut Canvas<'_>,
            from: (f32, f32),
            to: (f32, f32),
            width: f32,
            colour: u32,
        ) {
            let pen = Pen::new(from, to, width, colour);
            if let Some((left, top, right, bottom)) = pen.bounds(canvas.width, canvas.height) {
                for y in top..bottom {
                    for x in left..right {
                        pen.paint(canvas, x, y);
                    }
                }
            }
        }
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (width, height) = (97, 61);
        let (mut fast, mut slow) = (vec![0u32; width * height], vec![0u32; width * height]);
        for round in 0..600 {
            let mut position =
                |size: usize| (next() % (size as u64 * 3)) as f32 / 2.0 - size as f32 / 2.0;
            let from = (position(width), position(height));
            // Dots, level and upright lines among the others.
            let to = match round % 5 {
                0 => from,
                1 => (position(width), from.1),
                2 => (from.0, position(height)),
                _ => (position(width), position(height)),
            };
            let thick = 1.0 + (next() % 400) as f32 / 10.0;
            let colour = (next() & 0xFF_FFFF) as u32;
            Canvas {
                pixels: &mut fast,
                width,
                height,
            }
            .line(from, to, thick, colour);
            whole_rectangle(
                &mut Canvas {
                    pixels: &mut slow,
                    width,
                    height,
                },
                from,
                to,
                thick,
                colour,
            );
            assert!(
                fast == slow,
                "round {round}: {from:?} -> {to:?}, {thick} wide"
            );
        }
        // Many strokes over each other: never more opaque than one, always premultiplied.
        for &pixel in &fast {
            let alpha = pixel >> 24;
            assert!(alpha <= MAX_ALPHA, "{pixel:#x}");
            assert!(
                [16, 8, 0]
                    .iter()
                    .all(|shift| (pixel >> shift) & 0xFF <= alpha),
                "{pixel:#x}"
            );
        }
        assert!(fast.iter().any(|&pixel| pixel >> 24 == MAX_ALPHA));
    }

    /// A viewer cannot make this PC draw faster than a person does (M-4): points, strokes and ink a second.
    #[test]
    fn steps_are_taken_as_fast_as_a_person_draws_at_most() {
        let start = Instant::now();
        let later = |ms: u64| start + std::time::Duration::from_millis(ms);
        let point = Annotation::Point { x: 1, y: 1 };
        let mut pace = Pace::default();
        let taken = (0..1000).filter(|_| pace.allows(point, start)).count();
        assert_eq!(taken, POINTS_A_SECOND as usize);
        let taken = (0..1000).filter(|_| pace.allows(point, later(500))).count();
        assert_eq!(taken, (POINTS_A_SECOND / 2.0) as usize);
        let begin = Annotation::Begin {
            colour: 0,
            width: 5,
        };
        let taken = (0..1000).filter(|_| pace.allows(begin, start)).count();
        assert_eq!(taken, STROKES_A_SECOND as usize);
        assert!(!pace.allows(Annotation::Clear, start));
        // On, End and Off are always taken.
        assert!(pace.allows(Annotation::End, start) && pace.allows(Annotation::Off, start));
        // Ink: once more than there is was spent, points wait until it fills again.
        let mut pace = Pace::default();
        pace.spend(2.0 * INK_A_SECOND + 1.0);
        assert!(!pace.allows(point, start));
        assert!(!pace.allows(point, later(400)));
        assert!(pace.allows(point, later(600)));
        // A person's drawing: 120 points a second for a minute, a stroke a second, all taken.
        let mut pace = Pace::default();
        let mut strokes = Strokes::default();
        let mut taken = 0;
        for step in 0..(120 * 60) {
            let now = later(step * 1000 / 120);
            if step % 120 == 0 {
                assert!(pace.allows(begin, now));
                strokes.apply(begin);
            }
            let x = (step % 120 * 400) as u16;
            let at = Annotation::Point { x, y: 30_000 };
            if pace.allows(at, now) {
                taken += 1;
                if let Some(Op::Line {
                    from, to, width, ..
                }) = strokes.apply(at)
                {
                    pace.spend(ink(from, to, width));
                }
            }
        }
        assert_eq!(taken, 120 * 60);
    }

    /// The ink kept is bounded (M-4): wide strokes across the whole screen stop being drawn after about 20 screens of
    /// them; a clear makes room again.
    #[test]
    fn a_viewer_cannot_make_this_pc_keep_more_ink_than_the_most() {
        let mut strokes = Strokes::default();
        strokes.apply(Annotation::Begin {
            colour: 0,
            width: MAX_STROKE_WIDTH,
        });
        let corner = |i: usize| {
            if i.is_multiple_of(2) {
                (0, 0)
            } else {
                (65535, 65535)
            }
        };
        let drawn = (0..10_000)
            .filter(|&i| {
                let (x, y) = corner(i);
                strokes.apply(Annotation::Point { x, y }).is_some()
            })
            .count();
        let one = ink((0, 0), (65535, 65535), MAX_STROKE_WIDTH);
        assert!(
            drawn as f32 <= MAX_INK / one + 2.0 && drawn > 100,
            "{drawn}"
        );
        strokes.apply(Annotation::Clear);
        strokes.apply(Annotation::Begin {
            colour: 0,
            width: MAX_STROKE_WIDTH,
        });
        assert!(strokes.apply(Annotation::Point { x: 0, y: 0 }).is_some());
    }
}
