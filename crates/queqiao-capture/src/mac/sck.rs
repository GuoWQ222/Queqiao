//! Capture through ScreenCaptureKit (macOS 12.3 and later): one `SCStream` per captured screen, its pictures NV12
//! (or BGRA) in IOSurface-backed pixel buffers at the screen's pixel size, at most `fps` a second, few of them queued.
//! - The pointer is left out of the pictures (`showsCursor` off): it travels apart, as on Windows and Linux.
//! - Each picture's frame info says whether it is new (`Complete`, or `Started`: the first after the stream started)
//!   or nothing changed (`Idle`, `Blank`, `Suspended`): only new ones are delivered, with the areas that changed
//!   (`SCStreamFrameInfoDirtyRects`). The others are counted, for the reason a capture that gave no picture reports.
//! - Windows can be left out of the picture by their window numbers (the privacy screen's covers, the agent's banner):
//!   the content filter is made again with them (`updateContentFilter`).
//! - When the stream stops (`stream:didStopWithError:`), capture reports it; the session opens it again.
//!
//! Nothing of ScreenCaptureKit is bound when the program starts: its classes are looked up by name and its frame info
//! keys with dlsym, after the framework is loaded here. So that the program also starts on macOS 11 (no
//! ScreenCaptureKit; capture uses CGDisplayStream there, display_stream.rs), the programs link the framework weakly
//! (`-weak_framework ScreenCaptureKit`, or `-dead_strip_dylibs`: the binding crate names it for the linker).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFString, CFType, CGRect};
use objc2_core_graphics::{CGRectMakeWithDictionaryRepresentation, kCGColorSpaceSRGB};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamErrorCode, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use super::shared::{Delivered, DirtyRect, Shared};
use super::{Error, Result, Surface, qpc_now, runtime};

/// Pictures ScreenCaptureKit may have out at once: the one the agent keeps for the encoder, the newest not yet taken,
/// the one being drawn, and one spare. A pixel buffer still held is not reused, so more would only cost memory.
pub(crate) const QUEUE_DEPTH: isize = 4;

/// How long ScreenCaptureKit's answers are waited for.
const ANSWER: Duration = Duration::from_secs(5);

/// Whether this macOS has ScreenCaptureKit (12.3 and later), loading it on first use.
pub(crate) fn available() -> bool {
    static LOADED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOADED.get_or_init(|| {
        runtime::load_framework(
            c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit",
        ) && AnyClass::get(c"SCStream").is_some()
            && AnyClass::get(c"SCStreamConfiguration").is_some()
    })
}

/// An Objective-C object handed from ScreenCaptureKit's queue to the thread waiting for it: these are snapshots
/// nobody changes, safe to read from any thread.
struct Sendable<T>(T);
unsafe impl<T> Send for Sendable<T> {}

/// The keys of a picture's frame info (looked up: they are ScreenCaptureKit's constants).
struct FrameKeys {
    status: Option<&'static CFString>,
    display_time: Option<&'static CFString>,
    dirty_rects: Option<&'static CFString>,
}

impl FrameKeys {
    fn new() -> FrameKeys {
        FrameKeys {
            status: runtime::constant_string(c"SCStreamFrameInfoStatus"),
            display_time: runtime::constant_string(c"SCStreamFrameInfoDisplayTime"),
            dirty_rects: runtime::constant_string(c"SCStreamFrameInfoDirtyRects"),
        }
    }
}

struct OutputIvars {
    shared: Arc<Shared>,
    keys: FrameKeys,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class has no Drop of its own.
    #[unsafe(super(NSObject))]
    #[name = "QueqiaoScreenCaptureOutput"]
    #[ivars = OutputIvars]
    struct CaptureOutput;

    unsafe impl NSObjectProtocol for CaptureOutput {}

    unsafe impl SCStreamOutput for CaptureOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind == SCStreamOutputType::Screen {
                on_sample(self.ivars(), sample);
            }
        }
    }

    unsafe impl SCStreamDelegate for CaptureOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            let code = error.code();
            let why = format!("ScreenCaptureKit stopped: {}", describe(error));
            // Stopped by the person at the Mac (the menu bar's sharing menu): not started again behind their back.
            let restart = code != SCStreamErrorCode::UserStopped.0;
            self.ivars().shared.stop(why, restart);
        }
    }
);

