//! Intel's and AMD's encoders on Linux through VA-API (va.rs; docs/LINUX.md): H.264, and H.265 Main or Main 10, from
//! NV12 or P010 in memory (the converter's, as for NVENC), one picture at a time: each is uploaded, encoded and read
//! back before `encode` returns.
//!
//! The stream is every Queqiao encoder's low-latency one: each picture predicted from the one before only, an IDR
//! picture when asked for (no periodic keyframes), the parameter sets with every IDR picture. Of the driver's choices,
//! the best it has: the low-power entry point (the GPU's fixed-function encoder) before the shader-assisted one, as
//! oneVPL's LowPower on Windows; peak-constrained VBR (the mean at the target, peaks 1.5x, as oneVPL's), else CBR, else
//! a fixed QP; the fastest speed preset for H.264 and the middle one for H.265 (as oneVPL's target usage 7 and 4).
//! The headers are written here (va_bits.rs) where the driver takes them, so every GPU's stream says the same.

use std::ffi::{c_int, c_uint, c_void};
use std::mem::zeroed;
use std::ptr::{copy_nonoverlapping, null_mut};

use crate::config::{EncodedFrame, EncoderConfig};
use crate::nvenc_cuda::Input;
use crate::va::{Node, Va};
use crate::va_bits::{H264Profile, H264Stream, HevcBlocks, HevcStream, HevcTools};
use crate::va_sys as sys;
use crate::{Codec, EncodeFormat, VideoCodec};

/// The peak bitrate, as a multiple of the mean (as oneVPL's path on Windows).
const PEAK: f64 = 1.5;
/// The rate control's buffer, in frames at the mean bitrate: room for a keyframe without waiting long.
const BUFFER_FRAMES: u32 = 4;
/// The keyframe interval the driver is told: as long as it takes (keyframes come when asked for).
const GOP: u32 = u16::MAX as u32;
/// The QP of every picture where the driver has no rate control.
const FIXED_QP: u8 = 26;

/// The rate controls, best first.
const RATE_CONTROLS: [u32; 3] = [sys::VA_RC_VBR, sys::VA_RC_CBR, sys::VA_RC_CQP];
/// The packed headers written here: the parameter sets and the slice headers.
const PACKED: u32 = sys::VA_ENC_PACKED_HEADER_SEQUENCE | sys::VA_ENC_PACKED_HEADER_SLICE;

/// The attributes asked of each profile and entry point, in this order.
const ATTRIBUTES: [sys::VAConfigAttribType; 10] = [
    sys::VAConfigAttribType_VAConfigAttribRTFormat,
    sys::VAConfigAttribType_VAConfigAttribRateControl,
    sys::VAConfigAttribType_VAConfigAttribEncPackedHeaders,
    sys::VAConfigAttribType_VAConfigAttribEncMaxRefFrames,
    sys::VAConfigAttribType_VAConfigAttribEncQualityRange,
    sys::VAConfigAttribType_VAConfigAttribMaxPictureWidth,
    sys::VAConfigAttribType_VAConfigAttribMaxPictureHeight,
    sys::VAConfigAttribType_VAConfigAttribPredictionDirection,
    sys::VAConfigAttribType_VAConfigAttribEncHEVCFeatures,
    sys::VAConfigAttribType_VAConfigAttribEncHEVCBlockSizes,
];

/// What the driver said of one profile at one entry point.
#[derive(Clone, Copy, Debug)]
struct Caps {
    rt_format: u32,
    rate_control: u32,
    packed: u32,
    max_refs: u32,
    quality_range: u32,
    max_size: (u32, u32),
    prediction: u32,
    hevc_features: u32,
    hevc_blocks: u32,
}

impl Caps {
    fn new(values: &[u32]) -> Self {
        let value = |index: usize| {
            values
                .get(index)
                .copied()
                .unwrap_or(sys::VA_ATTRIB_NOT_SUPPORTED)
        };
        Self {
            rt_format: value(0),
            rate_control: value(1),
            packed: value(2),
            max_refs: value(3),
            quality_range: value(4),
            max_size: (value(5), value(6)),
            prediction: value(7),
            hevc_features: value(8),
            hevc_blocks: value(9),
        }
    }

    /// The best rate control of RATE_CONTROLS the driver has.
    fn rate_control(&self) -> Option<u32> {
        if self.rate_control == sys::VA_ATTRIB_NOT_SUPPORTED {
            return None;
        }
        RATE_CONTROLS
            .into_iter()
            .find(|&mode| self.rate_control & mode != 0)
    }

    /// Why a picture of `size` in `rt_format` cannot be encoded here, if it cannot.
    fn refusal(&self, rt_format: u32, (width, height): (u32, u32)) -> Option<String> {
        if self.rt_format == sys::VA_ATTRIB_NOT_SUPPORTED || self.rt_format & rt_format == 0 {
            return Some("not for this picture format".into());
        }
        // References in list 0 (the low 16 bits): none means intra pictures only.
        if self.max_refs != sys::VA_ATTRIB_NOT_SUPPORTED && self.max_refs & 0xFFFF == 0 {
            return Some("no P pictures".into());
        }
        let (max_width, max_height) = self.max_size;
        let over =
            |size: u32, max: u32| max != sys::VA_ATTRIB_NOT_SUPPORTED && max != 0 && size > max;
        if over(width, max_width) || over(height, max_height) {
            return Some(format!("{width}x{height} over {max_width}x{max_height}"));
        }
        None
    }

    /// The packed headers the driver takes of those written here.
    fn packed(&self) -> u32 {
        if self.packed == sys::VA_ATTRIB_NOT_SUPPORTED {
            0
        } else {
            self.packed & PACKED
        }
    }

    /// The speed preset to ask for (1 is the best quality, the range's top the fastest), if the driver has several.
    fn quality_level(&self, codec: Codec) -> Option<u32> {
        let range = self.quality_range;
        if range == sys::VA_ATTRIB_NOT_SUPPORTED || range <= 1 {
            return None;
        }
        Some(match codec {
            Codec::H264 => range,
            Codec::H265 => range.div_ceil(2),
        })
    }

    /// The H.265 block sizes: the driver's (its largest CTB), or what encoders took before drivers said. With the
    /// alignment of the coded size (whole minimum coding blocks; 16 where the driver did not say).
    fn hevc_blocks(&self) -> (HevcBlocks, u32) {
        if self.hevc_blocks == sys::VA_ATTRIB_NOT_SUPPORTED {
            return (HevcBlocks::default(), 16);
        }
        let caps = sys::VAConfigAttribValEncHEVCBlockSizes {
            value: self.hevc_blocks,
        };
        let bits = unsafe { caps.bits };
        let log2_ctb = bits.log2_max_coding_tree_block_size_minus3() + 3;
        let log2_min_cb = (bits.log2_min_luma_coding_block_size_minus3() + 3).min(log2_ctb);
        let log2_max_tb =
            (bits.log2_max_luma_transform_block_size_minus2() + 2).min(log2_ctb.min(5));
        let log2_min_tb = (bits.log2_min_luma_transform_block_size_minus2() + 2).min(log2_max_tb);
        // Depths are bounded by the CTB and the smallest transform.
        let depth_most = log2_ctb - log2_min_tb;
        let blocks = HevcBlocks {
            log2_min_cb,
            log2_ctb,
            log2_min_tb,
            log2_max_tb,
            max_depth_inter: bits
                .max_max_transform_hierarchy_depth_inter()
                .min(depth_most),
            max_depth_intra: bits
                .max_max_transform_hierarchy_depth_intra()
                .min(depth_most),
        };
        (blocks, 1 << log2_min_cb)
    }

