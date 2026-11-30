//! macOS virtual screens: CoreGraphics' own virtual displays (`CGVirtualDisplayDescriptor`, `CGVirtualDisplay`,
//! `CGVirtualDisplayMode`, `CGVirtualDisplaySettings`), which macOS has had since version 11. They are not in Apple's
//! public headers, so the classes are looked up at run time and every selector is checked before it is sent: where
//! they are missing (or changed), Super Screen is refused with a message instead of crashing.
//!
//! Typical agent flow (in the person's GUI session, as the person; no administrator rights, no driver):
//! 1. `let vd = VirtualDisplay::open()?;` keep `vd` for as long as the screens should exist: each lives as long as its
//!    object, so when `vd` is dropped (or the process ends, also by a crash) macOS removes them.
//! 2. `let m = vd.add_monitor(&MonitorConfig::new(1, Mode::new(2560, 1440, 60)).hidpi(true))?;` waits until macOS
//!    has the screen online; `m.display_id` is its CGDirectDisplayID (for capture and the display functions).
//! 3. `topology::only(&m)` = Super Screen: the PC's own screens mirror the virtual one, which becomes the main screen,
//!    so every window and the menu bar are on it (the layout before is saved to a file first); `topology::set_dark`
//!    darkens the PC's own screens meanwhile. `topology::extend(&m)` = an extra screen beside the others.
//! 4. `topology::restore()` puts the saved layout back (also at the next start after a crash:
//!    `topology::pending_restore()`); `topology::forget()` once it holds.
//! 5. `vd.remove_monitor(id)` or `drop(vd)`.
//!
//! A mode is given in pixels, as on Windows. With HiDPI on, each mode is also offered at twice the density (the same
//! pixels, half as many points: macOS' "Retina" look); which of the two is used is the display configuration's
//! choice (queqiao_capture::display_mode::set_scale).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CFRunLoop, CGPoint, CGSize, kCFRunLoopDefaultMode};
use objc2_foundation::{NSArray, NSString};

/// At most this many virtual screens at once (as Windows' driver allows).
pub const MAX_MONITORS: usize = 4;
/// Modes besides the preferred one.
pub const MAX_EXTRA_MODES: usize = 16;
/// `MonitorInfo::flags`: macOS ended the screen itself (its termination handler ran).
pub const INFO_TERMINATED: u32 = 0x1;
/// `MonitorInfo::flags`: `update_modes` had to make the screen anew (larger than it was made for): its display id
/// changed.
pub const INFO_REPLUGGED: u32 = 0x4;

/// The vendor number our screens report ("QQ"), and their product number (plus the monitor id): macOS keeps a
/// screen's arrangement and mode per vendor, product and serial number, so they stay the same for the same id.
const VENDOR: u32 = 0x5151;
const PRODUCT: u32 = 0x5100;

/// Sides between these many pixels (as Windows' driver takes; macOS itself goes higher).
const MIN_SIDE: u32 = 360;
const MAX_SIDE: u32 = 8192;

/// A virtual-screen error, with its text (Windows: `windows::core::Error`; `message()` as there).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    pub fn message(&self) -> String {
        self.0.clone()
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(text: String) -> Error {
        Error(text)
    }
}