impl CaptureOutput {
    fn new(shared: Arc<Shared>) -> Retained<CaptureOutput> {
        let this = CaptureOutput::alloc().set_ivars(OutputIvars {
            shared,
            keys: FrameKeys::new(),
        });
        unsafe { objc2::msg_send![super(this), init] }
    }
}

/// A value of a picture's frame info.
fn info_value<'a>(info: &'a CFDictionary, key: Option<&CFString>) -> Option<&'a CFType> {
    let key = key?;
    let value = unsafe { info.value((key as *const CFString).cast()) };
    unsafe { (value as *const CFType).as_ref() }
}

fn info_number(info: &CFDictionary, key: Option<&CFString>) -> Option<i64> {
    info_value(info, key)?.downcast_ref::<CFNumber>()?.as_i64()
}

/// The changed areas (dictionaries of CGRects); empty when they are not given as such.
fn info_dirty(info: &CFDictionary, key: Option<&CFString>) -> Vec<DirtyRect> {
    let Some(list) = info_value(info, key).and_then(|value| value.downcast_ref::<CFArray>()) else {
        return Vec::new();
    };
    let mut rects = Vec::new();
    for index in 0..list.count() {
        let item = unsafe { list.value_at_index(index) } as *const CFType;
        let Some(item) =
            unsafe { item.as_ref() }.and_then(|item| item.downcast_ref::<CFDictionary>())
        else {
            return Vec::new();
        };
        let mut rect = CGRect::default();
        if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(item), &mut rect) } {
            return Vec::new();
        }
        rects.push(DirtyRect {
            left: rect.origin.x.floor() as i32,
            top: rect.origin.y.floor() as i32,
            width: rect.size.width.ceil().max(0.0) as u32,
            height: rect.size.height.ceil().max(0.0) as u32,
        });
    }
    rects
}

/// A picture from ScreenCaptureKit (on the capture queue): delivered if it is new.
fn on_sample(ivars: &OutputIvars, sample: &CMSampleBuffer) {
    let attachments = unsafe { sample.sample_attachments_array(false) };
    let info = attachments.as_deref().and_then(|list| {
        if list.count() == 0 {
            return None;
        }
        let first = unsafe { list.value_at_index(0) } as *const CFType;
        unsafe { first.as_ref() }?.downcast_ref::<CFDictionary>()
    });
    let Some(info) = info else {
        ivars.shared.pass_over("without frame info");
        return;
    };
    // A picture that is new: `Complete`, or `Started` (the first one after the stream started) where it carries one.
    let status = info_number(info, ivars.keys.status);
    if let Some(status) = status
        && status != SCFrameStatus::Complete.0 as i64
        && status != SCFrameStatus::Started.0 as i64
    {
        ivars.shared.pass_over(status_name(status));
        return;
    }
    let Some(image) = (unsafe { sample.image_buffer() }) else {
        ivars.shared.pass_over(match status {
            Some(status) if status == SCFrameStatus::Started.0 as i64 => {
                "started without a picture"
            }
            _ => "without a picture",
        });
        return;
    };
    // When the window server showed it (mach time), on this crate's clock.
    let now = qpc_now();
    let present_qpc = match info_number(info, ivars.keys.display_time) {
        Some(shown) if shown > 0 => (now - runtime::nanos_since(shown as u64) as i64).max(1),
        _ => now,
    };
    ivars.shared.deliver(Delivered {
        surface: Surface::from_pixel_buffer(image),
        present_qpc,
        dirty: info_dirty(info, ivars.keys.dirty_rects),
    });
}

/// A frame status that brings no new picture, by name (`SCFrameStatus`).
fn status_name(status: i64) -> &'static str {
    match status {
        s if s == SCFrameStatus::Idle.0 as i64 => "idle",
        s if s == SCFrameStatus::Blank.0 as i64 => "blank",
        s if s == SCFrameStatus::Suspended.0 as i64 => "suspended",
        s if s == SCFrameStatus::Stopped.0 as i64 => "stopped",
        _ => "of another status",
    }
}

/// An NSError as text: its description and code.
fn describe(error: &NSError) -> String {
    format!("{} (code {})", error.localizedDescription(), error.code())
}

fn describe_pointer(error: *mut NSError) -> String {
    match unsafe { error.as_ref() } {
        Some(error) => describe(error),
        None => "no reason given".into(),
    }
}

