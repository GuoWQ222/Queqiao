//! Screen capture on macOS, with the API of Windows' and Linux's `Duplicator` (docs/LINUX.md):
//! - the pictures through ScreenCaptureKit (macOS 12.3 and later, sck.rs), else CGDisplayStream (macOS 11 to 12.2,
//!   display_stream.rs): NV12 (BT.709, limited range) or BGRA in IOSurface-backed pixel buffers ([`Surface`]), which
//!   the video encoder takes without a copy. On macOS 12 and 13 a ScreenCaptureKit that gives no first picture is
//!   left for CGDisplayStream, for the rest of the run once CGDisplayStream gave one (a MacBook Air of 2019 on macOS
//!   12.7.4, 2026-12-07: every session ended with "no picture of the screen within 3 s", permission given, the Mac
//!   unlocked);
//! - the screens and their changes from Quartz Display Services (displays.rs);
//! - the pointer apart from the pictures (pointer.rs);
//! - windows left out of the picture by number ([`exclude_windows`]: the privacy screen's covers, the agent's banner);
//! - the lock screen ([`set_screen_locked`]): captured as any picture of the screen, through CGDisplayStream on
//!   macOS 13 and earlier while it lasts (ScreenCaptureKit before macOS 14 may not show it), ScreenCaptureKit again
//!   once the Mac is unlocked.
//!
//! Permission: capturing needs "Screen & System Audio Recording" (System Settings > Privacy & Security) for the
//! program. Without it [`Duplicator::new`] fails with a message saying so (checked with
//! `CGPreflightScreenCaptureAccess`; [`request_screen_capture`] shows macOS's own question). Builds signed ad hoc are a
//! new program to macOS after each update, so the permission must be given again then. macOS 15 also asks the person
//! at the Mac again from time to time (monthly since 15.1, weekly in 15.0) whether the program may keep capturing
//! without the system's picker; until they answer, ScreenCaptureKit gives no pictures and the stream stops with
//! "user declined", reported as the permission missing. (Apple's "persistent content capture" entitlement, given to
//! remote-control programs on request, removes that question.)
//!
//! Threads: never call capture from the main thread. ScreenCaptureKit answers on queues of its own, which this waits
//! for; the main thread must stay free to run the program's event loop, which also delivers the screen-change notices.

mod display_stream;
mod displays;
mod pointer;
mod runtime;
mod sck;
mod shared;
mod surface;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};

pub use displays::{
    Display, display, displays, on_screens_changed, screens_generation, set_picture_size,
};
pub use pointer::pointer_position;
pub use shared::DirtyRect;
pub use surface::{
    BGRA, NV12, P010, Surface, SurfaceLock, fourcc, sized_attributes, surface_attributes,
};

use crate::{BgraImage, OutputInfo, PointerShapeRaw, ScreenSummary};
use sck::StreamSettings;
use shared::Shared;

/// What the capture says when the Screen Recording permission is missing.
pub(crate) const PERMISSION_MISSING: &str = "Queqiao may not record this Mac's screen: in System Settings > Privacy & \
     Security > Screen & System Audio Recording, turn Queqiao on (after an update, off and on again), then start \
     Queqiao again";

/// How long a snapshot waits for capture's first picture.
const FIRST_PICTURE: Duration = Duration::from_secs(3);

/// How often a capture checks that its screen kept its size and place.
const SCREEN_CHECK: Duration = Duration::from_secs(1);

/// One update of the screen: its picture (a [`Surface`]), valid as long as the frame or a clone of its surface lives.
pub struct Frame {
    /// When the change reached the screen (`qpc_now`'s clock).
    pub present_qpc: i64,
    /// When `acquire` returned.
    pub acquired_qpc: i64,
    /// Pictures merged into this frame (more than 1: the session was late).
    pub accumulated: u32,
    pub width: u32,
    pub height: u32,
    /// The areas that changed since the frame before, in the frame's pixels (empty: unknown, the whole frame).
    pub dirty: Vec<DirtyRect>,
    surface: Surface,
}

impl Frame {
    /// The picture: NV12 unless the capture was opened for BGRA. Keeping it is a retain, not a copy.
    pub fn surface(&self) -> &Surface {
        &self.surface
    }
}

