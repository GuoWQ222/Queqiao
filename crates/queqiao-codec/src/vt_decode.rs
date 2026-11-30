//! VideoToolbox's decoder on macOS: H.264 and H.265 from Annex B into IOSurface-backed pixel buffers (NV12, or 10-bit
//! NV12 for Main 10), real time, on the hardware where it has the codec (VideoToolbox decodes in software where not,
//! unless hardware is required).
//!
//! VideoToolbox takes length-prefixed samples with the parameter sets in a format description, so each keyframe's
//! parameter sets describe the stream (a new description when they change, a new session when the old one cannot take
//! it), and the frame's other NAL units go in as one sample. Decoding is synchronous: the picture comes out before
//! `decode` returns.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;

use objc2_core_foundation::{CFBoolean, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime, CMTimeFlags,
    CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets, kCMBlockBufferAssureMemoryNowFlag,
};
use objc2_core_video::{
    CVImageBuffer, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTSessionCopyProperty, kVTDecompressionPropertyKey_RealTime,
    kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
};
use queqiao_capture::{NV12, P010, Surface};

use crate::annexb;
use crate::format::Codec;
use crate::mac_cf::{boolean, dictionary, number, set_property};

/// Pictures that came out (each with its time), and the first error, filled by VideoToolbox's callback.
#[derive(Default)]
struct Output {
    state: Mutex<Decoded>,
}

#[derive(Default)]
struct Decoded {
    pictures: Vec<(Surface, i64)>,
    error: Option<String>,
}

/// A decoder session that failed to be made: the stream cannot be decoded here (`H264Decoder` may then use OpenH264).
pub(crate) const NO_SESSION: &str = "VideoToolbox has no decoder for this stream";

pub(crate) struct VtDecoder {
    codec: Codec,
    require_hardware: bool,
    /// The session, the description it decodes, the parameter sets that made it, its pixel format.
    session: Option<CFRetained<VTDecompressionSession>>,
    description: Option<CFRetained<CMFormatDescription>>,
    sets: Vec<Vec<u8>>,
    pixel_format: u32,
    hardware: Option<bool>,
    /// Boxed: VideoToolbox keeps its address for the callback.
    output: Box<Output>,
}

// A decompression session may be used from any thread, one call at a time; the callback reaches only `Output`.
unsafe impl Send for VtDecoder {}

impl VtDecoder {
    pub(crate) fn new(codec: Codec, require_hardware: bool) -> VtDecoder {
        VtDecoder {
            codec,
            require_hardware,
            session: None,
            description: None,
            sets: Vec::new(),
            pixel_format: NV12,
            hardware: None,
            output: Box::default(),
        }
    }

    /// Whether the session decodes on the hardware (None before the first keyframe).
    pub(crate) fn hardware(&self) -> Option<bool> {
        self.hardware
    }

    /// 10 bits a sample (from the stream's SPS).
    pub(crate) fn ten_bit(&self) -> bool {
        self.pixel_format == P010
    }

    /// Decodes one frame (Annex B) given at `time`; the pictures that came out go into `out`. Frames before the first
    /// keyframe are skipped (nothing describes the stream yet).
    pub(crate) fn decode(
        &mut self,
        data: &[u8],
        time: i64,
        out: &mut Vec<(Surface, i64)>,
    ) -> Result<(), String> {
        if let Some(sets) = annexb::parameter_sets(self.codec, data)
            && sets
                .iter()
                .map(|set| set.to_vec())
                .ne(self.sets.iter().cloned())
        {
            self.describe(&sets, data)?;
        }
        let (Some(session), Some(description)) = (&self.session, &self.description) else {
            return Ok(());
        };
        let sample = annexb::annex_b_to_length_prefixed(self.codec, data);
        if sample.is_empty() {
            return Ok(());
        }
        let sample = sample_buffer(&sample, description, time)?;
        let mut flags = VTDecodeInfoFlags::empty();
        let status = unsafe {
            session.decode_frame(
                &sample,
                VTDecodeFrameFlags::empty(),
                time as usize as *mut c_void,
                &mut flags,
            )
        };
        let (pictures, error) = {
            let mut state = self
                .output
                .state
                .lock()
                .map_err(|_| "VideoToolbox: the output's lock is poisoned".to_string())?;
            (std::mem::take(&mut state.pictures), state.error.take())
        };
        out.extend(pictures);
        if status != 0 {
            // The session is gone (after sleep, or the GPU changed): a new one at the next keyframe.
            if status == objc2_video_toolbox::kVTInvalidSessionErr {
                self.session = None;
                self.sets.clear();
            }
            return Err(format!("VideoToolbox decode: {status}"));
        }
        error.map_or(Ok(()), Err)
    }