impl From<&str> for Error {
    fn from(text: &str) -> Error {
        Error(text.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

impl Mode {
    pub const fn new(width: u32, height: u32, refresh_hz: u32) -> Self {
        Self {
            width,
            height,
            refresh_hz,
        }
    }
}

/// A virtual screen to make: its id (kept stable per use), modes, physical size and density.
#[derive(Clone, Debug)]
pub struct MonitorConfig {
    pub monitor_id: u32,
    pub preferred: Mode,
    /// The physical size the screen reports (0: its size at 96 dots per inch). macOS shows it in the display settings
    /// and derives text sizes for "larger text" choices from it.
    pub width_mm: u32,
    pub height_mm: u32,
    /// Each mode offered at twice the density too (the same pixels, half the points).
    pub hidpi: bool,
    extra_modes: Vec<Mode>,
}

impl MonitorConfig {
    /// `monitor_id` must be nonzero; it is the screen's serial number, so keep it stable per use.
    pub fn new(monitor_id: u32, preferred: Mode) -> Self {
        Self {
            monitor_id,
            preferred,
            width_mm: 0,
            height_mm: 0,
            hidpi: false,
            extra_modes: Vec::new(),
        }
    }

    /// The controlling device's screen size.
    pub fn physical_size_mm(mut self, width_mm: u32, height_mm: u32) -> Self {
        self.width_mm = width_mm.min(4095);
        self.height_mm = height_mm.min(4095);
        self
    }

    /// Physical size for a given pixel density (mm = pixels * 25.4 / dpi).
    pub fn dpi(self, dpi: u32) -> Self {
        let dpi = u64::from(dpi.max(1));
        let mm = |px: u32| ((u64::from(px) * 254 + dpi * 5) / (dpi * 10)) as u32;
        let (w, h) = (mm(self.preferred.width), mm(self.preferred.height));
        self.physical_size_mm(w, h)
    }

    /// Further modes besides the preferred one.
    pub fn extra_modes(mut self, modes: &[Mode]) -> Self {
        self.extra_modes = modes.iter().copied().take(MAX_EXTRA_MODES).collect();
        self
    }

    pub fn hidpi(mut self, on: bool) -> Self {
        self.hidpi = on;
        self
    }

    /// The modes given to macOS (pixels; refresh rates as asked): the preferred first, each once; with HiDPI also
    /// each at half the size, which macOS then offers at twice the density (the same pixels).
    pub fn modes(&self) -> Vec<Mode> {
        let mut modes = vec![self.preferred];
        for mode in &self.extra_modes {
            if !modes.contains(mode) {
                modes.push(*mode);
            }
        }
        if self.hidpi {
            let halves: Vec<Mode> = modes
                .iter()
                .filter(|m| m.width % 2 == 0 && m.height % 2 == 0)
                .map(|m| Mode::new(m.width / 2, m.height / 2, m.refresh_hz))
                .filter(|m| m.width >= MIN_SIDE / 2 && m.height >= MIN_SIDE / 2)
                .collect();
            for half in halves {
                if !modes.contains(&half) {
                    modes.push(half);
                }
            }
        }
        modes
    }

    /// The physical size reported: as set, else at 96 dots per inch.
    fn size_mm(&self) -> (u32, u32) {
        if self.width_mm > 0 && self.height_mm > 0 {
            (self.width_mm, self.height_mm)
        } else {
            let mm = |px: u32| ((f64::from(px) * 25.4 / 96.0).round() as u32).max(1);
            (mm(self.preferred.width), mm(self.preferred.height))
        }
    }

    fn check(&self) -> Result<()> {
        if self.monitor_id == 0 {
            return Err("a virtual screen needs an id other than 0".into());
        }
        for mode in std::iter::once(&self.preferred).chain(&self.extra_modes) {
            if !(MIN_SIDE..=MAX_SIDE).contains(&mode.width)
                || !(MIN_SIDE..=MAX_SIDE).contains(&mode.height)
            {
                return Err(format!(
                    "a virtual screen of {}x{} is outside {MIN_SIDE}..{MAX_SIDE} pixels a side",
                    mode.width, mode.height
                )
                .into());
            }
            if !(24..=240).contains(&mode.refresh_hz) {
                return Err(format!(
                    "a refresh rate of {} Hz is outside 24..240",
                    mode.refresh_hz
                )
                .into());
            }
        }
        Ok(())
    }

    /// The largest pixel size among the modes (the screen is made for it).
    fn max_pixels(&self) -> (u32, u32) {
        let modes = self.modes();
        (
            modes.iter().map(|m| m.width).max().unwrap_or(0),
            modes.iter().map(|m| m.height).max().unwrap_or(0),
        )
    }
}

/// A virtual screen that exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MonitorInfo {
    pub monitor_id: u32,
    /// Its CGDirectDisplayID: what the capture and CoreGraphics' display functions take.
    pub display_id: u32,
    pub preferred: Mode,
    pub hidpi: bool,
    pub mode_count: u32,
    pub flags: u32,
}

/// The private classes, found at run time.
#[derive(Clone, Copy)]
struct Classes {
    descriptor: &'static AnyClass,
    display: &'static AnyClass,
    mode: &'static AnyClass,
    settings: &'static AnyClass,
}

fn class(name: &std::ffi::CStr) -> Result<&'static AnyClass> {
    AnyClass::get(name).ok_or_else(|| {
        Error(format!(
            "this macOS has no virtual screens ({} is missing; macOS 11 or later has it)",
            name.to_string_lossy()
        ))
    })
}

/// Every selector sent to the class's objects must be there: a later macOS may change these classes.
fn answers(class: &AnyClass, selectors: &[Sel]) -> Result<()> {
    match selectors.iter().find(|sel| !class.responds_to(**sel)) {
        None => Ok(()),
        Some(missing) => Err(Error(format!(
            "this macOS' virtual screens are not as expected ({} does not take {})",
            class.name().to_string_lossy(),
            missing.name().to_string_lossy()
        ))),
    }
}

impl Classes {
    fn find() -> Result<Classes> {
        let classes = Classes {
            descriptor: class(c"CGVirtualDisplayDescriptor")?,
            display: class(c"CGVirtualDisplay")?,
            mode: class(c"CGVirtualDisplayMode")?,
            settings: class(c"CGVirtualDisplaySettings")?,
        };
        answers(
            classes.descriptor,
            &[
                sel!(setName:),
                sel!(setVendorID:),
                sel!(setProductID:),
                sel!(setSerialNum:),
                sel!(setMaxPixelsWide:),
                sel!(setMaxPixelsHigh:),
                sel!(setSizeInMillimeters:),
                sel!(setQueue:),
                sel!(setTerminationHandler:),
            ],
        )?;
        answers(
            classes.display,
            &[
                sel!(initWithDescriptor:),
                sel!(applySettings:),
                sel!(displayID),
            ],
        )?;
        answers(classes.mode, &[sel!(initWithWidth:height:refreshRate:)])?;
        answers(classes.settings, &[sel!(setHiDPI:), sel!(setModes:)])?;
        Ok(classes)
    }
}

/// One screen made: the object that keeps it, and whether macOS ended it.
struct Monitor {
    info: MonitorInfo,
    config: MonitorConfig,
    display: Retained<AnyObject>,
    ended: Arc<AtomicBool>,
}

/// The virtual screens this process made. Each lives as long as its object here: dropped (or the process gone), macOS
/// removes it and goes back to the screens it had.
///
/// CoreGraphics hands the object out autoreleased too (seen on macOS 15: after our release the screen stayed online
/// for as long as the thread lived, as the probe's main thread and the agent's session threads drain no pool of their
/// own). So every message to these objects, and their release, happens inside an autorelease pool of its own.
pub struct VirtualDisplay {
    classes: Classes,
    /// Where macOS calls the termination handlers.
    queue: DispatchRetained<DispatchQueue>,
    monitors: Mutex<Vec<Monitor>>,
}

// The objects are only kept, released and given settings under the lock; CoreGraphics does not tie them to a thread
// (their callbacks come on `queue`).
unsafe impl Send for VirtualDisplay {}
unsafe impl Sync for VirtualDisplay {}

/// Whether this macOS has virtual screens (the classes and the selectors used).
pub fn available() -> Result<()> {
    Classes::find().map(|_| ())
}

impl VirtualDisplay {
    /// Fails when this macOS has no virtual screens (before macOS 11, or the classes changed).
    pub fn open() -> Result<Self> {
        Ok(VirtualDisplay {
            classes: Classes::find()?,
            queue: DispatchQueue::new("queqiao.vdisplay", None),
            monitors: Mutex::new(Vec::new()),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Vec<Monitor>>> {
        self.monitors
            .lock()
            .map_err(|_| Error::from("the virtual screens' lock broke"))
    }

    /// Makes a screen; returns once macOS has it online (a moment).
    pub fn add_monitor(&self, config: &MonitorConfig) -> Result<MonitorInfo> {
        config.check()?;
        let mut monitors = self.lock()?;
        if monitors
            .iter()
            .any(|m| m.info.monitor_id == config.monitor_id)
        {
            return Err(format!("virtual screen {} exists already", config.monitor_id).into());
        }
        if monitors.len() >= MAX_MONITORS {
            return Err(format!("at most {MAX_MONITORS} virtual screens").into());
        }
        let monitor = autoreleasepool(|_| self.make(config))?;
        let info = monitor.info;
        monitors.push(monitor);
        drop(monitors);
        wait_until(Duration::from_secs(5), || {
            topology::is_online(info.display_id)
        })
        .map_err(|_| {
            let _ = self.remove_monitor(info.monitor_id);
            Error::from("macOS made the virtual screen but did not bring it online")
        })?;
        Ok(info)
    }

    fn make(&self, config: &MonitorConfig) -> Result<Monitor> {
        let ended = Arc::new(AtomicBool::new(false));
        let descriptor = self.descriptor(config, ended.clone())?;
        let allocated: Allocated<AnyObject> = unsafe { msg_send![self.classes.display, alloc] };
        let display: Option<Retained<AnyObject>> =
            unsafe { msg_send![allocated, initWithDescriptor: &*descriptor] };
        let display = display.ok_or("macOS did not make the virtual screen")?;
        let mode_count = self.apply(&display, config)?;
        let display_id: u32 = unsafe { msg_send![&*display, displayID] };
        if display_id == 0 {
            return Err("macOS made the virtual screen without a display id".into());
        }
        Ok(Monitor {
            info: MonitorInfo {
                monitor_id: config.monitor_id,
                display_id,
                preferred: config.preferred,
                hidpi: config.hidpi,
                mode_count,
                flags: 0,
            },
            config: config.clone(),
            display,
            ended,
        })
    }

    /// The descriptor: name, numbers, largest size, physical size, colours, queue and termination handler.
    fn descriptor(
        &self,
        config: &MonitorConfig,
        ended: Arc<AtomicBool>,
    ) -> Result<Retained<AnyObject>> {
        let descriptor: Option<Retained<AnyObject>> =
            unsafe { msg_send![self.classes.descriptor, new] };
        let descriptor = descriptor.ok_or("macOS did not make a virtual screen descriptor")?;
        let name = NSString::from_str(&format!("Queqiao {}", config.monitor_id));
        let (max_wide, max_high) = config.max_pixels();
        let (width_mm, height_mm) = config.size_mm();
        let size = CGSize::new(f64::from(width_mm), f64::from(height_mm));
        // Called when macOS ends the screen itself (not when we release it).
        let handler = RcBlock::new(move |_display: *mut AnyObject, _reason: *mut AnyObject| {
            ended.store(true, Ordering::SeqCst);
            TERMINATIONS.fetch_add(1, Ordering::SeqCst);
        });
        unsafe {
            let _: () = msg_send![&*descriptor, setName: &*name];
            let _: () = msg_send![&*descriptor, setVendorID: VENDOR];
            let _: () = msg_send![&*descriptor, setProductID: PRODUCT + config.monitor_id];
            let _: () = msg_send![&*descriptor, setSerialNum: config.monitor_id];
            let _: () = msg_send![&*descriptor, setMaxPixelsWide: max_wide];
            let _: () = msg_send![&*descriptor, setMaxPixelsHigh: max_high];
            let _: () = msg_send![&*descriptor, setSizeInMillimeters: size];
            let _: () = msg_send![&*descriptor, setQueue: &*self.queue];
            let _: () = msg_send![&*descriptor, setTerminationHandler: &*handler];
        }
        // The colours of sRGB (its primaries and D65 white), where this macOS takes them: without them the screen's
        // colour profile would be undefined.
        let takes = |selector: Sel| self.classes.descriptor.responds_to(selector);
        unsafe {
            if takes(sel!(setRedPrimary:)) {
                let _: () = msg_send![&*descriptor, setRedPrimary: CGPoint::new(0.64, 0.33)];
            }
            if takes(sel!(setGreenPrimary:)) {
                let _: () = msg_send![&*descriptor, setGreenPrimary: CGPoint::new(0.30, 0.60)];
            }
            if takes(sel!(setBluePrimary:)) {
                let _: () = msg_send![&*descriptor, setBluePrimary: CGPoint::new(0.15, 0.06)];
            }
            if takes(sel!(setWhitePoint:)) {
                let _: () = msg_send![&*descriptor, setWhitePoint: CGPoint::new(0.3127, 0.3290)];
            }
        }
        Ok(descriptor)
    }

    /// The modes and HiDPI given to the screen; how many modes.
    fn apply(&self, display: &AnyObject, config: &MonitorConfig) -> Result<u32> {
        let settings: Option<Retained<AnyObject>> =
            unsafe { msg_send![self.classes.settings, new] };
        let settings = settings.ok_or("macOS did not make virtual screen settings")?;
        let modes: Vec<Retained<AnyObject>> = config
            .modes()
            .iter()
            .filter_map(|mode| {
                let allocated: Allocated<AnyObject> =
                    unsafe { msg_send![self.classes.mode, alloc] };
                let made: Option<Retained<AnyObject>> = unsafe {
                    msg_send![
                        allocated,
                        initWithWidth: mode.width,
                        height: mode.height,
                        refreshRate: f64::from(mode.refresh_hz)
                    ]
                };
                made
            })
            .collect();
        if modes.is_empty() {
            return Err("macOS took none of the virtual screen's modes".into());
        }
        let list = NSArray::from_retained_slice(&modes);
        let applied: bool = unsafe {
            let _: () = msg_send![&*settings, setHiDPI: u32::from(config.hidpi)];
            let _: () = msg_send![&*settings, setModes: &*list];
            msg_send![display, applySettings: &*settings]
        };
        if !applied {
            return Err("macOS did not take the virtual screen's modes".into());
        }
        Ok(modes.len() as u32)
    }

    /// New modes, preferred mode or HiDPI for a screen. Within the size it was made for, the screen keeps its
    /// display id; larger, it is made anew (INFO_REPLUGGED: look the display id up again).
    pub fn update_modes(&self, config: &MonitorConfig) -> Result<MonitorInfo> {
        config.check()?;
        let mut monitors = self.lock()?;
        let index = monitors
            .iter()
            .position(|m| m.info.monitor_id == config.monitor_id)
            .ok_or_else(|| Error(format!("no virtual screen {}", config.monitor_id)))?;
        let (wide, high) = config.max_pixels();
        let (made_wide, made_high) = monitors[index].config.max_pixels();
        if wide <= made_wide && high <= made_high {
            let monitor = &mut monitors[index];
            monitor.info.mode_count = autoreleasepool(|_| self.apply(&monitor.display, config))?;
            monitor.info.preferred = config.preferred;
            monitor.info.hidpi = config.hidpi;
            // The size it was made for stays.
            let mut kept = config.clone();
            kept.extra_modes
                .push(Mode::new(made_wide, made_high, config.preferred.refresh_hz));
            monitor.config = kept;
            return Ok(monitor.info);
        }
        let old = monitors.remove(index);
        let old_id = old.info.display_id;
        release(vec![old]);
        let _ = wait_until(GONE_WITHIN, || !topology::is_online(old_id));
        let mut monitor = autoreleasepool(|_| self.make(config))?;
        monitor.info.flags |= INFO_REPLUGGED;
        let info = monitor.info;
        monitors.push(monitor);
        drop(monitors);
        wait_until(Duration::from_secs(5), || {
            topology::is_online(info.display_id)
        })
        .map_err(|_| Error::from("macOS did not bring the new virtual screen online"))?;
        Ok(info)
    }

    /// Removes one screen, or all with id 0; returns once macOS has taken them away (at most a few seconds). An error
    /// when one is still online then.
    pub fn remove_monitor(&self, monitor_id: u32) -> Result<()> {
        let mut monitors = self.lock()?;
        if monitor_id != 0 && !monitors.iter().any(|m| m.info.monitor_id == monitor_id) {
            return Err(Error(format!("no virtual screen {monitor_id}")));
        }
        let (gone, kept): (Vec<Monitor>, Vec<Monitor>) = std::mem::take(&mut *monitors)
            .into_iter()
            .partition(|m| monitor_id == 0 || m.info.monitor_id == monitor_id);
        *monitors = kept;
        drop(monitors);
        let ids: Vec<u32> = gone.iter().map(|m| m.info.display_id).collect();
        release(gone);
        if wait_until(GONE_WITHIN, || {
            ids.iter().all(|id| !topology::is_online(*id))
        })
        .is_err()
        {
            return Err(Error(format!(
                "macOS still shows the virtual screen (display {ids:?}) after it was released"
            )));
        }
        Ok(())
    }

    /// How many references the screen's object has now (its retain count): a probe's diagnosis when a screen does not
    /// go. None for no such screen.
    #[doc(hidden)]
    pub fn references(&self, monitor_id: u32) -> Option<usize> {
        let monitors = self.lock().ok()?;
        let monitor = monitors.iter().find(|m| m.info.monitor_id == monitor_id)?;
        Some(autoreleasepool(|_| unsafe {
            msg_send![&*monitor.display, retainCount]
        }))
    }

    pub fn list(&self) -> Result<Vec<MonitorInfo>> {
        Ok(self
            .lock()?
            .iter()
            .map(|m| {
                let mut info = m.info;
                if m.ended.load(Ordering::SeqCst) {
                    info.flags |= INFO_TERMINATED;
                }
                info
            })
            .collect())
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        if let Ok(monitors) = self.monitors.get_mut() {
            release(std::mem::take(monitors));
        }
    }
}

/// How often macOS ran a screen's termination handler in this process.
static TERMINATIONS: AtomicU32 = AtomicU32::new(0);

/// How often macOS ended one of this process' virtual screens (its termination handler ran): a probe's diagnosis of
/// how a released screen goes.
#[doc(hidden)]
pub fn terminations() -> u32 {
    TERMINATIONS.load(Ordering::SeqCst)
}

/// How long macOS takes at most to take a released screen away.
const GONE_WITHIN: Duration = Duration::from_secs(5);

/// The screens' objects released inside a pool of their own, so that nothing of them waits in a pool of the thread.
fn release(monitors: Vec<Monitor>) {
    autoreleasepool(|_| drop(monitors));
}

/// Polls `done` every 50 ms until it holds or `limit` passes. On the main thread the main run loop runs meanwhile
/// instead of the thread sleeping: CoreGraphics finishes some display changes there (the main dispatch queue and its
/// display notifications), which a main thread waiting otherwise would hold up for as long as it waits.
fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> std::result::Result<(), ()> {
    let started = Instant::now();
    loop {
        if done() {
            return Ok(());
        }
        if started.elapsed() > limit {
            return Err(());
        }
        pause(Duration::from_millis(50));
    }
}

/// A short wait: the main run loop run for that long on the main thread, else a sleep.
fn pause(time: Duration) {
    if objc2::MainThreadMarker::new().is_some() {
        let mode = unsafe { kCFRunLoopDefaultMode };
        autoreleasepool(|_| CFRunLoop::run_in_mode(mode, time.as_secs_f64(), false));
    } else {
        std::thread::sleep(time);
    }
}

/// The arrangement of the screens (CoreGraphics' display configuration, for the person's login session only:
/// kCGConfigureForSession, never saved to their settings).
///
/// Each call runs in an autorelease pool of its own, as the virtual screens' messages do (CoreGraphics may hand a
/// virtual screen's object out autoreleased while it configures it).
pub mod topology {
    use std::path::PathBuf;
    use std::time::Duration;

    use objc2::rc::autoreleasepool;

    use objc2_core_graphics::{
        CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration,
        CGConfigureDisplayMirrorOfDisplay, CGConfigureDisplayOrigin, CGConfigureOption,
        CGDirectDisplayID, CGDisplayBounds, CGDisplayConfigRef, CGDisplayIsActive,
        CGDisplayMirrorsDisplay, CGDisplayModelNumber, CGDisplayRestoreColorSyncSettings,
        CGDisplaySerialNumber, CGDisplayVendorNumber, CGError, CGGetOnlineDisplayList,
        CGMainDisplayID, CGRestorePermanentDisplayConfiguration, CGSetDisplayTransferByTable,
        kCGNullDirectDisplay,
    };

    use super::{Error, MonitorInfo, Result, wait_until};
    use crate::layout::{Layout, Placed};

    /// The screens macOS has online (also mirrored and sleeping ones).
    pub fn online() -> Vec<u32> {
        autoreleasepool(|_| online_now())
    }

    fn online_now() -> Vec<u32> {
        let mut ids = [0u32; 32];
        let mut count = 0u32;
        let error =
            unsafe { CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        if error != CGError::Success {
            return Vec::new();
        }
        ids[..(count as usize).min(ids.len())].to_vec()
    }

    pub fn is_online(display: u32) -> bool {
        online().contains(&display)
    }

    /// "vendor-model-serial": the same screen whatever number macOS gives it.
    fn identity(display: CGDirectDisplayID) -> String {
        format!(
            "{}-{}-{}",
            CGDisplayVendorNumber(display),
            CGDisplayModelNumber(display),
            CGDisplaySerialNumber(display)
        )
    }

    fn origin(display: CGDirectDisplayID) -> (i32, i32) {
        let bounds = CGDisplayBounds(display);
        (
            bounds.origin.x.round() as i32,
            bounds.origin.y.round() as i32,
        )
    }

    /// Every online screen but `except` (Queqiao's virtual ones): number, identity, place, mirrored display.
    fn current(except: &[u32]) -> Layout {
        Layout {
            screens: online()
                .into_iter()
                .filter(|id| !except.contains(id))
                .map(|id| Placed {
                    id,
                    identity: identity(id),
                    origin: origin(id),
                    mirror_of: CGDisplayMirrorsDisplay(id),
                })
                .collect(),
        }
    }

    /// The saved layout's file: the person's own (the agent runs as them).
    fn state_file() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
        Some(
            PathBuf::from(home)
                .join("Library/Application Support/Queqiao")
                .join("super_screen_layout.txt"),
        )
    }

    fn saved() -> Option<Layout> {
        Layout::from_text(&std::fs::read_to_string(state_file()?).ok()?)
    }

    /// The layout before Super Screen, written once: while a saved one waits to be put back it stays the one (a second
    /// `only` must not save the mirrored layout over it).
    fn save(except: &[u32]) -> Result<()> {
        if saved().is_some() {
            return Ok(());
        }
        let path = state_file().ok_or("no home folder for the saved screen layout")?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|e| Error(format!("the saved screen layout's folder: {e}")))?;
        }
        std::fs::write(&path, current(except).to_text())
            .map_err(|e| Error(format!("the screen layout could not be saved: {e}")))
    }

    /// A display configuration: `change` adds to it; completed for the session, or cancelled on its error.
    fn configure(change: impl FnOnce(CGDisplayConfigRef) -> Result<()>) -> Result<()> {
        autoreleasepool(|_| configure_now(change))
    }

    fn configure_now(change: impl FnOnce(CGDisplayConfigRef) -> Result<()>) -> Result<()> {
        let mut config: CGDisplayConfigRef = std::ptr::null_mut();
        let error = unsafe { CGBeginDisplayConfiguration(&mut config) };
        if error != CGError::Success || config.is_null() {
            return Err(Error(format!(
                "macOS did not start a display configuration ({})",
                error.0
            )));
        }
        if let Err(error) = change(config) {
            unsafe { CGCancelDisplayConfiguration(config) };
            return Err(error);
        }
        let error =
            unsafe { CGCompleteDisplayConfiguration(config, CGConfigureOption::ForSession) };
        if error != CGError::Success {
            return Err(Error(format!(
                "macOS did not apply the display configuration ({})",
                error.0
            )));
        }
        Ok(())
    }

    fn checked(what: &str, error: CGError) -> Result<()> {
        if error == CGError::Success {
            Ok(())
        } else {
            Err(Error(format!("{what} ({})", error.0)))
        }
    }

    /// Super Screen: every other screen mirrors the virtual one, which is the main screen (the menu bar, the Dock and
    /// every window go to it). The layout before is saved to a file first, to be put back by `restore`.
    pub fn only(m: &MonitorInfo) -> Result<()> {
        save(&[m.display_id])?;
        let virtual_id = m.display_id;
        configure(|config| {
            checked(
                "the virtual screen could not be made the main one",
                unsafe { CGConfigureDisplayOrigin(config, virtual_id, 0, 0) },
            )?;
            for display in online().into_iter().filter(|id| *id != virtual_id) {
                let mirrored = checked(
                    "this Mac's screen could not mirror the virtual one",
                    unsafe { CGConfigureDisplayMirrorOfDisplay(config, display, virtual_id) },
                );
                // A sleeping screen may refuse; it shows nothing now, and when it wakes the agent finds it on
                // (others_active) and makes the virtual screen the only one again.
                if CGDisplayIsActive(display) {
                    mirrored?;
                }
            }
            Ok(())
        })
    }

    /// Whether a screen of this Mac shows anything but the virtual one: on (not asleep) and not mirroring it, or the
    /// virtual one not the main screen (macOS arranged the screens anew: one woke or was plugged in).
    pub fn others_active(m: &MonitorInfo) -> Result<bool> {
        autoreleasepool(|_| others_active_now(m))
    }

    fn others_active_now(m: &MonitorInfo) -> Result<bool> {
        if !is_online(m.display_id) {
            return Err("the virtual screen is not online".into());
        }
        if CGMainDisplayID() != m.display_id {
            return Ok(true);
        }
        Ok(online().into_iter().any(|display| {
            display != m.display_id
                && CGDisplayIsActive(display)
                && CGDisplayMirrorsDisplay(display) != m.display_id
        }))
    }

    /// An extra screen: the virtual one to the right of the others, top edges level, mirroring nothing.
    pub fn extend(m: &MonitorInfo) -> Result<()> {
        let virtual_id = m.display_id;
        let right = online()
            .into_iter()
            .filter(|id| *id != virtual_id && CGDisplayMirrorsDisplay(*id) == kCGNullDirectDisplay)
            .map(|id| {
                let bounds = CGDisplayBounds(id);
                (bounds.origin.x + bounds.size.width).round() as i32
            })
            .max()
            .unwrap_or(0);
        configure(|config| {
            checked("the virtual screen could not stop mirroring", unsafe {
                CGConfigureDisplayMirrorOfDisplay(config, virtual_id, kCGNullDirectDisplay)
            })?;
            checked("the virtual screen could not be placed", unsafe {
                CGConfigureDisplayOrigin(config, virtual_id, right, 0)
            })
        })
    }

    /// This Mac's own screens dark (a gamma table of zeros) or as their colour profiles say again. Only theirs: the
    /// virtual screen and so the captured picture stay as they are. macOS puts every screen's colours back by itself
    /// when this process ends, however it ends.
    pub fn set_dark(m: &MonitorInfo, dark: bool) -> Result<()> {
        autoreleasepool(|_| set_dark_now(m, dark))
    }

    fn set_dark_now(m: &MonitorInfo, dark: bool) -> Result<()> {
        if !dark {
            CGDisplayRestoreColorSyncSettings();
            return Ok(());
        }
        let zeros = [0f32; 2];
        for display in online().into_iter().filter(|id| *id != m.display_id) {
            checked("this Mac's screen could not be darkened", unsafe {
                CGSetDisplayTransferByTable(
                    display,
                    zeros.len() as u32,
                    zeros.as_ptr(),
                    zeros.as_ptr(),
                    zeros.as_ptr(),
                )
            })?;
        }
        Ok(())
    }

    /// Whether a layout waits to be put back (Super Screen is on, or a session ended without putting it back).
    pub fn saved_layout() -> bool {
        saved().is_some()
    }

    /// The saved layout back: each of this Mac's screens where it was, mirroring what it mirrored; any other screen
    /// (a virtual one still there) stops mirroring and goes to the right of them, so the person's own main screen is
    /// the main one again. Nothing is changed where the layout holds already. The file stays until `forget`: once
    /// the virtual screen is gone, `restore` is called again to make sure (macOS arranges the screens anew then).
    pub fn restore() -> Result<()> {
        let Some(layout) = saved() else {
            return Ok(());
        };
        let now = current(&[]).screens;
        if layout.holds(&now) {
            return Ok(());
        }
        let matched = layout.matched(&now);
        let ours: Vec<u32> = matched.iter().map(|(_, id)| *id).collect();
        let right = matched
            .iter()
            .filter(|(placed, _)| placed.mirror_of == 0)
            .map(|(placed, id)| placed.origin.0 + CGDisplayBounds(*id).size.width.round() as i32)
            .max()
            .unwrap_or(0);
        let others: Vec<u32> = now
            .iter()
            .map(|screen| screen.id)
            .filter(|id| !ours.contains(id))
            .collect();
        configure(|config| {
            for (placed, id) in &matched {
                checked("this Mac's screen could not mirror as before", unsafe {
                    CGConfigureDisplayMirrorOfDisplay(config, *id, placed.mirror_of)
                })?;
                if placed.mirror_of == 0 {
                    checked("this Mac's screen could not go back to its place", unsafe {
                        CGConfigureDisplayOrigin(config, *id, placed.origin.0, placed.origin.1)
                    })?;
                }
            }
            for id in &others {
                checked("the virtual screen could not stop mirroring", unsafe {
                    CGConfigureDisplayMirrorOfDisplay(config, *id, kCGNullDirectDisplay)
                })?;
                checked("the virtual screen could not be moved aside", unsafe {
                    CGConfigureDisplayOrigin(config, *id, right, 0)
                })?;
            }
            Ok(())
        })?;
        // macOS applies it in a moment.
        let held = wait_until(Duration::from_secs(2), || {
            layout.holds(&current(&[]).screens)
        });
        if held.is_err() {
            return Err("this Mac's screens did not go back to their places".into());
        }
        Ok(())
    }

    /// The saved layout is put back: its file goes.
    pub fn forget() {
        if let Some(path) = state_file() {
            let _ = std::fs::remove_file(path);
        }
    }

    /// At start-up: a layout a crashed Queqiao left (Super Screen was on) put back, the screens' colours too; where
    /// that fails, the person's permanent display settings. Lines for the log.
    pub fn pending_restore() -> Vec<String> {
        if saved().is_none() {
            return Vec::new();
        }
        CGDisplayRestoreColorSyncSettings();
        let line = match restore() {
            Ok(()) => {
                "the screen layout before Super Screen put back after an earlier session".into()
            }
            Err(error) => {
                CGRestorePermanentDisplayConfiguration();
                format!(
                    "the screen layout before Super Screen not put back ({}): the display settings' own layout instead",
                    error.message()
                )
            }
        };
        forget();
        vec![line]
    }
}
