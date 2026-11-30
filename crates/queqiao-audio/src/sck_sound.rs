//! The Mac's own sound (what its programs play) through ScreenCaptureKit, macOS 13 and later: a stream of its own
//! that wants the sound only (its picture is the smallest a stream may have, one frame a second, never used), at 48
//! kHz stereo, leaving out Queqiao's own sound (the viewer's microphone played into the virtual one) unless a test
//! tone of its own plays (coreaudio.rs's OwnSound; the stream opens again when that changes).
//! It needs the "Screen & System Audio Recording" permission, as the screen's capture does. Below macOS 13 there is
//! no system sound to capture, and the error says so.
//!
//! The sample handler runs on a dispatch queue of its own and fills a ring (ring.rs) that `read` drains; a stream the
//! system stops (the permission taken away, the display gone) reports the reason at the next `read`, and the capture
//! opens it again. The stream has a picture output too (its pictures only counted): a stream without one may give no
//! sound. [`SystemSound::report`] says what came, for probes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioStreamBasicDescription};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMSampleBuffer, CMTime,
    CMTimeFlags, kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
};
use objc2_foundation::{
    NSArray, NSError, NSObject, NSObjectProtocol, NSOperatingSystemVersion, NSProcessInfo,
};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamOutput, SCStreamOutputType,
};

use crate::coreaudio::own_sound_wanted;
use crate::ring::{Resampler, Ring, to_stereo};
use crate::{CHANNELS, SAMPLE_RATE};

/// How long the system may take to list the screens and to start the stream.
const START_LIMIT: Duration = Duration::from_secs(5);

/// What the sample handler shares with the stream's owner.
struct Shared {
    /// Interleaved 48 kHz stereo not read yet (a second at most: older is dropped when nobody reads).
    ring: Mutex<Ring>,
    /// Why the system stopped the stream, once it has.
    stopped: Mutex<Option<String>>,
    /// The rate the system delivers, when not 48 kHz, and its resampler.
    resampler: Mutex<Option<(f64, Resampler)>>,
    /// What came, for reports.
    counts: Counts,
}

#[derive(Default)]
struct Counts {
    pictures: AtomicU64,
    sounds: AtomicU64,
    /// Frames of sound taken into the ring, and how many of them were not silent.
    frames: AtomicU64,
    loud: AtomicU64,
    /// The first sound format seen, and the last reason a sound buffer was not taken.
    format: Mutex<Option<String>>,
    skipped: Mutex<Option<String>>,
    /// How the samples were read (the buffer list, or the data itself and why).
    path: Mutex<Option<String>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "QueqiaoSystemSoundOutput"]
    #[ivars = Arc<Shared>]
    struct SoundOutput;

    unsafe impl NSObjectProtocol for SoundOutput {}

    unsafe impl SCStreamOutput for SoundOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            let shared = self.ivars();
            if kind == SCStreamOutputType::Audio {
                shared.counts.sounds.fetch_add(1, Ordering::Relaxed);
                if let Err(reason) = take(shared, sample_buffer)
                    && let Ok(mut skipped) = shared.counts.skipped.lock()
                {
                    *skipped = Some(reason);
                }
            } else {
                shared.counts.pictures.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    unsafe impl SCStreamDelegate for SoundOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop(&self, _stream: &SCStream, error: &NSError) {
            if let Ok(mut stopped) = self.ivars().stopped.lock() {
                *stopped = Some(describe(error));
            }
        }
    }
);

impl SoundOutput {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        unsafe { msg_send![super(this), init] }
    }
}

/// What a system sound stream gave (see [`SystemSound::report`]).
#[derive(Clone, Debug, Default)]
pub struct SoundCounts {
    pub pictures: u64,
    pub sounds: u64,
    pub frames: u64,
    pub loud: u64,
    pub format: Option<String>,
    pub skipped: Option<String>,
    /// How the samples were read.
    pub path: Option<String>,
    pub stopped: Option<String>,
    pub includes_own: bool,
}