    /// A format description from the parameter sets; a new session when the current one cannot take it.
    fn describe(&mut self, sets: &[&[u8]], data: &[u8]) -> Result<(), String> {
        let description = format_description(self.codec, sets)?;
        let ten_bit = crate::sps::shape(self.codec, data).is_some_and(|shape| shape.bit_depth > 8);
        let pixel_format = if ten_bit { P010 } else { NV12 };
        let keep = pixel_format == self.pixel_format
            && self.session.as_ref().is_some_and(|session| unsafe {
                session.can_accept_format_description(&description)
            });
        if !keep {
            self.session = None;
            let session = self.make_session(&description, pixel_format)?;
            self.hardware = copy_boolean(&session, unsafe {
                kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder
            });
            self.session = Some(session);
            self.pixel_format = pixel_format;
        }
        self.description = Some(description);
        self.sets = sets.iter().map(|set| set.to_vec()).collect();
        Ok(())
    }

    fn make_session(
        &self,
        description: &CMFormatDescription,
        pixel_format: u32,
    ) -> Result<CFRetained<VTDecompressionSession>, String> {
        let specification = unsafe {
            dictionary(&[
                (
                    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
                    boolean(true),
                ),
                (
                    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                    boolean(self.require_hardware),
                ),
            ])
        };
        let format = number(i64::from(pixel_format));
        let surface_properties = dictionary(&[]);
        let attributes = unsafe {
            dictionary(&[
                (kCVPixelBufferPixelFormatTypeKey, format.as_ref()),
                (
                    kCVPixelBufferIOSurfacePropertiesKey,
                    surface_properties.as_ref(),
                ),
                (kCVPixelBufferMetalCompatibilityKey, boolean(true)),
            ])
        };
        let record = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(on_decoded),
            decompressionOutputRefCon: (&*self.output as *const Output).cast_mut().cast(),
        };
        let mut session: *mut VTDecompressionSession = std::ptr::null_mut();
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                description,
                Some(specification.as_opaque()),
                Some(attributes.as_opaque()),
                &record,
                NonNull::from(&mut session),
            )
        };
        let session = NonNull::new(session)
            .filter(|_| status == 0)
            .ok_or_else(|| format!("{NO_SESSION} ({status})"))?;
        let session = unsafe { CFRetained::from_raw(session) };
        let as_session: &CFType = session.as_ref();
        set_property(
            as_session,
            unsafe { kVTDecompressionPropertyKey_RealTime },
            boolean(true),
        );
        Ok(session)
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            // Ends the callbacks before `output` is freed.
            unsafe { session.invalidate() };
        }
    }
}