    /// The H.265 tools: each where the driver has it (a tool it must use, on); where it did not say, asymmetric
    /// partitions and temporal motion vectors on, the sample adaptive offset off (what encoders took before drivers
    /// said).
    fn hevc_tools(&self, fixed_qp: bool) -> HevcTools {
        // P pictures as B pictures where the driver wants both lists filled.
        let p_as_b = self.prediction != sys::VA_ATTRIB_NOT_SUPPORTED
            && self.prediction & sys::VA_PREDICTION_DIRECTION_BI_NOT_EMPTY != 0;
        if self.hevc_features == sys::VA_ATTRIB_NOT_SUPPORTED {
            return HevcTools {
                amp: true,
                sao: false,
                temporal_mvp: true,
                cu_qp_delta: !fixed_qp,
                sign_data_hiding: false,
                transform_skip: false,
                p_as_b,
            };
        }
        let caps = sys::VAConfigAttribValEncHEVCFeatures {
            value: self.hevc_features,
        };
        let bits = unsafe { caps.bits };
        let has = |feature: u32| feature != sys::VA_FEATURE_NOT_SUPPORTED;
        let must = |feature: u32| feature == sys::VA_FEATURE_REQUIRED;
        HevcTools {
            amp: has(bits.amp()),
            sao: has(bits.sao()),
            temporal_mvp: has(bits.temporal_mvp()),
            cu_qp_delta: must(bits.cu_qp_delta()) || (!fixed_qp && has(bits.cu_qp_delta())),
            sign_data_hiding: must(bits.sign_data_hiding()),
            transform_skip: must(bits.transform_skip()),
            p_as_b,
        }
    }
}

/// The stream being made, and its headers.
enum Stream {
    H264(H264Stream),
    Hevc(HevcStream),
}

/// How a picture gets into the encoder's input surface.
enum Upload {
    /// Through the surface's own memory, mapped (vaDeriveImage).
    Derived,
    /// Into an image of its own, then copied into the surface by the driver (vaPutImage): where the surface cannot
    /// be mapped (Mesa's tiled surfaces).
    Image(sys::VAImage),
}

/// A choice of profile, entry point and rate control.
struct Choice {
    profile: sys::VAProfile,
    profile_name: &'static str,
    h264: Option<H264Profile>,
    entrypoint: sys::VAEntrypoint,
    rate_control: u32,
    caps: Caps,
}

pub(crate) struct VaapiEncoder {
    config: sys::VAConfigID,
    context: sys::VAContextID,
    /// The input picture, then the two the encoder reconstructs (the one it makes and the one before, alternately).
    surfaces: [sys::VASurfaceID; 3],
    coded: sys::VABufferID,
    upload: Upload,
    stream: Stream,
    /// The packed headers given to the driver (VA_ENC_PACKED_HEADER_*).
    packed: u32,
    rate_control: u32,
    quality_level: Option<u32>,
    /// Mean bits a second, as asked for.
    bitrate: u32,
    fps: u32,
    /// The picture's size, and the size coded (whole blocks; the rest is cropped).
    size: (u32, u32),
    coded_size: (u32, u32),
    /// Pictures since the last IDR picture.
    count: u32,
    /// IDR pictures so far: consecutive ones differ in idr_pic_id (H.264).
    idrs: u32,
    /// The reconstructed surface (1 or 2) holding the picture before; none before the first or after a failure.
    last: Option<usize>,
    /// The bitrate changed: the rate control is told with the next picture.
    rate_changed: bool,
    ready: Vec<EncodedFrame>,
    name: String,
    format: EncodeFormat,
    va: Va,
}

impl VaapiEncoder {
    /// An encoder for `config`'s size making `format` (4:2:0: H.264 at 8 bits, H.265 at 8 or 10), on the first GPU
    /// whose VA-API driver opens one.
    pub(crate) fn open(config: &EncoderConfig, format: EncodeFormat) -> Result<Self, String> {
        if config.codec == VideoCodec::Av1 {
            return Err("AV1: not on VA-API here".into());
        }
        if format.chroma444 {
            return Err("4:4:4: not on VA-API here".into());
        }
        if format.codec == Codec::H264 && format.ten_bit {
            return Err("10-bit H.264: not on VA-API".into());
        }
        let nodes = crate::va::nodes();
        if nodes.is_empty() {
            return Err("no Intel or AMD GPU (no render node)".into());
        }
        let mut errors = Vec::new();
        for node in &nodes {
            match Self::open_on(node, config, format) {
                Ok(encoder) => return Ok(encoder),
                Err(error) => errors.push(error),
            }
        }
        Err(errors.join("; "))
    }

    fn open_on(node: &Node, config: &EncoderConfig, format: EncodeFormat) -> Result<Self, String> {
        let va = Va::open(node)?;
        let size = (config.width, config.height);
        let choice = choose(&va, format, size)
            .map_err(|error| format!("{} ({}): {error}", node.path, node.maker()))?;
        let fps = config.fps.max(1);
        let fixed_qp = choice.rate_control == sys::VA_RC_CQP;
        let peak = peak(config.bitrate, choice.rate_control);
        let (stream, coded_size) = match choice.h264 {
            Some(profile) => {
                let stream = H264Stream::new(profile, size, fps, peak);
                let coded = (stream.width_mbs * 16, stream.height_mbs * 16);
                (Stream::H264(stream), coded)
            }
            None => {
                let (blocks, align) = choice.caps.hevc_blocks();
                let coded = (
                    size.0.next_multiple_of(align),
                    size.1.next_multiple_of(align),
                );
                let tools = choice.caps.hevc_tools(fixed_qp);
                let stream =
                    HevcStream::new(format.ten_bit, size, coded, (blocks, tools), fps, peak);
                (Stream::Hevc(stream), coded)
            }
        };
        let packed = choice.caps.packed();
        let rt_format = if format.ten_bit {
            sys::VA_RT_FORMAT_YUV420_10
        } else {
            sys::VA_RT_FORMAT_YUV420
        };
        let mut attributes = vec![
            sys::VAConfigAttrib {
                type_: sys::VAConfigAttribType_VAConfigAttribRTFormat,
                value: rt_format,
            },
            sys::VAConfigAttrib {
                type_: sys::VAConfigAttribType_VAConfigAttribRateControl,
                value: choice.rate_control,
            },
        ];
        if packed != 0 {
            attributes.push(sys::VAConfigAttrib {
                type_: sys::VAConfigAttribType_VAConfigAttribEncPackedHeaders,
                value: packed,
            });
        }
        let mut va_config = sys::VA_INVALID_ID;
        va.check(
            unsafe {
                (va.api.create_config)(
                    va.display,
                    choice.profile,
                    choice.entrypoint,
                    attributes.as_mut_ptr(),
                    attributes.len() as c_int,
                    &mut va_config,
                )
            },
            "vaCreateConfig",
        )?;
        // From here the encoder owns what is made, and its drop lets go of it.
        let low_power = choice.entrypoint == sys::VAEntrypoint_VAEntrypointEncSliceLP;
        let codec_name = match format.codec {
            Codec::H264 => "H.264",
            Codec::H265 => "H.265",
        };
        let mut encoder = VaapiEncoder {
            config: va_config,
            context: sys::VA_INVALID_ID,
            surfaces: [sys::VA_INVALID_ID; 3],
            coded: sys::VA_INVALID_ID,
            upload: Upload::Derived,
            stream,
            packed,
            rate_control: choice.rate_control,
            quality_level: choice.caps.quality_level(format.codec),
            bitrate: config.bitrate,
            fps,
            size,
            coded_size,
            count: 0,
            idrs: 0,
            last: None,
            rate_changed: false,
            ready: Vec::new(),
            name: format!(
                "VA-API {codec_name} {}{} on {} ({})",
                choice.profile_name,
                if low_power { ", low power" } else { "" },
                node.path,
                if va.vendor.is_empty() {
                    node.maker()
                } else {
                    va.vendor.clone()
                },
            ),
            format,
            va,
        };
        encoder.create(rt_format)?;
        Ok(encoder)
    }