/// The system's sound, captured until dropped.
pub(crate) struct SystemSound {
    stream: Retained<SCStream>,
    _output: Retained<SoundOutput>,
    /// The queue the samples come on (kept for the stream's life).
    _queue: DispatchRetained<DispatchQueue>,
    shared: Arc<Shared>,
    /// Whether this process's own sound is in it.
    own: bool,
}

impl SystemSound {
    pub(crate) fn start() -> Result<SystemSound, String> {
        let version = NSProcessInfo::processInfo().operatingSystemVersion();
        let wanted = NSOperatingSystemVersion {
            majorVersion: 13,
            minorVersion: 0,
            patchVersion: 0,
        };
        if !NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(wanted) {
            return Err(format!(
                "the Mac's sound can be captured from macOS 13 on (this is {}.{})",
                version.majorVersion, version.minorVersion
            ));
        }
        let own = own_sound_wanted();
        let content = shareable_content()?;
        let display = unsafe { content.displays() }
            .firstObject()
            .ok_or("the Mac's sound: no screen to capture it with")?;
        let filter = unsafe {
            SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::new(),
            )
        };
        let configuration = unsafe { SCStreamConfiguration::new() };
        unsafe {
            configuration.setCapturesAudio(true);
            configuration.setExcludesCurrentProcessAudio(!own);
            configuration.setSampleRate(SAMPLE_RATE as isize);
            configuration.setChannelCount(CHANNELS as isize);
            // The picture is not used: as small and as rare as a stream allows.
            configuration.setWidth(2);
            configuration.setHeight(2);
            configuration.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: 1,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            configuration.setShowsCursor(false);
        }
        let shared = Arc::new(Shared {
            ring: Mutex::new(Ring::new(SAMPLE_RATE as usize * CHANNELS)),
            stopped: Mutex::new(None),
            resampler: Mutex::new(None),
            counts: Counts::default(),
        });
        let output = SoundOutput::new(shared.clone());
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };
        let queue = DispatchQueue::new("queqiao.system-sound", None);
        for kind in [SCStreamOutputType::Audio, SCStreamOutputType::Screen] {
            unsafe {
                stream.addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    kind,
                    Some(&queue),
                )
            }
            .map_err(|error| format!("the Mac's sound: {}", describe(&error)))?;
        }
        let (sender, started) = mpsc::channel();
        let handler = RcBlock::new(move |error: *mut NSError| {
            let _ = sender.send(unsafe { error.as_ref() }.map(describe));
        });
        unsafe { stream.startCaptureWithCompletionHandler(Some(&handler)) };
        match started.recv_timeout(START_LIMIT) {
            Ok(None) => Ok(SystemSound {
                stream,
                _output: output,
                _queue: queue,
                shared,
                own,
            }),
            Ok(Some(error)) => Err(format!("the Mac's sound: {error}")),
            Err(_) => Err("the Mac's sound: the capture did not start".into()),
        }
    }

    /// What the stream gave so far: pictures, sound buffers, frames of sound (and how many not silent), the format,
    /// and why sound was not taken if it was not.
    pub(crate) fn report(&self) -> SoundCounts {
        let counts = &self.shared.counts;
        let text =
            |value: &Mutex<Option<String>>| value.lock().ok().and_then(|value| value.clone());
        SoundCounts {
            pictures: counts.pictures.load(Ordering::Relaxed),
            sounds: counts.sounds.load(Ordering::Relaxed),
            frames: counts.frames.load(Ordering::Relaxed),
            loud: counts.loud.load(Ordering::Relaxed),
            format: text(&counts.format),
            skipped: text(&counts.skipped),
            path: text(&counts.path),
            stopped: text(&self.shared.stopped),
            includes_own: self.own,
        }
    }

    /// What came since the last call (interleaved stereo at 48 kHz).
    pub(crate) fn read(&self, out: &mut Vec<f32>) -> Result<(), String> {
        if let Some(error) = self
            .shared
            .stopped
            .lock()
            .ok()
            .and_then(|stopped| stopped.clone())
        {
            return Err(format!("the system stopped it: {error}"));
        }
        if own_sound_wanted() != self.own {
            return Err("Queqiao's own test tone started or stopped".into());
        }
        if let Ok(mut ring) = self.shared.ring.lock() {
            ring.drain_into(out);
        }
        Ok(())
    }
}

