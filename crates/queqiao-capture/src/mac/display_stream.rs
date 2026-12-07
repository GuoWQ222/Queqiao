//! Capture through CGDisplayStream, for macOS 11 to 12.2 (no ScreenCaptureKit), the lock screen of macOS 13 and
//! earlier, and macOS 12 and 13 where ScreenCaptureKit gave no picture (mod.rs): the window server writes the screen's
//! changes into IOSurfaces at up to `fps` a second, with the areas that changed. Its functions are looked up while
//! running (Apple deprecated them in macOS 14 and may remove them; ScreenCaptureKit is used wherever it exists). It
//! cannot leave single windows out of the picture.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect,
};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_core_video::{CVPixelBuffer, CVPixelBufferCreateWithIOSurface, kCVReturnSuccess};
use objc2_io_surface::IOSurfaceRef;

use super::sck::{QUEUE_DEPTH, StreamSettings};
use super::shared::{Delivered, DirtyRect, Shared};
use super::{Error, Result, Surface, qpc_now, runtime};

type CreateFn = unsafe extern "C" fn(
    display: u32,
    width: usize,
    height: usize,
    format: i32,
    properties: *const c_void,
    queue: *const c_void,
    handler: *const c_void,
) -> *mut c_void;
type StartStopFn = unsafe extern "C" fn(stream: *mut c_void) -> i32;
type RectsFn =
    unsafe extern "C" fn(update: *const c_void, kind: i32, count: *mut usize) -> *const CGRect;

/// kCGDisplayStreamFrameStatusFrameComplete: a picture with changes.
const FRAME_COMPLETE: i32 = 0;
/// kCGDisplayStreamUpdateDirtyRects: what was drawn or moved.
const DIRTY_RECTS: i32 = 2;

/// CGDisplayStream's functions, where this macOS has them.
struct Functions {
    create: CreateFn,
    start: StartStopFn,
    stop: StartStopFn,
    rects: RectsFn,
}

fn functions() -> Option<Functions> {
    let create = runtime::symbol(c"CGDisplayStreamCreateWithDispatchQueue")?;
    let start = runtime::symbol(c"CGDisplayStreamStart")?;
    let stop = runtime::symbol(c"CGDisplayStreamStop")?;
    let rects = runtime::symbol(c"CGDisplayStreamUpdateGetRects")?;
    Some(unsafe {
        Functions {
            create: std::mem::transmute::<*mut c_void, CreateFn>(create),
            start: std::mem::transmute::<*mut c_void, StartStopFn>(start),
            stop: std::mem::transmute::<*mut c_void, StartStopFn>(stop),
            rects: std::mem::transmute::<*mut c_void, RectsFn>(rects),
        }
    })
}

/// An IOSurface the window server lent: held (its use count raised) until the last picture made from it is gone, so
/// the window server does not write the next frame into it meanwhile.
pub(crate) struct HeldSurface(CFRetained<IOSurfaceRef>);

impl HeldSurface {
    fn new(surface: &IOSurfaceRef) -> HeldSurface {
        surface.increment_use_count();
        HeldSurface(CFRetained::from(surface))
    }
}

impl Drop for HeldSurface {
    fn drop(&mut self) {
        self.0.decrement_use_count();
    }
}

unsafe impl Send for HeldSurface {}
unsafe impl Sync for HeldSurface {}

/// One frame's changed areas.
fn dirty_rects(functions: &Functions, update: *const c_void) -> Vec<DirtyRect> {
    if update.is_null() {
        return Vec::new();
    }
    let mut count = 0usize;
    let rects = unsafe { (functions.rects)(update, DIRTY_RECTS, &mut count) };
    if rects.is_null() {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(rects, count) }
        .iter()
        .map(|rect| DirtyRect {
            left: rect.origin.x.floor() as i32,
            top: rect.origin.y.floor() as i32,
            width: rect.size.width.ceil().max(0.0) as u32,
            height: rect.size.height.ceil().max(0.0) as u32,
        })
        .collect()
}

/// A frame's IOSurface as a pixel buffer, held as long as the picture is.
fn picture(surface: *mut c_void) -> Option<Surface> {
    let surface = unsafe { (surface as *const IOSurfaceRef).as_ref() }?;
    let held = Arc::new(HeldSurface::new(surface));
    let mut buffer: *mut CVPixelBuffer = std::ptr::null_mut();
    let status = unsafe {
        CVPixelBufferCreateWithIOSurface(None, surface, None, NonNull::from(&mut buffer))
    };
    let buffer = NonNull::new(buffer).filter(|_| status == kCVReturnSuccess)?;
    Some(Surface::holding(
        unsafe { CFRetained::from_raw(buffer) },
        held,
    ))
}