    /// The surfaces, the context, the coded buffer and the way pictures are uploaded.
    fn create(&mut self, rt_format: u32) -> Result<(), String> {
        let va = &self.va;
        let fourcc = if self.format.ten_bit {
            sys::VA_FOURCC_P010
        } else {
            sys::VA_FOURCC_NV12
        };
        let mut pixel_format = sys::VASurfaceAttrib {
            type_: sys::VASurfaceAttribType_VASurfaceAttribPixelFormat,
            flags: sys::VA_SURFACE_ATTRIB_SETTABLE,
            value: sys::VAGenericValue {
                type_: sys::VAGenericValueType_VAGenericValueTypeInteger,
                value: sys::_VAGenericValue__bindgen_ty_1 { i: fourcc as i32 },
            },
        };
        let (width, height) = self.coded_size;
        va.check(
            unsafe {
                (va.api.create_surfaces)(
                    va.display,
                    rt_format,
                    width,
                    height,
                    self.surfaces.as_mut_ptr(),
                    self.surfaces.len() as c_uint,
                    &mut pixel_format,
                    1,
                )
            },
            "vaCreateSurfaces",
        )?;
        va.check(
            unsafe {
                (va.api.create_context)(
                    va.display,
                    self.config,
                    width as c_int,
                    height as c_int,
                    sys::VA_PROGRESSIVE as c_int,
                    self.surfaces.as_mut_ptr(),
                    self.surfaces.len() as c_int,
                    &mut self.context,
                )
            },
            "vaCreateContext",
        )?;
        // Room for a picture as it came (a coded one is far smaller): 1.5 bytes a pixel, 3 for 10 bits.
        let pixels = width as usize * height as usize;
        let raw = if self.format.ten_bit {
            pixels * 3
        } else {
            pixels * 3 / 2
        };
        va.check(
            unsafe {
                (va.api.create_buffer)(
                    va.display,
                    self.context,
                    sys::VABufferType_VAEncCodedBufferType,
                    (raw + 64 * 1024) as c_uint,
                    1,
                    null_mut(),
                    &mut self.coded,
                )
            },
            "vaCreateBuffer (coded)",
        )?;
        // The surface's own memory where the driver maps it as NV12 or P010, else an image of the same format.
        let mut image: sys::VAImage = unsafe { zeroed() };
        let derived = unsafe { (va.api.derive_image)(va.display, self.surfaces[0], &mut image) };
        if derived == sys::VA_STATUS_SUCCESS as sys::VAStatus {
            let usable = image.format.fourcc == fourcc;
            unsafe { (va.api.destroy_image)(va.display, image.image_id) };
            if usable {
                self.upload = Upload::Derived;
                return Ok(());
            }
        }
        let mut image_format = va.image_format(fourcc).unwrap_or(sys::VAImageFormat {
            fourcc,
            byte_order: sys::VA_LSB_FIRST,
            bits_per_pixel: if self.format.ten_bit { 24 } else { 12 },
            ..Default::default()
        });
        let mut image: sys::VAImage = unsafe { zeroed() };
        va.check(
            unsafe {
                (va.api.create_image)(
                    va.display,
                    &mut image_format,
                    width as c_int,
                    height as c_int,
                    &mut image,
                )
            },
            "vaCreateImage",
        )?;
        self.upload = Upload::Image(image);
        Ok(())
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn format(&self) -> EncodeFormat {
        self.format
    }

    /// What it takes from memory.
    pub(crate) fn input(&self) -> Input {
        if self.format.ten_bit {
            Input::P010
        } else {
            Input::Nv12
        }
    }

    pub(crate) fn poll(&mut self, out: &mut Vec<EncodedFrame>) {
        out.append(&mut self.ready);
    }

    /// Changes the mean bitrate from the next picture on (the rate control is reset to it, no keyframe).
    pub(crate) fn set_bitrate(&mut self, bitrate: u32) -> Result<(), String> {
        if bitrate == 0 {
            return Err("a bitrate of 0".into());
        }
        if bitrate != self.bitrate {
            self.bitrate = bitrate;
            self.rate_changed = true;
        }
        Ok(())
    }

    /// Encodes one picture now: `planes` the Y and the interleaved U, V planes (NV12, or P010 for 10 bits) of
    /// `size`, rows `pitch` bytes apart. The coded picture is ready (`poll`) when this returns.
    pub(crate) fn encode(
        &mut self,
        planes: &[&[u8]],
        pitch: usize,
        size: (usize, usize),
        time: i64,
        keyframe: bool,
    ) -> Result<(), String> {
        if (size.0 as u32, size.1 as u32) != self.size {
            return Err(format!(
                "a picture of {}x{} for an encoder of {}x{}",
                size.0, size.1, self.size.0, self.size.1
            ));
        }
        self.upload(planes, pitch)?;
        let idr = keyframe || self.last.is_none();
        match self.encode_uploaded(idr) {
            Ok(data) => {
                self.ready.push(EncodedFrame {
                    data,
                    time,
                    keyframe: idr,
                });
                Ok(())
            }
            Err(error) => {
                // The references are in doubt: the next picture starts again.
                self.last = None;
                Err(error)
            }
        }
    }

    /// Copies the picture into the input surface.
    fn upload(&mut self, planes: &[&[u8]], pitch: usize) -> Result<(), String> {
        let [y, uv] = planes else {
            return Err("VA-API takes two planes (NV12 or P010)".into());
        };
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let row = width * if self.format.ten_bit { 2 } else { 1 };
        let rows = [height, height / 2];
        for (plane, rows) in [y, uv].iter().zip(rows) {
            if pitch < row || plane.len() < pitch * (rows - 1) + row {
                return Err(format!("a plane of {} bytes, too short", plane.len()));
            }
        }
        let va = &self.va;
        match &self.upload {
            Upload::Derived => {
                let mut image: sys::VAImage = unsafe { zeroed() };
                va.check(
                    unsafe { (va.api.derive_image)(va.display, self.surfaces[0], &mut image) },
                    "vaDeriveImage",
                )?;
                let copied = copy_into(va, &image, [y, uv], pitch, row, rows);
                unsafe { (va.api.destroy_image)(va.display, image.image_id) };
                copied
            }
            Upload::Image(image) => {
                copy_into(va, image, [y, uv], pitch, row, rows)?;
                va.check(
                    unsafe {
                        (va.api.put_image)(
                            va.display,
                            self.surfaces[0],
                            image.image_id,
                            0,
                            0,
                            width as c_uint,
                            height as c_uint,
                            0,
                            0,
                            width as c_uint,
                            height as c_uint,
                        )
                    },
                    "vaPutImage",
                )
            }
        }
    }

    /// Encodes the uploaded picture (an IDR picture, or one predicted from the last) and returns its bytes.
    fn encode_uploaded(&mut self, idr: bool) -> Result<Vec<u8>, String> {
        if idr {
            self.count = 0;
        }
        // The reconstructed surface this picture goes into, and the one holding the picture before.
        let reference = if idr { None } else { self.last };
        let current = if reference == Some(1) { 2 } else { 1 };
        let mut buffers = Vec::new();
        let result = self
            .make_buffers(idr, current, reference, &mut buffers)
            .and_then(|()| self.submit(&mut buffers));
        for &buffer in &buffers {
            self.va.destroy_buffer(buffer);
        }
        result?;
        let data = self.read_coded()?;
        if idr {
            self.idrs = self.idrs.wrapping_add(1);
        }
        self.rate_changed = false;
        self.last = Some(current);
        self.count = self.count.wrapping_add(1);
        Ok(data)
    }

    /// The picture's buffers, in the order the driver takes them: on an IDR picture the sequence's parameters, the
    /// rate control and the parameter sets; the picture's parameters; the slice header and the slice's parameters.
    fn make_buffers(
        &self,
        idr: bool,
        current: usize,
        reference: Option<usize>,
        buffers: &mut Vec<sys::VABufferID>,
    ) -> Result<(), String> {
        let va = &self.va;
        let context = self.context;
        if idr {
            buffers.push(match &self.stream {
                Stream::H264(stream) => va.buffer(
                    context,
                    sys::VABufferType_VAEncSequenceParameterBufferType,
                    &self.h264_sequence(stream),
                )?,
                Stream::Hevc(stream) => va.buffer(
                    context,
                    sys::VABufferType_VAEncSequenceParameterBufferType,
                    &self.hevc_sequence(stream),
                )?,
            });
            let frame_rate = sys::VAEncMiscParameterFrameRate {
                framerate: self.fps,
                ..Default::default()
            };
            buffers.push(misc(
                va,
                context,
                sys::VAEncMiscParameterType_VAEncMiscParameterTypeFrameRate,
                &frame_rate,
            )?);
            if let Some(quality_level) = self.quality_level {
                let quality = sys::VAEncMiscParameterBufferQualityLevel {
                    quality_level,
                    ..Default::default()
                };
                buffers.push(misc(
                    va,
                    context,
                    sys::VAEncMiscParameterType_VAEncMiscParameterTypeQualityLevel,
                    &quality,
                )?);
            }
        }
        if (idr || self.rate_changed) && self.rate_control != sys::VA_RC_CQP {
            let (rate, hrd) = self.rate(self.rate_changed);
            buffers.push(misc(
                va,
                context,
                sys::VAEncMiscParameterType_VAEncMiscParameterTypeRateControl,
                &rate,
            )?);
            buffers.push(misc(
                va,
                context,
                sys::VAEncMiscParameterType_VAEncMiscParameterTypeHRD,
                &hrd,
            )?);
        }
        let surface = |index: usize| self.surfaces[index];
        match &self.stream {
            Stream::H264(stream) => {
                let frame_num = self.count % (1 << crate::va_bits::H264_LOG2_MAX_FRAME_NUM);
                let picture = h264_picture(surface(current), self.count, 0);
                let previous = reference.map(|index| {
                    h264_picture(
                        surface(index),
                        self.count.wrapping_sub(1),
                        sys::VA_PICTURE_H264_SHORT_TERM_REFERENCE,
                    )
                });
                buffers.push(va.buffer(
                    context,
                    sys::VABufferType_VAEncPictureParameterBufferType,
                    &self.h264_picture_parameters(stream, idr, picture, previous, frame_num),
                )?);
                if idr && self.packed & sys::VA_ENC_PACKED_HEADER_SEQUENCE != 0 {
                    let (mut sps, sps_bits) = stream.sps();
                    let (pps, pps_bits) = stream.pps();
                    sps.extend_from_slice(&pps);
                    packed_header(
                        va,
                        context,
                        sys::VAEncPackedHeaderType_VAEncPackedHeaderSequence,
                        (&sps, sps_bits + pps_bits),
                        buffers,
                    )?;
                }
                if self.packed & sys::VA_ENC_PACKED_HEADER_SLICE != 0 {
                    let idr_pic_id = self.idrs % 2;
                    let (header, bits) = stream.slice_header(idr, frame_num, idr_pic_id);
                    packed_header(
                        va,
                        context,
                        sys::VAEncPackedHeaderType_VAEncPackedHeaderSlice,
                        (&header, bits),
                        buffers,
                    )?;
                }
                buffers.push(va.buffer(
                    context,
                    sys::VABufferType_VAEncSliceParameterBufferType,
                    &self.h264_slice(stream, idr, previous),
                )?);
            }
            Stream::Hevc(stream) => {
                let poc = self.count;
                let picture = hevc_picture(surface(current), poc, 0);
                let previous = reference.map(|index| {
                    hevc_picture(
                        surface(index),
                        poc.wrapping_sub(1),
                        sys::VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
                    )
                });
                buffers.push(va.buffer(
                    context,
                    sys::VABufferType_VAEncPictureParameterBufferType,
                    &self.hevc_picture_parameters(stream, idr, picture, previous),
                )?);
                if idr && self.packed & sys::VA_ENC_PACKED_HEADER_SEQUENCE != 0 {
                    let (mut headers, vps_bits) = stream.vps();
                    let (sps, sps_bits) = stream.sps();
                    let (pps, pps_bits) = stream.pps();
                    headers.extend_from_slice(&sps);
                    headers.extend_from_slice(&pps);
                    packed_header(
                        va,
                        context,
                        sys::VAEncPackedHeaderType_VAEncPackedHeaderSequence,
                        (&headers, vps_bits + sps_bits + pps_bits),
                        buffers,
                    )?;
                }
                if self.packed & sys::VA_ENC_PACKED_HEADER_SLICE != 0 {
                    let (header, bits) = stream.slice_header(idr, poc);
                    packed_header(
                        va,
                        context,
                        sys::VAEncPackedHeaderType_VAEncPackedHeaderSlice,
                        (&header, bits),
                        buffers,
                    )?;
                }
                buffers.push(va.buffer(
                    context,
                    sys::VABufferType_VAEncSliceParameterBufferType,
                    &hevc_slice(stream, idr, previous),
                )?);
            }
        }
        Ok(())
    }

    /// The rate control and its buffer: peak-constrained VBR (`bits_per_second` the peak, the mean a percentage of
    /// it) or CBR at the mean. `reset` after a bitrate change.
    fn rate(
        &self,
        reset: bool,
    ) -> (
        sys::VAEncMiscParameterRateControl,
        sys::VAEncMiscParameterHRD,
    ) {
        let peak = peak(self.bitrate, self.rate_control);
        let buffer = (u64::from(self.bitrate) * u64::from(BUFFER_FRAMES) / u64::from(self.fps))
            .min(u64::from(u32::MAX)) as u32;
        let mut rate = sys::VAEncMiscParameterRateControl {
            bits_per_second: peak,
            target_percentage: (u64::from(self.bitrate) * 100 / u64::from(peak.max(1)))
                .clamp(1, 100) as u32,
            // The window the rate is kept over: the buffer's length, in milliseconds.
            window_size: (u64::from(buffer) * 1000 / u64::from(peak.max(1))).max(1) as u32,
            ..Default::default()
        };
        let flags = unsafe { &mut rate.rc_flags.bits };
        flags.set_reset(u32::from(reset));
        // A skipped picture is a change the viewer never sees.
        flags.set_disable_frame_skip(1);
        let hrd = sys::VAEncMiscParameterHRD {
            buffer_size: buffer,
            initial_buffer_fullness: buffer / 4 * 3,
            ..Default::default()
        };
        (rate, hrd)
    }

    fn h264_sequence(&self, stream: &H264Stream) -> sys::VAEncSequenceParameterBufferH264 {
        let mut sequence: sys::VAEncSequenceParameterBufferH264 = unsafe { zeroed() };
        sequence.seq_parameter_set_id = 0;
        sequence.level_idc = stream.level_idc;
        sequence.intra_period = GOP;
        sequence.intra_idr_period = GOP;
        sequence.ip_period = 1;
        sequence.bits_per_second = self.bits_per_second();
        sequence.max_num_ref_frames = 1;
        sequence.picture_width_in_mbs = stream.width_mbs as u16;
        sequence.picture_height_in_mbs = stream.height_mbs as u16;
        let fields = unsafe { &mut sequence.seq_fields.bits };
        fields.set_chroma_format_idc(1);
        fields.set_frame_mbs_only_flag(1);
        fields.set_direct_8x8_inference_flag(1);
        fields.set_log2_max_frame_num_minus4(crate::va_bits::H264_LOG2_MAX_FRAME_NUM - 4);
        fields.set_pic_order_cnt_type(2);
        if stream.crop_right != 0 || stream.crop_bottom != 0 {
            sequence.frame_cropping_flag = 1;
            sequence.frame_crop_right_offset = stream.crop_right / 2;
            sequence.frame_crop_bottom_offset = stream.crop_bottom / 2;
        }
        sequence.vui_parameters_present_flag = 1;
        let vui = unsafe { &mut sequence.vui_fields.bits };
        vui.set_timing_info_present_flag(1);
        vui.set_bitstream_restriction_flag(1);
        vui.set_motion_vectors_over_pic_boundaries_flag(1);
        vui.set_log2_max_mv_length_horizontal(15);
        vui.set_log2_max_mv_length_vertical(15);
        sequence.num_units_in_tick = 1;
        sequence.time_scale = stream.time_scale();
        sequence
    }

    fn h264_picture_parameters(
        &self,
        stream: &H264Stream,
        idr: bool,
        picture: sys::VAPictureH264,
        previous: Option<sys::VAPictureH264>,
        frame_num: u32,
    ) -> sys::VAEncPictureParameterBufferH264 {
        let mut parameters: sys::VAEncPictureParameterBufferH264 = unsafe { zeroed() };
        parameters.CurrPic = picture;
        parameters.ReferenceFrames = [h264_none(); 16];
        if let Some(previous) = previous {
            parameters.ReferenceFrames[0] = previous;
        }
        parameters.coded_buf = self.coded;
        parameters.frame_num = frame_num as u16;
        parameters.pic_init_qp = FIXED_QP;
        let fields = unsafe { &mut parameters.pic_fields.bits };
        fields.set_idr_pic_flag(u32::from(idr));
        fields.set_reference_pic_flag(1);
        fields.set_entropy_coding_mode_flag(u32::from(stream.profile.cabac()));
        fields.set_deblocking_filter_control_present_flag(1);
        parameters
    }

    fn h264_slice(
        &self,
        stream: &H264Stream,
        idr: bool,
        previous: Option<sys::VAPictureH264>,
    ) -> sys::VAEncSliceParameterBufferH264 {
        let mut slice: sys::VAEncSliceParameterBufferH264 = unsafe { zeroed() };
        slice.macroblock_address = 0;
        slice.num_macroblocks = stream.width_mbs * stream.height_mbs;
        slice.macroblock_info = sys::VA_INVALID_ID;
        // VA-API's slice types are H.264's modulo 5: P 0, I 2.
        slice.slice_type = if idr { 2 } else { 0 };
        slice.idr_pic_id = (self.idrs % 2) as u16;
        slice.RefPicList0 = [h264_none(); 32];
        slice.RefPicList1 = [h264_none(); 32];
        if let Some(previous) = previous {
            slice.RefPicList0[0] = previous;
        }
        slice
    }

    fn hevc_sequence(&self, stream: &HevcStream) -> sys::VAEncSequenceParameterBufferHEVC {
        let blocks = stream.blocks;
        let mut sequence: sys::VAEncSequenceParameterBufferHEVC = unsafe { zeroed() };
        sequence.general_profile_idc = stream.profile_idc() as u8;
        sequence.general_level_idc = stream.level_idc;
        sequence.intra_period = GOP;
        sequence.intra_idr_period = GOP;
        sequence.ip_period = 1;
        sequence.bits_per_second = self.bits_per_second();
        sequence.pic_width_in_luma_samples = stream.width as u16;
        sequence.pic_height_in_luma_samples = stream.height as u16;
        let fields = unsafe { &mut sequence.seq_fields.bits };
        let depth = if stream.ten_bit { 2 } else { 0 };
        fields.set_chroma_format_idc(1);
        fields.set_bit_depth_luma_minus8(depth);
        fields.set_bit_depth_chroma_minus8(depth);
        fields.set_amp_enabled_flag(u32::from(stream.tools.amp));
        fields.set_sample_adaptive_offset_enabled_flag(u32::from(stream.tools.sao));
        fields.set_sps_temporal_mvp_enabled_flag(u32::from(stream.tools.temporal_mvp));
        // Every picture refers only to pictures before it.
        fields.set_low_delay_seq(1);
        sequence.log2_min_luma_coding_block_size_minus3 = (blocks.log2_min_cb - 3) as u8;
        sequence.log2_diff_max_min_luma_coding_block_size =
            (blocks.log2_ctb - blocks.log2_min_cb) as u8;
        sequence.log2_min_transform_block_size_minus2 = (blocks.log2_min_tb - 2) as u8;
        sequence.log2_diff_max_min_transform_block_size =
            (blocks.log2_max_tb - blocks.log2_min_tb) as u8;
        sequence.max_transform_hierarchy_depth_inter = blocks.max_depth_inter as u8;
        sequence.max_transform_hierarchy_depth_intra = blocks.max_depth_intra as u8;
        sequence.vui_parameters_present_flag = 1;
        let vui = unsafe { &mut sequence.vui_fields.bits };
        vui.set_vui_timing_info_present_flag(1);
        vui.set_bitstream_restriction_flag(1);
        vui.set_motion_vectors_over_pic_boundaries_flag(1);
        vui.set_restricted_ref_pic_lists_flag(1);
        vui.set_log2_max_mv_length_horizontal(15);
        vui.set_log2_max_mv_length_vertical(15);
        sequence.vui_num_units_in_tick = 1;
        sequence.vui_time_scale = stream.fps;
        sequence
    }

    fn hevc_picture_parameters(
        &self,
        stream: &HevcStream,
        idr: bool,
        picture: sys::VAPictureHEVC,
        previous: Option<sys::VAPictureHEVC>,
    ) -> sys::VAEncPictureParameterBufferHEVC {
        let tools = stream.tools;
        let mut parameters: sys::VAEncPictureParameterBufferHEVC = unsafe { zeroed() };
        parameters.decoded_curr_pic = picture;
        parameters.reference_frames = [hevc_none(); 15];
        if let Some(previous) = previous {
            parameters.reference_frames[0] = previous;
        }
        parameters.coded_buf = self.coded;
        // The picture motion vectors come from (the one reference), where they are used.
        parameters.collocated_ref_pic_index = if tools.temporal_mvp && !idr { 0 } else { 0xFF };
        parameters.pic_init_qp = FIXED_QP;
        parameters.nal_unit_type = if idr { 19 } else { 1 };
        let fields = unsafe { &mut parameters.pic_fields.bits };
        fields.set_idr_pic_flag(u32::from(idr));
        // 1 I, 2 P (a P picture as B slices is still one here).
        fields.set_coding_type(if idr { 1 } else { 2 });
        fields.set_reference_pic_flag(1);
        fields.set_sign_data_hiding_enabled_flag(u32::from(tools.sign_data_hiding));
        fields.set_transform_skip_enabled_flag(u32::from(tools.transform_skip));
        fields.set_cu_qp_delta_enabled_flag(u32::from(tools.cu_qp_delta));
        fields.set_pps_loop_filter_across_slices_enabled_flag(1);
        parameters
    }

    /// What the sequence's parameters say of the bitrate: the rate control's (the peak for VBR).
    fn bits_per_second(&self) -> u32 {
        if self.rate_control == sys::VA_RC_CQP {
            0
        } else {
            peak(self.bitrate, self.rate_control)
        }
    }

    /// Begins, renders and ends the picture on the input surface, and waits for it.
    fn submit(&self, buffers: &mut [sys::VABufferID]) -> Result<(), String> {
        let va = &self.va;
        va.check(
            unsafe { (va.api.begin_picture)(va.display, self.context, self.surfaces[0]) },
            "vaBeginPicture",
        )?;
        let rendered = va.check(
            unsafe {
                (va.api.render_picture)(
                    va.display,
                    self.context,
                    buffers.as_mut_ptr(),
                    buffers.len() as c_int,
                )
            },
            "vaRenderPicture",
        );
        // Ended even when rendering failed, so the context takes the next picture.
        let ended = va.check(
            unsafe { (va.api.end_picture)(va.display, self.context) },
            "vaEndPicture",
        );
        rendered?;
        ended?;
        va.check(
            unsafe { (va.api.sync_surface)(va.display, self.surfaces[0]) },
            "vaSyncSurface",
        )
    }

    /// The coded picture, its segments joined.
    fn read_coded(&self) -> Result<Vec<u8>, String> {
        let va = &self.va;
        let mut mapped: *mut c_void = null_mut();
        va.check(
            unsafe { (va.api.map_buffer)(va.display, self.coded, &mut mapped) },
            "vaMapBuffer (coded)",
        )?;
        let mut data = Vec::new();
        let mut overflow = false;
        let mut segment = mapped as *const sys::VACodedBufferSegment;
        while !segment.is_null() {
            let part = unsafe { &*segment };
            if part.status & sys::VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK != 0 {
                overflow = true;
            }
            if !part.buf.is_null() && part.size > 0 {
                let bytes = unsafe {
                    std::slice::from_raw_parts(part.buf as *const u8, part.size as usize)
                };
                data.extend_from_slice(bytes);
            }
            segment = part.next as *const sys::VACodedBufferSegment;
        }
        unsafe { (va.api.unmap_buffer)(va.display, self.coded) };
        if overflow {
            return Err("the coded picture did not fit its buffer".into());
        }
        if data.is_empty() {
            return Err("the encoder made nothing".into());
        }
        Ok(data)
    }
}

impl Drop for VaapiEncoder {
    fn drop(&mut self) {
        let va = &self.va;
        unsafe {
            if let Upload::Image(image) = &self.upload {
                (va.api.destroy_image)(va.display, image.image_id);
            }
            va.destroy_buffer(self.coded);
            if self.context != sys::VA_INVALID_ID {
                (va.api.destroy_context)(va.display, self.context);
            }
            if self.surfaces[0] != sys::VA_INVALID_ID {
                (va.api.destroy_surfaces)(
                    va.display,
                    self.surfaces.as_mut_ptr(),
                    self.surfaces.len() as c_int,
                );
            }
            (va.api.destroy_config)(va.display, self.config);
        }
    }
}

/// The best profile, entry point and rate control the driver has for `format` at `size`: a rate control that follows
/// the bitrate first, then the profile (H.264 High, Main, Constrained Baseline), then low power before not.
fn choose(va: &Va, format: EncodeFormat, size: (u32, u32)) -> Result<Choice, String> {
    let profiles: &[(sys::VAProfile, &str, Option<H264Profile>)] =
        match (format.codec, format.ten_bit) {
            (Codec::H264, _) => &[
                (
                    sys::VAProfile_VAProfileH264High,
                    "High",
                    Some(H264Profile::High),
                ),
                (
                    sys::VAProfile_VAProfileH264Main,
                    "Main",
                    Some(H264Profile::Main),
                ),
                (
                    sys::VAProfile_VAProfileH264ConstrainedBaseline,
                    "Constrained Baseline",
                    Some(H264Profile::ConstrainedBaseline),
                ),
            ],
            (Codec::H265, false) => &[(sys::VAProfile_VAProfileHEVCMain, "Main", None)],
            (Codec::H265, true) => &[(sys::VAProfile_VAProfileHEVCMain10, "Main 10", None)],
        };
    let rt_format = if format.ten_bit {
        sys::VA_RT_FORMAT_YUV420_10
    } else {
        sys::VA_RT_FORMAT_YUV420
    };
    let has = va.profiles()?;
    let mut usable = Vec::new();
    let mut refusals = Vec::new();
    for &(profile, profile_name, h264) in profiles {
        if !has.contains(&profile) {
            continue;
        }
        let entrypoints = va.entrypoints(profile);
        for entrypoint in [
            sys::VAEntrypoint_VAEntrypointEncSliceLP,
            sys::VAEntrypoint_VAEntrypointEncSlice,
        ] {
            if !entrypoints.contains(&entrypoint) {
                continue;
            }
            let caps = match va.attributes(profile, entrypoint, &ATTRIBUTES) {
                Ok(values) => Caps::new(&values),
                Err(error) => {
                    refusals.push(format!("{profile_name}: {error}"));
                    continue;
                }
            };
            if let Some(why) = caps.refusal(rt_format, size) {
                refusals.push(format!("{profile_name}: {why}"));
                continue;
            }
            let Some(rate_control) = caps.rate_control() else {
                refusals.push(format!("{profile_name}: no rate control"));
                continue;
            };
            usable.push(Choice {
                profile,
                profile_name,
                h264,
                entrypoint,
                rate_control,
                caps,
            });
        }
    }
    // A fixed QP last; stable, so the profile and entry point order stays.
    usable.sort_by_key(|choice| choice.rate_control == sys::VA_RC_CQP);
    usable.into_iter().next().ok_or_else(|| {
        if refusals.is_empty() {
            "no encoder for this format".into()
        } else {
            refusals.join(", ")
        }
    })
}

/// The bits a second the rate control is told: the peak for VBR, the mean for the others.
fn peak(bitrate: u32, rate_control: u32) -> u32 {
    if rate_control == sys::VA_RC_VBR {
        (f64::from(bitrate) * PEAK).min(f64::from(u32::MAX)) as u32
    } else {
        bitrate
    }
}

/// A picture of the stream for VA-API's H.264 lists: picture order counts two a frame (pic_order_cnt_type 2).
fn h264_picture(surface: sys::VASurfaceID, count: u32, flags: u32) -> sys::VAPictureH264 {
    let order = (count.wrapping_mul(2) & 0x7FFF_FFFF) as i32;
    sys::VAPictureH264 {
        picture_id: surface,
        frame_idx: count % (1 << crate::va_bits::H264_LOG2_MAX_FRAME_NUM),
        flags,
        TopFieldOrderCnt: order,
        BottomFieldOrderCnt: order,
        ..Default::default()
    }
}

fn h264_none() -> sys::VAPictureH264 {
    sys::VAPictureH264 {
        picture_id: sys::VA_INVALID_ID,
        flags: sys::VA_PICTURE_H264_INVALID,
        ..Default::default()
    }
}

fn hevc_picture(surface: sys::VASurfaceID, poc: u32, flags: u32) -> sys::VAPictureHEVC {
    sys::VAPictureHEVC {
        picture_id: surface,
        pic_order_cnt: (poc & 0x7FFF_FFFF) as i32,
        flags,
        ..Default::default()
    }
}

fn hevc_none() -> sys::VAPictureHEVC {
    sys::VAPictureHEVC {
        picture_id: sys::VA_INVALID_ID,
        flags: sys::VA_PICTURE_HEVC_INVALID,
        ..Default::default()
    }
}

fn hevc_slice(
    stream: &HevcStream,
    idr: bool,
    previous: Option<sys::VAPictureHEVC>,
) -> sys::VAEncSliceParameterBufferHEVC {
    let tools = stream.tools;
    let mut slice: sys::VAEncSliceParameterBufferHEVC = unsafe { zeroed() };
    slice.slice_segment_address = 0;
    slice.num_ctu_in_slice = stream.ctbs();
    // H.265's slice types: B 0, P 1, I 2.
    slice.slice_type = match (idr, tools.p_as_b) {
        (true, _) => 2,
        (false, false) => 1,
        (false, true) => 0,
    };
    slice.ref_pic_list0 = [hevc_none(); 15];
    slice.ref_pic_list1 = [hevc_none(); 15];
    if let Some(previous) = previous {
        slice.ref_pic_list0[0] = previous;
        if tools.p_as_b {
            slice.ref_pic_list1[0] = previous;
        }
    }
    slice.max_num_merge_cand = 5;
    let fields = unsafe { &mut slice.slice_fields.bits };
    fields.set_last_slice_of_pic_flag(1);
    fields.set_slice_temporal_mvp_enabled_flag(u32::from(tools.temporal_mvp && !idr));
    fields.set_slice_sao_luma_flag(u32::from(tools.sao));
    fields.set_slice_sao_chroma_flag(u32::from(tools.sao));
    fields.set_slice_loop_filter_across_slices_enabled_flag(1);
    fields.set_collocated_from_l0_flag(u32::from(tools.temporal_mvp && !idr));
    slice
}

/// A rate control (misc) parameter buffer: its type, then `value`.
fn misc<T: Copy>(
    va: &Va,
    context: sys::VAContextID,
    kind: sys::VAEncMiscParameterType,
    value: &T,
) -> Result<sys::VABufferID, String> {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Misc<V> {
        kind: sys::VAEncMiscParameterType,
        value: V,
    }
    va.buffer(
        context,
        sys::VABufferType_VAEncMiscParameterBufferType,
        &Misc {
            kind,
            value: *value,
        },
    )
}

/// A packed header (`bytes`, `bits` long, emulation prevention included) as the driver takes it: its parameters, then
/// its data.
fn packed_header(
    va: &Va,
    context: sys::VAContextID,
    kind: sys::VAEncPackedHeaderType,
    (bytes, bits): (&[u8], u32),
    buffers: &mut Vec<sys::VABufferID>,
) -> Result<(), String> {
    let parameters = sys::VAEncPackedHeaderParameterBuffer {
        type_: kind,
        bit_length: bits,
        has_emulation_bytes: 1,
        ..Default::default()
    };
    buffers.push(va.buffer(
        context,
        sys::VABufferType_VAEncPackedHeaderParameterBufferType,
        &parameters,
    )?);
    buffers.push(va.bytes(
        context,
        sys::VABufferType_VAEncPackedHeaderDataBufferType,
        bytes,
    )?);
    Ok(())
}

/// Copies the Y and U, V planes (`rows` rows of `row` bytes each, `pitch` apart) into `image`'s memory.
fn copy_into(
    va: &Va,
    image: &sys::VAImage,
    planes: [&[u8]; 2],
    pitch: usize,
    row: usize,
    rows: [usize; 2],
) -> Result<(), String> {
    for (plane, &rows) in rows.iter().enumerate() {
        let (offset, image_pitch) = (image.offsets[plane] as usize, image.pitches[plane] as usize);
        if image.num_planes < 2
            || image_pitch < row
            || offset + image_pitch * rows > image.data_size as usize
        {
            return Err(format!(
                "an image of {}x{} ({} planes) for a picture of {} bytes a row",
                image.width, image.height, image.num_planes, row
            ));
        }
    }
    let mut mapped: *mut c_void = null_mut();
    va.check(
        unsafe { (va.api.map_buffer)(va.display, image.buf, &mut mapped) },
        "vaMapBuffer (image)",
    )?;
    let base = mapped as *mut u8;
    for (plane, (source, &rows)) in planes.iter().zip(rows.iter()).enumerate() {
        let (offset, image_pitch) = (image.offsets[plane] as usize, image.pitches[plane] as usize);
        for line in 0..rows {
            // Checked above: the source has `rows` rows of `row` bytes, the image room for them.
            unsafe {
                copy_nonoverlapping(
                    source.as_ptr().add(line * pitch),
                    base.add(offset + line * image_pitch),
                    row,
                );
            }
        }
    }
    unsafe { (va.api.unmap_buffer)(va.display, image.buf) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> Caps {
        Caps::new(&[sys::VA_ATTRIB_NOT_SUPPORTED; 10])
    }

    #[test]
    fn rate_control_prefers_vbr_then_cbr() {
        let mut each = caps();
        each.rate_control = sys::VA_RC_CQP | sys::VA_RC_CBR | sys::VA_RC_VBR;
        assert_eq!(each.rate_control(), Some(sys::VA_RC_VBR));
        each.rate_control = sys::VA_RC_CQP | sys::VA_RC_CBR;
        assert_eq!(each.rate_control(), Some(sys::VA_RC_CBR));
        each.rate_control = sys::VA_RC_CQP;
        assert_eq!(each.rate_control(), Some(sys::VA_RC_CQP));
        each.rate_control = sys::VA_ATTRIB_NOT_SUPPORTED;
        assert_eq!(each.rate_control(), None);
        assert_eq!(peak(10_000_000, sys::VA_RC_VBR), 15_000_000);
        assert_eq!(peak(10_000_000, sys::VA_RC_CBR), 10_000_000);
    }

    #[test]
    fn caps_refuse_what_the_driver_cannot() {
        let mut each = caps();
        assert!(
            each.refusal(sys::VA_RT_FORMAT_YUV420, (1920, 1080))
                .is_some()
        );
        each.rt_format = sys::VA_RT_FORMAT_YUV420;
        assert!(
            each.refusal(sys::VA_RT_FORMAT_YUV420, (1920, 1080))
                .is_none()
        );
        assert!(
            each.refusal(sys::VA_RT_FORMAT_YUV420_10, (1920, 1080))
                .is_some()
        );
        each.max_size = (4096, 2304);
        assert!(
            each.refusal(sys::VA_RT_FORMAT_YUV420, (5120, 1440))
                .is_some()
        );
        each.max_refs = 0;
        assert!(
            each.refusal(sys::VA_RT_FORMAT_YUV420, (1920, 1080))
                .is_some()
        );
        each.max_refs = 0x0001_0001;
        assert!(
            each.refusal(sys::VA_RT_FORMAT_YUV420, (1920, 1080))
                .is_none()
        );
    }

    #[test]
    fn hevc_settings_follow_the_driver() {
        let mut each = caps();
        // Not said: the defaults, 16-aligned.
        assert_eq!(each.hevc_blocks(), (HevcBlocks::default(), 16));
        let unsaid = each.hevc_tools(false);
        assert!(
            unsaid.amp
                && unsaid.temporal_mvp
                && unsaid.cu_qp_delta
                && !unsaid.sao
                && !unsaid.p_as_b
        );
        assert!(!each.hevc_tools(true).cu_qp_delta);
        // CTBs up to 64, coding blocks down to 8, transforms 4 to 32, depths up to 3 and 2.
        let mut sizes = sys::VAConfigAttribValEncHEVCBlockSizes { value: 0 };
        let bits = unsafe { &mut sizes.bits };
        bits.set_log2_max_coding_tree_block_size_minus3(3);
        bits.set_log2_min_luma_coding_block_size_minus3(0);
        bits.set_log2_max_luma_transform_block_size_minus2(3);
        bits.set_log2_min_luma_transform_block_size_minus2(0);
        bits.set_max_max_transform_hierarchy_depth_inter(3);
        bits.set_max_max_transform_hierarchy_depth_intra(2);
        each.hevc_blocks = unsafe { sizes.value };
        let (blocks, align) = each.hevc_blocks();
        assert_eq!(align, 8);
        assert_eq!(
            blocks,
            HevcBlocks {
                log2_min_cb: 3,
                log2_ctb: 6,
                log2_min_tb: 2,
                log2_max_tb: 5,
                max_depth_inter: 3,
                max_depth_intra: 2,
            }
        );
        // SAO and AMP had, temporal MVP not, P pictures as B.
        let mut features = sys::VAConfigAttribValEncHEVCFeatures { value: 0 };
        let bits = unsafe { &mut features.bits };
        bits.set_sao(sys::VA_FEATURE_SUPPORTED);
        bits.set_amp(sys::VA_FEATURE_REQUIRED);
        bits.set_cu_qp_delta(sys::VA_FEATURE_SUPPORTED);
        each.hevc_features = unsafe { features.value };
        each.prediction =
            sys::VA_PREDICTION_DIRECTION_PREVIOUS | sys::VA_PREDICTION_DIRECTION_BI_NOT_EMPTY;
        let tools = each.hevc_tools(false);
        assert!(tools.sao && tools.amp && tools.cu_qp_delta && tools.p_as_b && !tools.temporal_mvp);
        assert!(!each.hevc_tools(true).cu_qp_delta);
    }

    #[test]
    fn quality_level_is_fastest_for_h264_and_middle_for_h265() {
        let mut each = caps();
        assert_eq!(each.quality_level(Codec::H264), None);
        each.quality_range = 7;
        assert_eq!(each.quality_level(Codec::H264), Some(7));
        assert_eq!(each.quality_level(Codec::H265), Some(4));
        each.quality_range = 1;
        assert_eq!(each.quality_level(Codec::H265), None);
    }

    /// On a machine with an Intel or AMD GPU: H.264 and H.265 pictures come out, the first an IDR picture with the
    /// parameter sets, and the shape the parameter sets say is the picture's. Elsewhere it opens nothing and passes.
    #[test]
    fn encodes_where_a_driver_opens() {
        for format in [
            EncodeFormat::H264,
            EncodeFormat {
                codec: Codec::H265,
                chroma444: false,
                ten_bit: false,
                hdr: false,
            },
        ] {
            let codec = match format.codec {
                Codec::H264 => VideoCodec::H264,
                Codec::H265 => VideoCodec::H265,
            };
            let config = EncoderConfig {
                codec,
                format,
                ..EncoderConfig::for_screen(1366, 766, 30)
            };
            let Ok(mut encoder) = VaapiEncoder::open(&config, format) else {
                continue;
            };
            let (width, height) = (1366usize, 766usize);
            let mut out = Vec::new();
            for index in 0..4u8 {
                let y = vec![16 + index * 30; width * height];
                let uv = vec![128u8; width * height / 2];
                encoder
                    .encode(
                        &[&y, &uv],
                        width,
                        (width, height),
                        i64::from(index),
                        index == 2,
                    )
                    .unwrap();
                encoder.poll(&mut out);
            }
            assert_eq!(out.len(), 4, "{}", encoder.name());
            let keyframes: Vec<bool> = out.iter().map(|frame| frame.keyframe).collect();
            assert_eq!(keyframes, [true, false, true, false]);
            let shape = crate::sps::shape(format.codec, &out[0].data).unwrap();
            assert_eq!(
                (shape.width, shape.height),
                (1366, 766),
                "{}",
                encoder.name()
            );
            encoder.set_bitrate(3_000_000).unwrap();
            let y = vec![60u8; width * height];
            let uv = vec![128u8; width * height / 2];
            encoder
                .encode(&[&y, &uv], width, (width, height), 9, false)
                .unwrap();
        }
    }
}