impl Drop for SystemSound {
    fn drop(&mut self) {
        let (sender, stopped) = mpsc::channel();
        let handler = RcBlock::new(move |_error: *mut NSError| {
            let _ = sender.send(());
        });
        unsafe { self.stream.stopCaptureWithCompletionHandler(Some(&handler)) };
        let _ = stopped.recv_timeout(Duration::from_secs(1));
    }
}

/// The screens, windows and programs this process may capture (an error without the permission).
fn shareable_content() -> Result<Retained<SCShareableContent>, String> {
    let (sender, listed) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = match unsafe { Retained::retain(content) } {
                Some(content) => Ok(content),
                None => Err(unsafe { error.as_ref() }
                    .map(describe)
                    .unwrap_or_else(|| "no answer".into())),
            };
            let _ = sender.send(result);
        },
    );
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    listed
        .recv_timeout(START_LIMIT)
        .map_err(|_| "the Mac's sound: the system did not list the screens".to_string())?
        .map_err(|error| {
            format!(
                "the Mac's sound needs the Screen & System Audio Recording permission (System Settings > Privacy & Security): {error}"
            )
        })
}

fn describe(error: &NSError) -> String {
    error.localizedDescription().to_string()
}

/// Takes one sample buffer's sound into the ring, interleaved, at 48 kHz; why not when it cannot.
fn take(shared: &Shared, sample_buffer: &CMSampleBuffer) -> Result<(), String> {
    let format =
        unsafe { sample_buffer.format_description() }.ok_or("a sound buffer without a format")?;
    let description: Option<&AudioStreamBasicDescription> =
        unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&format).as_ref() };
    let description = description
        .copied()
        .ok_or("a sound buffer without an audio format")?;
    const FLOAT: u32 = 0x1;
    const NON_INTERLEAVED: u32 = 0x20;
    if let Ok(mut seen) = shared.counts.format.lock()
        && seen.is_none()
    {
        *seen = Some(format!(
            "{} Hz, {} channels, {} bits, flags {:#x}",
            description.mSampleRate,
            description.mChannelsPerFrame,
            description.mBitsPerChannel,
            description.mFormatFlags
        ));
    }
    if description.mFormatFlags & FLOAT == 0 || description.mBitsPerChannel != 32 {
        return Err("sound not in 32-bit float".into());
    }
    let channels = description.mChannelsPerFrame.max(1) as usize;
    let planar = description.mFormatFlags & NON_INTERLEAVED != 0;
    let mut interleaved = Vec::new();
    let path = match from_buffer_list(sample_buffer, channels, planar, &mut interleaved) {
        Ok(()) => "its buffer list".to_string(),
        Err(status) => {
            // The samples themselves, as the block buffer holds them (each channel's after the other's, when
            // planar).
            interleaved.clear();
            from_data(sample_buffer, channels, planar, &mut interleaved).map_err(|error| {
                format!("its samples unreadable (buffer list: status {status}; data: {error})")
            })?;
            format!("its data (the buffer list gave status {status})")
        }
    };
    if let Ok(mut taken) = shared.counts.path.lock()
        && taken.is_none()
    {
        *taken = Some(path);
    }
    let rate = description.mSampleRate;
    let mut resampled = Vec::new();
    let samples = if (rate - f64::from(SAMPLE_RATE)).abs() < 1.0 {
        &interleaved
    } else {
        let Ok(mut resampler) = shared.resampler.lock() else {
            return Err("the resampler broke".into());
        };
        if resampler.as_ref().is_none_or(|(at, _)| *at != rate) {
            *resampler = Some((rate, Resampler::new(rate, f64::from(SAMPLE_RATE))));
        }
        let Some((_, resampler)) = resampler.as_mut() else {
            return Err("the resampler broke".into());
        };
        resampler.process(&interleaved, &mut resampled);
        &resampled
    };
    let frames = samples.len() / CHANNELS;
    shared
        .counts
        .frames
        .fetch_add(frames as u64, Ordering::Relaxed);
    let loud = samples
        .as_chunks::<CHANNELS>()
        .0
        .iter()
        .filter(|frame| frame.iter().any(|sample| sample.abs() > 1e-4))
        .count();
    shared.counts.loud.fetch_add(loud as u64, Ordering::Relaxed);
    if let Ok(mut ring) = shared.ring.lock() {
        ring.push_dropping_oldest(samples);
    }
    Ok(())
}