/// The device frames are on, as Windows names its D3D11 device: on macOS frames are IOSurfaces any GPU API reads, and
/// the encoder, decoder and presenter open what they need themselves, so this only lets the shared code read the same.
#[derive(Clone, Debug, Default)]
pub struct Device;

/// The device's context (Windows: the immediate context); nothing on macOS.
#[derive(Clone, Debug, Default)]
pub struct Context;

/// A screen's device and place without capturing it (as on Windows and Linux).
pub struct ScreenDevice {
    pub device: Device,
    pub context: Context,
    pub info: OutputInfo,
    pub index: usize,
}

fn output_info(display: &Display, method: &'static str) -> OutputInfo {
    let (left, top) = display.pixel_origin();
    OutputInfo {
        adapter: "macOS".into(),
        output: display.name(),
        width: display.width,
        height: display.height,
        refresh_hz: display.refresh_hz,
        rotation: display.rotation,
        method,
        left,
        top,
    }
}

/// Screen `index` of [`screens`] (`usize::MAX` or past the end of none: the main one).
fn chosen(index: usize) -> Result<(usize, Display)> {
    let list = displays();
    if list.is_empty() {
        return Err(Error::restart("macOS lists no active screen".into()));
    }
    let index = if index == usize::MAX {
        list.iter().position(|display| display.primary).unwrap_or(0)
    } else {
        index
    };
    let count = list.len();
    list.into_iter()
        .nth(index)
        .map(|display| (index, display))
        .ok_or_else(|| Error::new(format!("no screen {index} ({count} found)")))
}

/// Screen `index` (as [`screens`] counts them), or the main one.
pub fn screen_device(index: Option<usize>) -> Result<ScreenDevice> {
    let (index, display) = chosen(index.unwrap_or(usize::MAX))?;
    Ok(ScreenDevice {
        device: Device,
        context: Context,
        info: output_info(&display, "none (no capture opened)"),
        index,
    })
}

/// The main screen's device (a Mac always has one; Windows' service case does not arise).
pub fn first_device() -> Result<ScreenDevice> {
    screen_device(None)
}

/// Another GPU that would be preferred to the one driving the screen: none on macOS (the system picks).
pub fn preferred_gpu_besides(_adapter: &str) -> Option<String> {
    None
}

/// The screens as `Duplicator::new` counts them (the main one first).
pub fn screens() -> Result<Vec<ScreenSummary>> {
    let list = displays();
    if list.is_empty() {
        return Err(Error::new("macOS lists no active screen".into()));
    }
    Ok(list
        .into_iter()
        .enumerate()
        .map(|(index, display)| ScreenSummary {
            index,
            width: display.width,
            height: display.height,
            primary: display.primary,
        })
        .collect())
}

/// The index (as [`screens`] counts them) of the screen named `name`: its `OutputInfo::output`, or its display number
/// (`CGDirectDisplayID`, e.g. of a virtual screen just made) in decimal.
pub fn screen_index_named(name: &str) -> Option<usize> {
    displays()
        .iter()
        .position(|display| display.name() == name || name.trim().parse::<u32>() == Ok(display.id))
}

/// Whether this program may record the screen (Screen & System Audio Recording). Asks nothing.
pub fn screen_capture_allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Shows macOS's question for the Screen Recording permission (once per program; later it only opens the setting's
/// list). True if it is given already.
pub fn request_screen_capture() -> bool {
    CGRequestScreenCaptureAccess()
}