/// An error from ScreenCaptureKit, the permission's said plainly.
fn sck_error(what: &str, error: *mut NSError) -> Error {
    let code = unsafe { error.as_ref() }.map(|error| error.code());
    if code == Some(SCStreamErrorCode::UserDeclined.0) {
        return Error::new(super::PERMISSION_MISSING.into());
    }
    Error::restart(format!("{what}: {}", describe_pointer(error)))
}

/// What there is to capture: the screens and the windows (all of them, also those not on screen yet, so a window
/// can be left out before it shows).
fn shareable_content() -> Result<Retained<SCShareableContent>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let answer = match unsafe { Retained::retain(content) } {
                Some(content) => Ok(Sendable(content)),
                None => Err(sck_error("the list of screens", error)),
            };
            let _ = sender.try_send(answer);
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, false, &handler,
        );
    }
    match receiver.recv_timeout(ANSWER) {
        Ok(answer) => answer.map(|content| content.0),
        Err(_) => Err(Error::restart(
            "ScreenCaptureKit gave no list of screens within 5 s".into(),
        )),
    }
}

/// A completion handler's answer: `None` when it is done, else its error.
type Answer = mpsc::Receiver<Option<Sendable<Option<Retained<NSError>>>>>;

/// A completion handler, and where its answer arrives.
fn completion() -> (RcBlock<dyn Fn(*mut NSError)>, Answer) {
    let (sender, receiver) = mpsc::sync_channel(1);
    let handler = RcBlock::new(move |error: *mut NSError| {
        let answer = if error.is_null() {
            None
        } else {
            Some(Sendable(unsafe { Retained::retain(error) }))
        };
        let _ = sender.try_send(answer);
    });
    (handler, receiver)
}

/// Waits for a completion handler's answer.
fn wait_for(what: &str, receiver: &Answer) -> Result<()> {
    match receiver.recv_timeout(ANSWER) {
        Ok(None) => Ok(()),
        Ok(Some(error)) => {
            let pointer = error.0.as_ref().map_or(std::ptr::null_mut(), |error| {
                Retained::as_ptr(error).cast_mut()
            });
            Err(sck_error(what, pointer))
        }
        Err(_) => Err(Error::restart(format!(
            "ScreenCaptureKit: {what}: no answer within 5 s"
        ))),
    }
}

/// The minimum time between pictures for `fps` a second.
fn frame_interval(fps: u32) -> CMTime {
    CMTime {
        value: 1,
        timescale: fps.clamp(1, 240) as i32,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    }
}

/// What a stream is asked for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StreamSettings {
    pub display: u32,
    /// The pictures' size in pixels (the screen's own).
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// The pixel format (`NV12` or `BGRA`).
    pub format: u32,
    /// Draw the pointer into the pictures (only where its shape cannot be read apart).
    pub shows_cursor: bool,
}

pub(crate) struct SckStream {
    stream: Retained<SCStream>,
    display: Retained<SCDisplay>,
    configuration: Retained<SCStreamConfiguration>,
    applied_fps: u32,
    rate_change: Option<(u32, Answer)>,
    retry_rate_after: Option<Instant>,
    _output: Retained<CaptureOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    excluded: BTreeSet<u32>,
}

// The stream's objects are used from the session's thread only, one call at a time; ScreenCaptureKit's own callbacks
// reach only `Shared`.
unsafe impl Send for SckStream {}