/// The samples through the sample buffer's AudioBufferList, made as large as it says it needs (one buffer per
/// channel when planar: ScreenCaptureKit's stereo is), as interleaved stereo; the status when it gives none.
fn from_buffer_list(
    sample_buffer: &CMSampleBuffer,
    channels: usize,
    planar: bool,
    out: &mut Vec<f32>,
) -> Result<(), i32> {
    let mut needed = 0usize;
    let status = unsafe {
        sample_buffer.audio_buffer_list_with_retained_block_buffer(
            &mut needed,
            std::ptr::null_mut(),
            0,
            None,
            None,
            0,
            std::ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(status);
    }
    // In u64s: the list holds pointers, so it is kept 8-byte aligned.
    let mut storage = vec![0u64; needed.div_ceil(8).max(size_of::<AudioBufferList>() / 8)];
    let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
    let status = unsafe {
        sample_buffer.audio_buffer_list_with_retained_block_buffer(
            std::ptr::null_mut(),
            storage.as_mut_ptr().cast::<AudioBufferList>(),
            storage.len() * 8,
            None,
            None,
            kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            &mut block,
        )
    };
    // The block holds the samples until it is released (here, at the end).
    let _block = std::ptr::NonNull::new(block).map(|block| unsafe { CFRetained::from_raw(block) });
    if status != 0 {
        return Err(status);
    }
    let list = storage.as_ptr().cast::<AudioBufferList>();
    let room = (storage.len() * 8 - std::mem::offset_of!(AudioBufferList, mBuffers))
        / size_of::<AudioBuffer>();
    let count = (unsafe { (*list).mNumberBuffers } as usize).min(room);
    let buffers = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*list).mBuffers).cast::<AudioBuffer>(),
            count,
        )
    };
    let floats = |buffer: &AudioBuffer| -> &[f32] {
        if buffer.mData.is_null() {
            return &[];
        }
        unsafe {
            std::slice::from_raw_parts(
                buffer.mData.cast::<f32>(),
                buffer.mDataByteSize as usize / 4,
            )
        }
    };
    match buffers {
        [] => {}
        // One buffer per channel: left and right (a single channel on both sides).
        [left, rest @ ..] if planar => {
            let left = floats(left);
            let right = rest.first().map_or(left, floats);
            out.reserve(left.len() * 2);
            for (l, r) in left.iter().zip(right) {
                out.extend([*l, *r]);
            }
        }
        [all, ..] => to_stereo(floats(all), channels, false, out),
    }
    Ok(())
}

/// The samples copied out of the sample buffer's data, as interleaved stereo.
fn from_data(
    sample_buffer: &CMSampleBuffer,
    channels: usize,
    planar: bool,
    out: &mut Vec<f32>,
) -> Result<(), String> {
    let block = unsafe { sample_buffer.data_buffer() }.ok_or("none")?;
    let length = unsafe { block.data_length() } / 4;
    if length == 0 {
        return Err("empty".into());
    }
    let mut raw = vec![0f32; length];
    let status = unsafe {
        block.copy_data_bytes(0, length * 4, std::ptr::NonNull::from(&mut raw[..]).cast())
    };
    if status != 0 {
        return Err(format!("status {status}"));
    }
    to_stereo(&raw, channels, planar, out);
    Ok(())
}