/// Windows of this process kept out of every capture, by who keeps them out.
static EXCLUDED: Mutex<BTreeMap<&'static str, BTreeSet<u32>>> = Mutex::new(BTreeMap::new());
/// Grows with each change of `EXCLUDED`, so captures apply it once.
static EXCLUDED_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Keeps the windows `windows` (window numbers: `NSWindow.windowNumber`, the same as `CGWindowID`) out of the picture of
/// every capture, running or opened later, until `owner` sets another list (an empty one lets them in again). Each
/// owner keeps its own list (e.g. "privacy" for the privacy screen's covers, "banner" for the agent's banner).
///
/// The picture changes at the next `acquire` (ScreenCaptureKit's filter is updated; no new stream). Windows not yet
/// on screen can be listed before they show. Needs ScreenCaptureKit (macOS 12.3 and later): with CGDisplayStream
/// (macOS 11 to 12.2) nothing can be left out (see [`Duplicator::can_exclude_windows`]).
pub fn exclude_windows(owner: &'static str, windows: &[u32]) {
    let Ok(mut excluded) = EXCLUDED.lock() else {
        return;
    };
    let windows: BTreeSet<u32> = windows.iter().copied().collect();
    if excluded.get(owner) == Some(&windows) {
        return;
    }
    if windows.is_empty() {
        excluded.remove(owner);
    } else {
        excluded.insert(owner, windows);
    }
    EXCLUDED_GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// The windows left out now, and the generation of that list.
fn excluded_now() -> (u64, BTreeSet<u32>) {
    let generation = EXCLUDED_GENERATION.load(Ordering::SeqCst);
    let windows = EXCLUDED
        .lock()
        .map(|excluded| excluded.values().flatten().copied().collect())
        .unwrap_or_default();
    (generation, windows)
}

/// The Mac's screen is locked, as the agent last said ([`set_screen_locked`]).
static SCREEN_LOCKED: AtomicBool = AtomicBool::new(false);

/// Tells capture whether this Mac's screen is locked now (the agent, from the window server's session). The lock
/// screen is a picture of the screen as any other, and the person at the other end unlocks it there; on macOS 13 and
/// earlier it is captured through CGDisplayStream while it lasts: a capture through ScreenCaptureKit asks to be
/// opened again when the Mac locks (`needs_restart`), and one through CGDisplayStream when it is unlocked.
pub fn set_screen_locked(locked: bool) {
    SCREEN_LOCKED.store(locked, Ordering::Relaxed);
}

/// Set once ScreenCaptureKit gave no first picture on macOS 13 or earlier and CGDisplayStream then gave one: how
/// captures are made for the rest of the run (CGDisplayStream), with why, as [`OutputInfo::method`] says it.
static KIT_SILENT: OnceLock<String> = OnceLock::new();

/// Whether a capture opened now goes through ScreenCaptureKit: where it is there, except at the lock screen of macOS
/// 13 and earlier, and on macOS 12 and 13 once it gave no picture.
fn screen_capture_kit_now() -> bool {
    sck::available()
        && KIT_SILENT.get().is_none()
        && !(SCREEN_LOCKED.load(Ordering::Relaxed) && !macos_14_or_later())
}

fn macos_14_or_later() -> bool {
    static LATER: OnceLock<bool> = OnceLock::new();
    *LATER.get_or_init(|| {
        let wanted = objc2_foundation::NSOperatingSystemVersion {
            majorVersion: 14,
            minorVersion: 0,
            patchVersion: 0,
        };
        objc2_foundation::NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(wanted)
    })
}

enum Stream {
    ScreenCaptureKit(sck::SckStream),
    /// Held for its pictures; it has nothing to change while it runs.
    DisplayStream {
        _stream: display_stream::DisplayStream,
    },
}

/// Capture of one screen.
pub struct Duplicator {
    info: OutputInfo,
    display: Display,
    settings: StreamSettings,
    shared: Arc<Shared>,
    stream: Stream,
    /// The pointer's shape apart (None: it is drawn into the pictures, where this macOS gives no shape).
    pointer: Option<pointer::PointerWatch>,
    /// The viewer still to be told the pointer is in the pictures.
    pointer_hidden_untold: bool,
    excluded_generation: u64,
    screens_generation: u64,
    checked: Instant,
}

impl Duplicator {
    /// The main screen.
    pub fn primary() -> Result<Self> {
        Self::new(usize::MAX)
    }

    /// Screen `index` of [`screens`] (`usize::MAX`: the main one), in NV12 (what the video encoder takes).
    pub fn new(index: usize) -> Result<Self> {
        Self::with_format(index, NV12)
    }

    /// As `new`, in pixel format `format`: [`NV12`] or [`BGRA`].
    pub fn with_format(index: usize, format: u32) -> Result<Self> {
        if format != NV12 && format != BGRA {
            return Err(Error::new(format!(
                "capture in {}: only NV12 and BGRA",
                fourcc(format)
            )));
        }
        if !screen_capture_allowed() {
            return Err(Error::new(PERMISSION_MISSING.into()));
        }
        let screens_generation = screens_generation();
        let (_, display) = chosen(index)?;
        let pointer_apart = pointer::system_cursor_available();
        let settings = StreamSettings {
            display: display.id,
            width: display.width,
            height: display.height,
            fps: (display.refresh_hz.round() as u32).clamp(1, 60),
            format,
            shows_cursor: !pointer_apart,
        };
        let (excluded_generation, excluded) = excluded_now();
        let mut shared = Shared::new();
        let (stream, method) = if screen_capture_kit_now() {
            let stream = sck::SckStream::start(settings, &excluded, shared.clone())?;
            // macOS 12 and 13: its first picture is waited for here, so that a ScreenCaptureKit that gives none is
            // left for CGDisplayStream at once (macOS 14 and later: CGDisplayStream is deprecated there).
            if macos_14_or_later() || shared.last(FIRST_PICTURE).is_some() {
                (Stream::ScreenCaptureKit(stream), "ScreenCaptureKit")
            } else {
                drop(stream);
                let seconds = FIRST_PICTURE.as_secs();
                let kit_sent = shared.heard();
                shared = Shared::new();
                let stream = display_stream::DisplayStream::start(settings, shared.clone())
                    .map_err(|error| {
                        Error::restart(format!(
                            "no picture of the screen within {seconds} s (ScreenCaptureKit sent \
                             {kit_sent}; CGDisplayStream: {error})"
                        ))
                    })?;
                // Only a CGDisplayStream that gives a picture tells ScreenCaptureKit is what fails here: when neither
                // does (the screen asleep, say), ScreenCaptureKit is tried again next time.
                if shared.last(FIRST_PICTURE).is_none() {
                    return Err(Error::restart(format!(
                        "no picture of the screen within {seconds} s (ScreenCaptureKit sent {kit_sent}; \
                         CGDisplayStream then sent {})",
                        shared.heard()
                    )));
                }
                let method = KIT_SILENT.get_or_init(|| {
                    format!(
                        "CGDisplayStream (ScreenCaptureKit gave no picture within {seconds} s: it sent {kit_sent})"
                    )
                });
                (Stream::DisplayStream { _stream: stream }, method.as_str())
            }
        } else {
            let stream = display_stream::DisplayStream::start(settings, shared.clone())?;
            let method = match KIT_SILENT.get() {
                Some(method) if sck::available() => method.as_str(),
                _ => "CGDisplayStream",
            };
            (Stream::DisplayStream { _stream: stream }, method)
        };
        Ok(Duplicator {
            info: output_info(&display, method),
            pointer: pointer_apart.then(|| pointer::PointerWatch::new(display.scale)),
            pointer_hidden_untold: !pointer_apart,
            display,
            settings,
            shared,
            stream,
            excluded_generation,
            screens_generation,
            checked: Instant::now(),
        })
    }

    pub fn info(&self) -> &OutputInfo {
        &self.info
    }

    /// The screen captured, as macOS describes it (its scale, its place in points).
    pub fn display(&self) -> &Display {
        &self.display
    }

    /// The device frames are on (see [`Device`]).
    pub fn device(&self) -> &Device {
        &Device
    }

    /// The device's context (see [`Context`]).
    pub fn context(&self) -> &Context {
        &Context
    }

    /// Whether windows can be left out of this capture's picture ([`exclude_windows`]): with ScreenCaptureKit.
    pub fn can_exclude_windows(&self) -> bool {
        matches!(self.stream, Stream::ScreenCaptureKit(_))
    }

    /// At most `fps` pictures a second from now on (the capture starts at the screen's rate, at most 60).
    pub fn set_frame_rate(&mut self, fps: u32) -> Result<()> {
        let fps = fps.clamp(1, 240);
        if fps == self.settings.fps {
            return Ok(());
        }
        match &mut self.stream {
            Stream::ScreenCaptureKit(stream) => stream.set_frame_rate(fps)?,
            Stream::DisplayStream { .. } => {
                // CGDisplayStream takes its rate when made: a new one.
                let settings = StreamSettings {
                    fps,
                    ..self.settings
                };
                let shared = Shared::new();
                let stream = display_stream::DisplayStream::start(settings, shared.clone())?;
                (self.stream, self.shared) = (Stream::DisplayStream { _stream: stream }, shared);
            }
        }
        self.settings.fps = fps;
        Ok(())
    }

    /// The next frame: at once if the screen changed since the last one, else after waiting up to `timeout_ms` for a
    /// change; `None` if nothing changed. An error that `needs_restart` when the stream stopped or the screen changed
    /// its size, place or scale (the session opens the capture again, as after Windows' ACCESS_LOST).
    pub fn acquire(&mut self, timeout_ms: u32) -> Result<Option<Frame>> {
        self.check_screen()?;
        self.apply_exclusions()?;
        self.check_lock()?;
        let taken = self
            .shared
            .take(Duration::from_millis(u64::from(timeout_ms)))
            .map_err(|(why, restart)| {
                if restart {
                    Error::restart(why)
                } else {
                    Error::new(why)
                }
            })?;
        let Some((picture, merged)) = taken else {
            return Ok(None);
        };
        Ok(Some(Frame {
            present_qpc: picture.present_qpc.max(1),
            acquired_qpc: qpc_now(),
            accumulated: merged,
            width: picture.surface.width(),
            height: picture.surface.height(),
            dirty: picture.dirty,
            surface: picture.surface,
        }))
    }

    /// Nothing to give back: a frame's surface goes back to capture's pool when the frame and its clones are gone.
    pub fn release(&mut self) -> Result<()> {
        Ok(())
    }

    /// The frame's picture as a packed BGRA image (alpha set).
    pub fn copy_to_cpu(&mut self, frame: &Frame) -> Result<BgraImage> {
        frame.surface.to_bgra()
    }

    /// The screen now, as a BGRA image (not counted as a frame): capture's newest picture, waiting for the first.
    /// Without one, the error says what the stream sent instead, and why it stopped if it did (before 2026-12-07 a
    /// stream that stopped at once was reported as "no picture of the screen within 3 s" too).
    pub fn snapshot_image(&self) -> Result<BgraImage> {
        let surface = self.shared.last(FIRST_PICTURE).ok_or_else(|| {
            Error::restart(format!(
                "no picture of the screen within {} s ({} sent {})",
                FIRST_PICTURE.as_secs(),
                self.method_name(),
                self.shared.heard()
            ))
        })?;
        surface.to_bgra()
    }

    /// The way this capture is made: ScreenCaptureKit or CGDisplayStream.
    fn method_name(&self) -> &'static str {
        match self.stream {
            Stream::ScreenCaptureKit(_) => "ScreenCaptureKit",
            Stream::DisplayStream { .. } => "CGDisplayStream",
        }
    }

    /// A new pointer shape since it was last taken (None where the pointer is in the pictures).
    pub fn take_pointer_shape(&mut self) -> Option<PointerShapeRaw> {
        self.pointer.as_mut()?.take_shape()
    }

    /// The pointer's visibility, when it changed since it was last taken. Where the pointer is drawn into the
    /// pictures, hidden once: the viewer's own pointer would show twice.
    pub fn take_pointer_visible(&mut self) -> Option<bool> {
        if self.pointer_hidden_untold {
            self.pointer_hidden_untold = false;
            return Some(false);
        }
        self.pointer.as_mut()?.take_visible()
    }

    /// An error to start again when the screen is gone or changed its size, place, scale or turn (the stream would
    /// scale the new screen into the old size). Looked at after each change macOS told of, and each second.
    fn check_screen(&mut self) -> Result<()> {
        let generation = screens_generation();
        if generation == self.screens_generation && self.checked.elapsed() < SCREEN_CHECK {
            return Ok(());
        }
        self.screens_generation = generation;
        self.checked = Instant::now();
        match display(self.display.id) {
            Some(now)
                if (now.width, now.height, now.rotation)
                    == (
                        self.display.width,
                        self.display.height,
                        self.display.rotation,
                    )
                    && (now.x, now.y, now.scale)
                        == (self.display.x, self.display.y, self.display.scale) =>
            {
                Ok(())
            }
            Some(now) => Err(Error::restart(format!(
                "the screen changed: {}x{} at scale {} is now {}x{} at scale {}",
                self.display.width,
                self.display.height,
                self.display.scale,
                now.width,
                now.height,
                now.scale
            ))),
            None => Err(Error::restart(format!(
                "{} is no longer shown",
                self.display.name()
            ))),
        }
    }

    /// A capture to be opened again through the other way (the Mac locked or was unlocked: [`set_screen_locked`]).
    fn check_lock(&self) -> Result<()> {
        let through_kit = matches!(self.stream, Stream::ScreenCaptureKit(_));
        if through_kit == screen_capture_kit_now() {
            return Ok(());
        }
        Err(Error::restart(
            if through_kit {
                "the Mac locked: its lock screen is captured through CGDisplayStream (macOS 13 and earlier)"
            } else {
                "the Mac was unlocked: captured through ScreenCaptureKit again"
            }
            .into(),
        ))
    }

    /// Applies a changed [`exclude_windows`] list (ScreenCaptureKit only).
    fn apply_exclusions(&mut self) -> Result<()> {
        let generation = EXCLUDED_GENERATION.load(Ordering::SeqCst);
        if generation == self.excluded_generation {
            return Ok(());
        }
        let (generation, windows) = excluded_now();
        self.excluded_generation = generation;
        match &mut self.stream {
            Stream::ScreenCaptureKit(stream) => stream.exclude(&windows),
            Stream::DisplayStream { .. } => Ok(()),
        }
    }
}