/// The stream's format description from its parameter sets (in a description's order, 4-byte NAL lengths).
fn format_description(
    codec: Codec,
    sets: &[&[u8]],
) -> Result<CFRetained<CMFormatDescription>, String> {
    let pointers: Vec<NonNull<u8>> = sets
        .iter()
        .filter_map(|set| NonNull::new(set.as_ptr().cast_mut()))
        .collect();
    let sizes: Vec<usize> = sets.iter().map(|set| set.len()).collect();
    if pointers.len() != sets.len() || sets.is_empty() {
        return Err("empty parameter sets".into());
    }
    let mut description: *const CMFormatDescription = std::ptr::null();
    let (pointers_at, sizes_at) = (
        NonNull::new(pointers.as_ptr().cast_mut()).ok_or("no parameter sets")?,
        NonNull::new(sizes.as_ptr().cast_mut()).ok_or("no parameter sets")?,
    );
    let length = annexb::LENGTH_SIZE as i32;
    let status = unsafe {
        match codec {
            Codec::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                sets.len(),
                pointers_at,
                sizes_at,
                length,
                NonNull::from(&mut description),
            ),
            Codec::H265 => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                None,
                sets.len(),
                pointers_at,
                sizes_at,
                length,
                None,
                NonNull::from(&mut description),
            ),
        }
    };
    let description = NonNull::new(description.cast_mut())
        .filter(|_| status == 0)
        .ok_or_else(|| format!("the stream's parameter sets were refused ({status})"))?;
    Ok(unsafe { CFRetained::from_raw(description) })
}

/// One length-prefixed sample in a sample buffer of `description`, presented at `time` (100 ns units).
fn sample_buffer(
    sample: &[u8],
    description: &CMFormatDescription,
    time: i64,
) -> Result<CFRetained<CMSampleBuffer>, String> {
    let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
    // CoreMedia's own memory, filled with a copy: the sample outlives this call in the decoder's hands.
    let status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            std::ptr::null_mut(),
            sample.len(),
            None,
            std::ptr::null(),
            0,
            sample.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        )
    };
    let block = NonNull::new(block)
        .filter(|_| status == 0)
        .ok_or_else(|| format!("CMBlockBufferCreateWithMemoryBlock: {status}"))?;
    let block = unsafe { CFRetained::from_raw(block) };
    let source = NonNull::new(sample.as_ptr().cast_mut()).ok_or("an empty sample")?;
    let status =
        unsafe { CMBlockBuffer::replace_data_bytes(source.cast(), &block, 0, sample.len()) };
    if status != 0 {
        return Err(format!("CMBlockBufferReplaceDataBytes: {status}"));
    }
    let invalid = CMTime {
        value: 0,
        timescale: 0,
        flags: CMTimeFlags::empty(),
        epoch: 0,
    };
    let timing = CMSampleTimingInfo {
        duration: invalid,
        presentationTimeStamp: CMTime {
            value: time,
            timescale: 10_000_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        },
        decodeTimeStamp: invalid,
    };
    let size = sample.len();
    let mut buffer: *mut CMSampleBuffer = std::ptr::null_mut();
    let status = unsafe {
        CMSampleBuffer::create_ready(
            None,
            Some(&block),
            Some(description),
            1,
            1,
            &timing,
            1,
            &size,
            NonNull::from(&mut buffer),
        )
    };
    let buffer = NonNull::new(buffer)
        .filter(|_| status == 0)
        .ok_or_else(|| format!("CMSampleBufferCreateReady: {status}"))?;
    Ok(unsafe { CFRetained::from_raw(buffer) })
}

/// A boolean property of a session, if it has one.
fn copy_boolean(session: &VTDecompressionSession, key: &CFString) -> Option<bool> {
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

/// VideoToolbox's callback: the picture (retained), or why there is none.
unsafe extern "C-unwind" fn on_decoded(
    output: *mut c_void,
    frame: *mut c_void,
    status: i32,
    flags: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _presentation: CMTime,
    _duration: CMTime,
) {
    let Some(output) = (unsafe { (output as *const Output).as_ref() }) else {
        return;
    };
    let Ok(mut state) = output.state.lock() else {
        return;
    };
    if status != 0 {
        state
            .error
            .get_or_insert(format!("VideoToolbox could not decode a frame ({status})"));
        return;
    }
    if flags.contains(VTDecodeInfoFlags::FrameDropped) {
        return;
    }
    if let Some(image) = NonNull::new(image) {
        let picture = unsafe { CFRetained::retain(image) };
        state
            .pictures
            .push((Surface::from_pixel_buffer(picture), frame as usize as i64));
    }
}
