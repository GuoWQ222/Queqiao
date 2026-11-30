//! VideoToolbox's hardware encoder on macOS (Apple silicon's media engine, Intel Macs' Quick Sync or T2): H.264 and
//! H.265, set up as Queqiao's other encoders are (nvenc_core.rs, mf.rs):
//! - hardware required (`RequireHardwareAcceleratedVideoEncoder`); H.264 with low-latency rate control (macOS 11.3 and
//!   later: frames come out at once, the rate is held frame by frame);
//! - real time, no frame reordering (no B-frames), Main profiles at an automatic level (Main 10 for 10-bit H.265);
//! - the average bitrate with a hard limit over one second (1.5 times it, as is usual for real-time video), the
//!   expected frame rate, speed before quality;
//! - no keyframe by schedule: the first, and those asked for (`keyframe` on `encode`: a viewer after a loss); the
//!   longest interval VideoToolbox is given is an hour, as "no limit" lets it choose its own;
//! - the bitrate and frame rate change on the running session;
//! - BT.709 in the stream's colour description, as the captured NV12 is.
//!
//! The output is Annex B: each NAL unit after a start code, the parameter sets (SPS, PPS; for H.265 also VPS) before
//! each keyframe, as the rest of the pipeline expects. Pictures go in as IOSurface-backed pixel buffers, the capture's
//! own without a copy. `encode` waits for its frame (VideoToolbox answers on a thread of its own), so it returns the
//! frame it was given, as the Linux encoders do; an encoder that holds frames back is made to complete them
//! ([`Holding`]).

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMTimeFlags, CMVideoCodecType,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMVideoCodecType_H264,
    kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunction_ITU_R_709_2,
    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionCopyProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AllowOpenGOP,
    kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_ColorPrimaries,
    kVTCompressionPropertyKey_DataRateLimits, kVTCompressionPropertyKey_ExpectedFrameRate,
    kVTCompressionPropertyKey_MaxFrameDelayCount, kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_RealTime, kVTCompressionPropertyKey_TransferFunction,
    kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,
    kVTCompressionPropertyKey_YCbCrMatrix, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTProfileLevel_H264_Main_AutoLevel, kVTProfileLevel_HEVC_Main_AutoLevel,
    kVTProfileLevel_HEVC_Main10_AutoLevel,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};
use queqiao_capture::{NV12, P010, Surface, sized_attributes};

use crate::annexb;
use crate::config::{EncodedFrame, EncoderConfig};
use crate::format::{Codec, EncodeFormat};
use crate::mac_cf::{boolean, constant, dictionary, float, number, set_property};

/// How long `encode` waits for its frame to come out (a 4K keyframe takes some 10 ms) before it has the encoder complete
/// it; the first frame longer, as the encoder warms up.
const OUTPUT_WAIT: Duration = Duration::from_millis(200);
const FIRST_OUTPUT_WAIT: Duration = Duration::from_millis(1000);

const POISONED: &str = "VideoToolbox: the output's lock is poisoned";

/// The longest gap between keyframes VideoToolbox is told of: an hour (see the module's notes).
const KEYFRAME_SECONDS: u32 = 3600;

/// The hard limit over one second, as a share of the average bitrate.
const PEAK_SHARE: f64 = 1.5;

/// Frames that came out, filled by VideoToolbox's callback.
struct Output {
    codec: Codec,
    state: Mutex<OutputState>,
    finished: Condvar,
}

#[derive(Default)]
struct OutputState {
    frames: Vec<EncodedFrame>,
    /// Callbacks so far (one per frame given, made or dropped).
    done: u64,
    error: Option<String>,
}