/// A capture error; `restart` when capturing must start again (the stream stopped, the screen changed), as Windows'
/// DXGI_ERROR_ACCESS_LOST.
#[derive(Clone, Debug)]
pub struct Error {
    message: String,
    restart: bool,
}

impl Error {
    pub fn new(message: String) -> Error {
        Error {
            message,
            restart: false,
        }
    }

    /// An error after which capturing starts again.
    pub(crate) fn restart(message: String) -> Error {
        Error {
            message,
            restart: true,
        }
    }

    pub fn message(&self) -> String {
        self.message.clone()
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// True if capturing must start again (as on Windows).
pub fn needs_restart(error: &Error) -> bool {
    error.restart
}

/// The monotonic clock in nanoseconds: the clock of [`Frame::present_qpc`] (Windows' QueryPerformanceCounter there).
pub fn qpc_now() -> i64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    // From a start of this process's own: positive, and 292 years before it wraps.
    start.elapsed().as_nanos() as i64 + 1
}

/// Ticks of `qpc_now` per second.
pub fn qpc_frequency() -> i64 {
    1_000_000_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_hold_pictures() {
        let pixels: Vec<u8> = (0..4 * 3 * 4).map(|i| (i * 7 % 251) as u8).collect();
        let image = BgraImage {
            width: 4,
            height: 3,
            pixels: pixels.clone(),
        };
        let surface = Surface::from_bgra(&image).unwrap();
        assert_eq!((surface.width(), surface.height()), (4, 3));
        assert_eq!(surface.pixel_format(), BGRA);
        assert_eq!(fourcc(surface.pixel_format()), "BGRA");
        let back = surface.to_bgra().unwrap();
        let mut expected = pixels;
        for pixel in expected.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        assert_eq!(back.pixels, expected);
        // NV12: two planes, the second half as high.
        let nv12 = Surface::new(64, 32, NV12).unwrap();
        let lock = nv12.lock(true).unwrap();
        assert_eq!(lock.planes(), 2);
        assert_eq!((lock.rows(0), lock.rows(1)), (32, 16));
        assert!(lock.pitch(0) >= 64 && lock.plane(1).len() >= 16 * 64);
    }

    #[test]
    fn the_screens_are_listed() {
        let list = displays();
        let Some(first) = list.first() else {
            eprintln!("no screen here: skipped");
            return;
        };
        eprintln!("{list:?}");
        assert!(first.primary);
        assert!(first.width > 0 && first.height > 0 && first.scale >= 1.0);
        assert_eq!(screen_index_named(&first.name()), Some(0));
        assert_eq!(screen_index_named(&first.id.to_string()), Some(0));
        assert_eq!(screens().unwrap().len(), list.len());
        let device = screen_device(None).unwrap();
        assert_eq!(device.info.width, first.width);
    }
}