pub(crate) struct DisplayStream {
    stream: NonNull<c_void>,
    stop: StartStopFn,
    _handler: RcBlock<dyn Fn(i32, u64, *mut c_void, *const c_void)>,
    _queue: DispatchRetained<DispatchQueue>,
}

// Used from the session's thread only; the window server's callbacks reach only `Shared`.
unsafe impl Send for DisplayStream {}

impl DisplayStream {
    pub(crate) fn start(settings: StreamSettings, shared: Arc<Shared>) -> Result<DisplayStream> {
        let functions = functions().ok_or_else(|| {
            Error::new("this macOS has neither ScreenCaptureKit nor CGDisplayStream".into())
        })?;
        let (create, start, stop) = (functions.create, functions.start, functions.stop);
        let properties = properties(settings);
        let handler = RcBlock::new(
            move |status: i32, display_time: u64, surface: *mut c_void, update: *const c_void| {
                if status != FRAME_COMPLETE {
                    shared.pass_over(match status {
                        1 => "idle",
                        2 => "blank",
                        3 => "stopped",
                        _ => "of another status",
                    });
                    return;
                }
                let Some(surface) = picture(surface) else {
                    shared.pass_over("without a picture");
                    return;
                };
                let now = qpc_now();
                shared.deliver(Delivered {
                    surface,
                    present_qpc: (now - runtime::nanos_since(display_time) as i64).max(1),
                    dirty: dirty_rects(&functions, update),
                });
            },
        );
        let queue = DispatchQueue::new("queqiao.capture", None);
        let stream = unsafe {
            create(
                settings.display,
                settings.width as usize,
                settings.height as usize,
                settings.format as i32,
                CFRetained::as_ptr(&properties).as_ptr().cast(),
                (&*queue as *const DispatchQueue).cast(),
                (&*handler as *const block2::Block<_>).cast(),
            )
        };
        let stream = NonNull::new(stream).ok_or_else(|| {
            Error::restart(format!(
                "CGDisplayStream refused display {} at {}x{}",
                settings.display, settings.width, settings.height
            ))
        })?;
        let this = DisplayStream {
            stream,
            stop,
            _handler: handler,
            _queue: queue,
        };
        let status = unsafe { start(this.stream.as_ptr()) };
        if status != 0 {
            return Err(Error::restart(format!("CGDisplayStreamStart: {status}")));
        }
        Ok(this)
    }
}

impl Drop for DisplayStream {
    fn drop(&mut self) {
        unsafe {
            (self.stop)(self.stream.as_ptr());
            // The stream is a CF object made by a Create function: this releases it.
            drop(CFRetained::from_raw(self.stream.cast::<CFType>()));
        }
    }
}

/// The stream's options: the rate, the queue, the pointer, BT.709 and sRGB (as ScreenCaptureKit is asked).
fn properties(settings: StreamSettings) -> CFRetained<CFDictionary<CFString, CFType>> {
    let mut keys: Vec<&CFString> = Vec::new();
    let mut values: Vec<CFRetained<CFType>> = Vec::new();
    let mut add = |name: &std::ffi::CStr, value: CFRetained<CFType>| {
        if let Some(key) = runtime::constant_string(name) {
            keys.push(key);
            values.push(value);
        }
    };
    add(
        c"kCGDisplayStreamMinimumFrameTime",
        CFNumber::new_f64(1.0 / f64::from(settings.fps.clamp(1, 240))).into(),
    );
    add(
        c"kCGDisplayStreamQueueDepth",
        CFNumber::new_i32(QUEUE_DEPTH as i32).into(),
    );
    add(
        c"kCGDisplayStreamShowCursor",
        CFRetained::<CFBoolean>::from(CFBoolean::new(settings.shows_cursor)).into(),
    );
    if let Some(matrix) = runtime::constant_string(c"kCGDisplayStreamYCbCrMatrix_ITU_R_709_2") {
        add(
            c"kCGDisplayStreamYCbCrMatrix",
            CFRetained::<CFString>::from(matrix).into(),
        );
    }
    if let Some(space) = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })) {
        add(c"kCGDisplayStreamColorSpace", space.into());
    }
    let values: Vec<&CFType> = values.iter().map(|value| &**value).collect();
    CFDictionary::from_slices(&keys, &values)
}