pub(crate) struct VtEncoder {
    /// Invalidated in `drop` before `output` goes: no callback comes after.
    session: CFRetained<VTCompressionSession>,
    output: Box<Output>,
    format: EncodeFormat,
    name: String,
    refused: Vec<&'static str>,
    submitted: u64,
    /// How frames the encoder holds back are got out (see [`Holding`]).
    holding: Holding,
    /// Frames in a row that did not come out in time.
    overdue: u32,
    /// The last call had the encoder complete its frame.
    completed: bool,
    /// Completing a frame was seen to make the next one a keyframe: never completed each.
    completion_makes_keyframes: bool,
    /// Keyframes nobody asked for (after the first frame): what the session pays for at a keyframe's size.
    unasked_keyframes: u32,
    fps: u32,
}

/// How the frames an encoder holds back are got out. VideoToolbox's encoders set up for real time put out each frame
/// at once; the H.265 encoder of a macOS 15 virtual machine (CI) held each one until the next came, which would keep a
/// still screen's last change from ever going out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holding {
    /// It holds none: `encode` waits for its own frame (a frame overdue once is completed, that one alone).
    None,
    /// Frames were overdue twice in a row: each is completed (`VTCompressionSessionCompleteFrames`) right after it is
    /// given.
    CompleteEach,
    /// It holds them, and completing one made the next a keyframe (every frame would be one): each frame comes out
    /// with the next call.
    OneLate,
}

// A compression session may be used from any thread, one call at a time; the callback reaches only `Output`.
unsafe impl Send for VtEncoder {}

impl VtEncoder {
    /// Opens the hardware encoder for `config` (its size, rate, bitrate and format).
    pub(crate) fn open(config: &EncoderConfig) -> Result<VtEncoder, String> {
        let format = config.format;
        if format.chroma444 {
            return Err("VideoToolbox: no 4:4:4 encoder (Main, Main 10 and 4:2:2 only)".into());
        }
        if format.ten_bit && format.codec == Codec::H264 {
            return Err("VideoToolbox: no 10-bit H.264".into());
        }
        // Low-latency rate control for H.264 where this macOS has it; without it if the encoder refuses it.
        let low_latency = (format.codec == Codec::H264)
            .then(|| constant(c"kVTVideoEncoderSpecification_EnableLowLatencyRateControl"))
            .flatten();
        let mut refused = Vec::new();
        let (session, output) = match low_latency {
            Some(key) => match create(config, Some(key)) {
                Ok(made) => made,
                Err(_) => {
                    refused.push("low-latency rate control");
                    create(config, None)?
                }
            },
            None => create(config, None)?,
        };
        let mut encoder = VtEncoder {
            session,
            output,
            format,
            name: String::new(),
            refused,
            submitted: 0,
            holding: Holding::None,
            overdue: 0,
            completed: false,
            completion_makes_keyframes: false,
            unasked_keyframes: 0,
            fps: config.fps.max(1),
        };
        encoder.configure(config, low_latency.is_some());
        let status = unsafe { encoder.session.prepare_to_encode_frames() };
        if status != 0 {
            return Err(format!(
                "VideoToolbox refused {}x{} {}: {status}",
                config.width,
                config.height,
                format.name()
            ));
        }
        let hardware = copy_boolean(&encoder.session, unsafe {
            kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder
        });
        if hardware == Some(false) {
            return Err("VideoToolbox gave a software encoder".into());
        }
        encoder.name = format!(
            "VideoToolbox {} (hardware{})",
            format.name(),
            if low_latency.is_some() && !encoder.refused.contains(&"low-latency rate control") {
                ", low-latency"
            } else {
                ""
            }
        );
        Ok(encoder)
    }