impl SckStream {
    /// Starts capturing `settings.display`, leaving the windows `excluded` out.
    pub(crate) fn start(
        settings: StreamSettings,
        excluded: &BTreeSet<u32>,
        shared: Arc<Shared>,
    ) -> Result<SckStream> {
        let content = shareable_content()?;
        let display = unsafe { content.displays() }
            .iter()
            .find(|display| unsafe { display.displayID() } == settings.display)
            .ok_or_else(|| {
                Error::restart(format!(
                    "ScreenCaptureKit does not list display {}",
                    settings.display
                ))
            })?;
        let filter = make_filter(&content, &display, excluded);
        let configuration = unsafe { SCStreamConfiguration::new() };
        unsafe {
            // Keep the compositor responsible for mapping EDR content into our SDR stream.
            // Older systems only offer SDR and do not implement this selector.
            if configuration.respondsToSelector(objc2::sel!(setCaptureDynamicRange:)) {
                configuration
                    .setCaptureDynamicRange(objc2_screen_capture_kit::SCCaptureDynamicRange::SDR);
            }
            configuration.setWidth(settings.width as usize);
            configuration.setHeight(settings.height as usize);
            configuration.setMinimumFrameInterval(frame_interval(settings.fps));
            configuration.setQueueDepth(QUEUE_DEPTH);
            configuration.setPixelFormat(settings.format);
            configuration.setShowsCursor(settings.shows_cursor);
            // BT.709 into YUV, from sRGB: what every encoder and viewer of Queqiao takes (a P3 screen's colours are
            // matched into sRGB instead of being read as if they were).
            if let Some(matrix) =
                runtime::constant_string(c"kCGDisplayStreamYCbCrMatrix_ITU_R_709_2")
                    .or_else(|| runtime::constant_string(c"kCVImageBufferYCbCrMatrix_ITU_R_709_2"))
            {
                configuration.setColorMatrix(matrix);
            }
            configuration.setColorSpaceName(kCGColorSpaceSRGB);
        }
        let output = CaptureOutput::new(shared);
        let queue = DispatchQueue::new("queqiao.capture", None);
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };
        unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Screen,
                Some(&queue),
            )
        }
        .map_err(|error| {
            sck_error(
                "adding the stream's output",
                Retained::as_ptr(&error).cast_mut(),
            )
        })?;
        let (handler, receiver) = completion();
        unsafe { stream.startCaptureWithCompletionHandler(Some(&*handler)) };
        wait_for("starting the capture", &receiver)?;
        Ok(SckStream {
            stream,
            display,
            configuration,
            applied_fps: settings.fps,
            rate_change: None,
            retry_rate_after: None,
            _output: output,
            _queue: queue,
            excluded: excluded.clone(),
        })
    }

    /// At most `fps` pictures a second from now on (no new stream).
    pub(crate) fn set_frame_rate(&mut self, fps: u32) -> Result<()> {
        // Completion runs on an Apple queue. Never wait on the input/capture thread,
        // and submit only the newest target after an outstanding update completes.
        if let Some((submitted, answer)) = &self.rate_change {
            match answer.try_recv() {
                Ok(None) => self.applied_fps = *submitted,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                _ => {
                    self.rate_change = None;
                    self.retry_rate_after = Some(Instant::now() + Duration::from_secs(2));
                    return Err(Error::new("ScreenCaptureKit could not update the capture rate".into()));
                }
            }
            self.rate_change = None;
        }
        if self.applied_fps == fps || self.retry_rate_after.is_some_and(|until| Instant::now() < until) {
            return Ok(());
        }
        unsafe {
            self.configuration
                .setMinimumFrameInterval(frame_interval(fps));
        }
        let (handler, receiver) = completion();
        unsafe {
            self.stream
                .updateConfiguration_completionHandler(&self.configuration, Some(&*handler))
        };
        self.rate_change = Some((fps, receiver));
        Ok(())
    }

    /// Leaves the windows `excluded` out of the picture from now on (no new stream).
    pub(crate) fn exclude(&mut self, excluded: &BTreeSet<u32>) -> Result<()> {
        if *excluded == self.excluded {
            return Ok(());
        }
        let content = shareable_content()?;
        let filter = make_filter(&content, &self.display, excluded);
        let (handler, receiver) = completion();
        unsafe {
            self.stream
                .updateContentFilter_completionHandler(&filter, Some(&*handler))
        };
        wait_for("leaving windows out", &receiver)?;
        self.excluded = excluded.clone();
        Ok(())
    }
}

impl Drop for SckStream {
    fn drop(&mut self) {
        let (handler, receiver) = completion();
        unsafe {
            self.stream
                .stopCaptureWithCompletionHandler(Some(&*handler))
        };
        // Stopping takes a moment; a stream that does not answer is let go anyway.
        let _ = receiver.recv_timeout(Duration::from_secs(1));
    }
}

/// The filter for `display` without the windows `excluded` (those ScreenCaptureKit lists; window numbers are
/// `NSWindow.windowNumber`, the same as `CGWindowID`).
fn make_filter(
    content: &SCShareableContent,
    display: &SCDisplay,
    excluded: &BTreeSet<u32>,
) -> Retained<SCContentFilter> {
    let windows: Vec<Retained<SCWindow>> = unsafe { content.windows() }
        .iter()
        .filter(|window| excluded.contains(&unsafe { window.windowID() }))
        .collect();
    let windows = NSArray::from_retained_slice(&windows);
    unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            &windows,
        )
    }
}
