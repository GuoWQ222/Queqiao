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
//! frame it was given, as the Linux encoders do; an encoder that holds frames back is made to complete each one.

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMTimeFlags, CMVideoCodecType,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMSampleAttachmentKey_NotSync,
    kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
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
/// it.
const OUTPUT_WAIT: Duration = Duration::from_millis(200);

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
    /// Each frame completed right after it is given (`VTCompressionSessionCompleteFrames`): for an encoder that refuses
    /// a frame delay of 0 or was seen holding a frame back (the H.265 encoder of a macOS 15 virtual machine held each
    /// one until the next came), as a still screen's last change would otherwise never go out.
    complete_each: bool,
    fps: u32,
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
            complete_each: false,
            fps: config.fps.max(1),
        };
        encoder.configure(config, low_latency.is_some());
        encoder.complete_each = encoder.refused.contains(&"no frame delay");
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
        if let Err(name) = self.apply_rate(config.bitrate, config.fps) {
            self.refused.push(name);
        }
    }

    /// The bitrate, its one-second limit, the expected rate and the keyframe interval for it.
    fn apply_rate(&self, bitrate: u32, fps: u32) -> Result<(), &'static str> {
        let session: &CFType = self.session.as_ref();
        let fps = fps.max(1);
        let average = number(i64::from(bitrate));
        let peak_bytes = number((f64::from(bitrate) * PEAK_SHARE / 8.0) as i64);
        let one_second = float(1.0);
        let limits = CFArray::<CFType>::from_objects(&[peak_bytes.as_ref(), one_second.as_ref()]);
        let rate = number(i64::from(fps));
        let interval = number(i64::from(fps * KEYFRAME_SECONDS));
        let interval_seconds = float(f64::from(KEYFRAME_SECONDS));
        let settings: [(&'static str, &CFString, &CFType); 5] = unsafe {
            [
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
                (
                    "expected frame rate",
                    kVTCompressionPropertyKey_ExpectedFrameRate,
                    rate.as_ref(),
                ),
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
            ]
        };
        let mut result = Ok(());
        for (name, key, value) in settings {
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
        self.apply_rate(bitrate, self.fps)
            .map_err(|name| format!("VideoToolbox refused the {name}"))
    }

    /// Changes the expected frame rate of the running session.
    pub(crate) fn set_frame_rate(&mut self, fps: u32, bitrate: u32) -> Result<(), String> {
        self.fps = fps.max(1);
        self.apply_rate(bitrate, self.fps)
            .map_err(|name| format!("VideoToolbox refused the {name}"))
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
        if self.complete_each {
            self.complete(time)?;
        }
        let deadline = Instant::now() + OUTPUT_WAIT;
        let mut state = self.output.state.lock().map_err(|_| POISONED.to_string())?;
        while state.done < self.submitted {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // Held back: completed now, and every frame from now on.
                drop(state);
                self.complete_each = true;
                self.complete(time)?;
                state = self.output.state.lock().map_err(|_| POISONED.to_string())?;
                break;
            }
            state = self
                .output
                .finished
                .wait_timeout(state, left)
                .map_err(|_| POISONED.to_string())?
                .0;
        }
        if let Some(error) = state.error.take() {
            return Err(error);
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

/// Whether a sample is a keyframe: no "not sync" in its attachments.
fn is_keyframe(sample: &CMSampleBuffer) -> bool {
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return true;
    };
    if attachments.count() == 0 {
        return true;
    }
    let first = unsafe { attachments.value_at_index(0) } as *const CFDictionary;
    let Some(first) = (unsafe { first.as_ref() }) else {
        return true;
    };
    let key = unsafe { kCMSampleAttachmentKey_NotSync };
    let value = unsafe { first.value((key as *const CFString).cast()) } as *const CFType;
    match unsafe { value.as_ref() } {
        None => true,
        Some(value) => !value
            .downcast_ref::<CFBoolean>()
            .is_some_and(CFBoolean::as_bool),
    }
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

/// A sample (length-prefixed NAL units) as Annex B, the parameter sets before a keyframe; and whether it is one.
fn annex_b(sample: &CMSampleBuffer, codec: Codec) -> Result<(Vec<u8>, bool), String> {
    let keyframe = is_keyframe(sample);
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
    let sets: Vec<&[u8]> = if keyframe {
        sets.iter().map(Vec::as_slice).collect()
    } else {
        Vec::new()
    };
    annexb::annex_b_picture(&sets, &data, length_size).map(|picture| (picture, keyframe))
}