    /// The session's properties; those refused are listed (`refused`), not fatal.
    fn configure(&mut self, config: &EncoderConfig, low_latency: bool) {
        let session: &CFType = self.session.as_ref();
        let mut refused = Vec::new();
        let mut set = |name: &'static str, key: &CFString, value: &CFType| {
            if set_property(session, key, value) != 0 {
                refused.push(name);
            }
        };
        let no_delay = number(0);
        unsafe {
            set(
                "real time",
                kVTCompressionPropertyKey_RealTime,
                boolean(true),
            );
            set(
                "no frame reordering",
                kVTCompressionPropertyKey_AllowFrameReordering,
                boolean(false),
            );
            if self.format.codec == Codec::H265 {
                set(
                    "closed GOPs",
                    kVTCompressionPropertyKey_AllowOpenGOP,
                    boolean(false),
                );
            }
            set(
                "no frame delay",
                kVTCompressionPropertyKey_MaxFrameDelayCount,
                no_delay.as_ref(),
            );
            if let Some(key) =
                constant(c"kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality")
            {
                set("speed over quality", key, boolean(true));
            }
            set(
                "BT.709 primaries",
                kVTCompressionPropertyKey_ColorPrimaries,
                kCVImageBufferColorPrimaries_ITU_R_709_2.as_ref(),
            );
            set(
                "BT.709 transfer",
                kVTCompressionPropertyKey_TransferFunction,
                kCVImageBufferTransferFunction_ITU_R_709_2.as_ref(),
            );
            set(
                "BT.709 matrix",
                kVTCompressionPropertyKey_YCbCrMatrix,
                kCVImageBufferYCbCrMatrix_ITU_R_709_2.as_ref(),
            );
            let profile = match (self.format.codec, self.format.ten_bit) {
                (Codec::H264, _) => kVTProfileLevel_H264_Main_AutoLevel,
                (Codec::H265, false) => kVTProfileLevel_HEVC_Main_AutoLevel,
                (Codec::H265, true) => kVTProfileLevel_HEVC_Main10_AutoLevel,
            };
            let key = kVTCompressionPropertyKey_ProfileLevel;
            if set_property(session, key, profile.as_ref()) != 0 {
                // Low-latency rate control takes Constrained Baseline and Constrained High (High without B-frames;
                // looked up: newer than macOS 11.0).
                let high = constant(c"kVTProfileLevel_H264_ConstrainedHigh_AutoLevel");
                let taken = self.format.codec == Codec::H264
                    && low_latency
                    && high.is_some_and(|high| set_property(session, key, high.as_ref()) == 0);
                if !taken {
                    refused.push("Main profile");
                }
            }
        }
        self.refused.extend(refused);
        for applied in [
            self.apply_bitrate(config.bitrate),
            self.apply_frame_rate(config.fps),
            self.apply_keyframe_interval(config.fps),
        ] {
            if let Err(name) = applied {
                self.refused.push(name);
            }
        }
    }

    /// The average bitrate and its one-second limit (all a bitrate change sets: the keyframe interval is set once, as
    /// setting it again on a running session may start a new group with a keyframe).
    fn apply_bitrate(&self, bitrate: u32) -> Result<(), &'static str> {
        let average = number(i64::from(bitrate));
        let peak_bytes = number((f64::from(bitrate) * PEAK_SHARE / 8.0) as i64);
        let one_second = float(1.0);
        let limits = CFArray::<CFType>::from_objects(&[peak_bytes.as_ref(), one_second.as_ref()]);
        unsafe {
            self.apply(&[
                (
                    "average bitrate",
                    kVTCompressionPropertyKey_AverageBitRate,
                    average.as_ref(),
                ),
                (
                    "bitrate limit",
                    kVTCompressionPropertyKey_DataRateLimits,
                    limits.as_ref(),
                ),
            ])
        }
    }

    /// The frame rate the encoder plans for.
    fn apply_frame_rate(&self, fps: u32) -> Result<(), &'static str> {
        let rate = number(i64::from(fps.max(1)));
        unsafe {
            self.apply(&[(
                "expected frame rate",
                kVTCompressionPropertyKey_ExpectedFrameRate,
                rate.as_ref(),
            )])
        }
    }

    /// The longest gap between keyframes, in frames at `fps` and in time (set when the session opens).
    fn apply_keyframe_interval(&self, fps: u32) -> Result<(), &'static str> {
        let interval = number(i64::from(fps.max(1) * KEYFRAME_SECONDS));
        let interval_seconds = float(f64::from(KEYFRAME_SECONDS));
        unsafe {
            self.apply(&[
                (
                    "keyframe interval",
                    kVTCompressionPropertyKey_MaxKeyFrameInterval,
                    interval.as_ref(),
                ),
                (
                    "keyframe interval in time",
                    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                    interval_seconds.as_ref(),
                ),
            ])
        }
    }

    /// Sets each property; the name of the first refused.
    fn apply(&self, settings: &[(&'static str, &CFString, &CFType)]) -> Result<(), &'static str> {
        let session: &CFType = self.session.as_ref();
        let mut result = Ok(());
        for &(name, key, value) in settings {
            if set_property(session, key, value) != 0 && result.is_ok() {
                result = Err(name);
            }
        }
        result
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn format(&self) -> EncodeFormat {
        self.format
    }

    /// Settings the encoder did not take.
    pub(crate) fn refused(&self) -> &[&'static str] {
        &self.refused
    }

    /// The pixel format the encoder takes (anything else goes through the pixel transfer first).
    pub(crate) fn input_format(&self) -> u32 {
        if self.format.ten_bit { P010 } else { NV12 }
    }

    /// Changes the bitrate of the running session (no keyframe, no new session).
    pub(crate) fn set_bitrate(&mut self, bitrate: u32) -> Result<(), String> {
        self.apply_bitrate(bitrate)
            .map_err(|name| format!("VideoToolbox refused the {name}"))
    }

    /// Changes the expected frame rate of the running session.
    pub(crate) fn set_frame_rate(&mut self, fps: u32) -> Result<(), String> {
        self.fps = fps.max(1);
        self.apply_frame_rate(self.fps)
            .map_err(|name| format!("VideoToolbox refused the {name}"))
    }

    /// How frames held back are got out.
    pub(crate) fn holding(&self) -> Holding {
        self.holding
    }

    /// Keyframes that came out without being asked for, after the first frame.
    pub(crate) fn unasked_keyframes(&self) -> u32 {
        self.unasked_keyframes
    }

    /// Tests: completes every frame from the start, as for an encoder that holds them back.
    #[cfg(test)]
    pub(crate) fn complete_each_frame(&mut self) {
        self.holding = Holding::CompleteEach;
    }

    /// Encodes `surface` (a keyframe if `keyframe`) at `time` (100 ns units) and collects what came out into `out`,
    /// waiting for this frame.
    pub(crate) fn encode(
        &mut self,
        surface: &Surface,
        time: i64,
        keyframe: bool,
        out: &mut Vec<EncodedFrame>,
    ) -> Result<(), String> {
        let stamp = |value: i64| CMTime {
            value,
            timescale: 10_000_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        let force = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
        let options = keyframe.then(|| dictionary(&[(force, boolean(true))]));
        let mut flags = VTEncodeInfoFlags::empty();
        let status = unsafe {
            self.session.encode_frame(
                surface.pixel_buffer(),
                stamp(time),
                stamp(10_000_000 / i64::from(self.fps)),
                options.as_deref().map(CFDictionary::as_opaque),
                time as usize as *mut c_void,
                &mut flags,
            )
        };
        if status != 0 {
            return Err(format!("VideoToolbox encode: {status}"));
        }
        self.submitted += 1;
        let completed_before = std::mem::take(&mut self.completed);
        if self.holding == Holding::CompleteEach {
            self.complete(time)?;
        }
        // The first frame may take long (the encoder warms up); later ones come within milliseconds.
        let wait = if self.submitted == 1 {
            FIRST_OUTPUT_WAIT
        } else {
            OUTPUT_WAIT
        };
        let wanted = self.submitted - u64::from(self.holding == Holding::OneLate);
        let deadline = Instant::now() + wait;
        let mut state = self.output.state.lock().map_err(|_| POISONED.to_string())?;
        let mut on_time = true;
        while state.done < wanted {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                on_time = false;
                break;
            }
            state = self
                .output
                .finished
                .wait_timeout(state, left)
                .map_err(|_| POISONED.to_string())?
                .0;
        }
        if on_time {
            self.overdue = 0;
        } else if self.holding == Holding::None {
            // Overdue: this frame completed now; twice in a row, every frame from now on (unless that was seen to
            // make keyframes: then each comes with the next call).
            drop(state);
            self.overdue += 1;
            self.complete(time)?;
            if self.overdue >= 2 {
                self.holding = if self.completion_makes_keyframes {
                    Holding::OneLate
                } else {
                    Holding::CompleteEach
                };
            }
            state = self.output.state.lock().map_err(|_| POISONED.to_string())?;
        }
        if let Some(error) = state.error.take() {
            return Err(error);
        }
        // A keyframe nobody asked for right after a completion: completing makes keyframes on this encoder, and
        // completing every frame would make every frame one.
        let unasked = state
            .frames
            .iter()
            .any(|frame| frame.time == time && frame.keyframe && !keyframe && self.submitted > 1);
        if unasked {
            self.unasked_keyframes += 1;
            if completed_before || self.completed {
                self.completion_makes_keyframes = true;
                if self.holding == Holding::CompleteEach {
                    self.holding = Holding::OneLate;
                }
            }
        }
        out.append(&mut state.frames);
        Ok(())
    }
}

impl VtEncoder {
    /// Has the encoder put out every frame up to `time` (returns once their callbacks ran).
    fn complete(&mut self, time: i64) -> Result<(), String> {
        let until = CMTime {
            value: time,
            timescale: 10_000_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        let status = unsafe { self.session.complete_frames(until) };
        self.completed = true;
        if status != 0 {
            return Err(format!(
                "VideoToolbox could not complete a frame ({status})"
            ));
        }
        Ok(())
    }
}

impl Drop for VtEncoder {
    fn drop(&mut self) {
        // Waits for frames in flight and ends the callbacks before `output` is freed.
        unsafe { self.session.invalidate() };
    }
}

/// A compression session for `config`, with `low_latency` (the specification key) when given.
fn create(
    config: &EncoderConfig,
    low_latency: Option<&CFString>,
) -> Result<(CFRetained<VTCompressionSession>, Box<Output>), String> {
    let codec_type: CMVideoCodecType = match config.format.codec {
        Codec::H264 => kCMVideoCodecType_H264,
        Codec::H265 => kCMVideoCodecType_HEVC,
    };
    let mut specification: Vec<(&CFString, &CFType)> = vec![(
        unsafe { kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder },
        boolean(true),
    )];
    if let Some(key) = low_latency {
        specification.push((key, boolean(true)));
    }
    let specification = dictionary(&specification);
    let input = if config.format.ten_bit { P010 } else { NV12 };
    let attributes = sized_attributes(config.width, config.height, input);
    let output = Box::new(Output {
        codec: config.format.codec,
        state: Mutex::new(OutputState::default()),
        finished: Condvar::new(),
    });
    let mut session: *mut VTCompressionSession = std::ptr::null_mut();
    let status = unsafe {
        VTCompressionSession::create(
            None,
            config.width as i32,
            config.height as i32,
            codec_type,
            Some(specification.as_opaque()),
            Some(attributes.as_opaque()),
            None,
            Some(on_encoded),
            (&*output as *const Output).cast_mut().cast(),
            NonNull::from(&mut session),
        )
    };
    let session = NonNull::new(session)
        .filter(|_| status == 0)
        .ok_or_else(|| {
            format!(
                "VideoToolbox has no hardware {} encoder for {}x{} ({status})",
                config.format.name(),
                config.width,
                config.height
            )
        })?;
    Ok((unsafe { CFRetained::from_raw(session) }, output))
}

/// A boolean property of a session, if it has one.
fn copy_boolean(session: &VTCompressionSession, key: &CFString) -> Option<bool> {
    let mut value: *const CFType = std::ptr::null();
    let status = unsafe {
        VTSessionCopyProperty(
            session.as_ref(),
            key,
            None,
            (&mut value as *mut *const CFType).cast(),
        )
    };
    if status != 0 {
        return None;
    }
    let value = unsafe { CFRetained::from_raw(NonNull::new(value.cast_mut())?) };
    value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool)
}

/// VideoToolbox's callback (on a thread of its own): the frame as Annex B, or why there is none.
unsafe extern "C-unwind" fn on_encoded(
    output: *mut c_void,
    frame: *mut c_void,
    status: i32,
    flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    let Some(output) = (unsafe { (output as *const Output).as_ref() }) else {
        return;
    };
    let time = frame as usize as i64;
    let made = if status != 0 {
        Err(format!("VideoToolbox could not encode a frame ({status})"))
    } else {
        match unsafe { sample.as_ref() } {
            Some(sample) if !flags.contains(VTEncodeInfoFlags::FrameDropped) => {
                annex_b(sample, output.codec).map(Some)
            }
            _ => Ok(None),
        }
    };
    let Ok(mut state) = output.state.lock() else {
        return;
    };
    match made {
        Ok(Some((data, keyframe))) => state.frames.push(EncodedFrame {
            data,
            time,
            keyframe,
        }),
        Ok(None) => {}
        Err(error) => {
            state.error.get_or_insert(error);
        }
    }
    state.done += 1;
    output.finished.notify_all();
}

/// The parameter sets of a sample's format description and the NAL length size of its samples.
fn parameter_sets(
    description: &CMFormatDescription,
    codec: Codec,
) -> Result<(Vec<Vec<u8>>, usize), String> {
    let get = match codec {
        Codec::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
        Codec::H265 => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
    };
    let (mut count, mut length): (usize, c_int) = (0, 4);
    let status = unsafe {
        get(
            description,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut count,
            &mut length,
        )
    };
    if status != 0 {
        return Err(format!("VideoToolbox gave no parameter sets ({status})"));
    }
    let mut sets = Vec::with_capacity(count);
    for index in 0..count {
        let (mut pointer, mut size): (*const u8, usize) = (std::ptr::null(), 0);
        let status = unsafe {
            get(
                description,
                index,
                &mut pointer,
                &mut size,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status != 0 || pointer.is_null() {
            return Err(format!(
                "VideoToolbox gave no parameter set {index} ({status})"
            ));
        }
        sets.push(unsafe { std::slice::from_raw_parts(pointer, size) }.to_vec());
    }
    Ok((sets, length.max(1) as usize))
}

/// A sample (length-prefixed NAL units) as Annex B, the parameter sets before a keyframe; and whether it is one (read
/// from its slices, as a decoder sees it).
fn annex_b(sample: &CMSampleBuffer, codec: Codec) -> Result<(Vec<u8>, bool), String> {
    let block = unsafe { sample.data_buffer() }.ok_or("VideoToolbox gave a frame without data")?;
    let length = unsafe { block.data_length() };
    let mut data = vec![0u8; length];
    if let Some(target) = NonNull::new(data.as_mut_ptr()) {
        let status = unsafe { block.copy_data_bytes(0, length, target.cast()) };
        if status != 0 {
            return Err(format!("VideoToolbox's frame could not be read ({status})"));
        }
    }
    let description = unsafe { sample.format_description() }
        .ok_or("VideoToolbox gave a frame without a format description")?;
    let (sets, length_size) = parameter_sets(&description, codec)?;
    let keyframe = annexb::sample_has_keyframe(codec, &data, length_size);
    let sets: Vec<&[u8]> = if keyframe {
        sets.iter().map(Vec::as_slice).collect()
    } else {
        Vec::new()
    };
    annexb::annex_b_picture(&sets, &data, length_size).map(|picture| (picture, keyframe))
}
