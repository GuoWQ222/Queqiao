//! The agent's encoding pipeline on macOS, with the API of Windows' and Linux's `ScreenEncoder` (docs/LINUX.md): the
//! captured surface (NV12 in an IOSurface) -> VideoToolbox's hardware encoder, without a copy when the picture is
//! encoded at the screen's size; else scaled (and converted) on the GPU by VideoToolbox's pixel transfer first.
//! OpenH264 within its starting limits only when the hardware encoder takes none of the sizes: the hardware gets every
//! smaller size before software (attempts.rs).

use std::time::Instant;

use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferPool, kCVImageBufferColorPrimaries_ITU_R_709_2,
    kCVImageBufferTransferFunction_ITU_R_709_2, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    kCVReturnSuccess,
};
use objc2_video_toolbox::{
    VTPixelTransferSession, kVTPixelTransferPropertyKey_DestinationColorPrimaries,
    kVTPixelTransferPropertyKey_DestinationTransferFunction,
    kVTPixelTransferPropertyKey_DestinationYCbCrMatrix,
};
use queqiao_capture::{BGRA, BgraImage, Context, Device, Frame, NV12, Surface, sized_attributes};

use crate::attempts::{Attempt, attempts};
use crate::config::{EncodedFrame, EncoderChoice, EncoderConfig, SoftwareTiming};
use crate::error::{Error, Result};
use crate::software_core::SoftwareCore;
use crate::vt_encode::{Holding, VtEncoder};
use crate::{EncodeFormat, VideoCodec};

enum Backend {
    VideoToolbox(Box<VtEncoder>),
    /// Boxed: OpenH264's encoder state is several kilobytes.
    Software(Box<SoftwareCore>),
}

/// The encoder a `ScreenEncoder` opened, as Windows' `H264Encoder`.
pub struct H264Encoder {
    backend: Backend,
    skipped: Vec<String>,
}

impl H264Encoder {
    /// Opens an encoder for pictures of `config`'s size: VideoToolbox's hardware encoder unless software is forced,
    /// then OpenH264 (H.264 4:2:0 only) unless hardware is forced.
    pub fn new(config: &EncoderConfig, choice: EncoderChoice) -> Result<Self> {
        let mut skipped = Vec::new();
        if matches!(choice, EncoderChoice::Auto | EncoderChoice::Hardware) {
            match Self::hardware(config) {
                Ok(encoder) => return Ok(encoder),
                Err(error) => skipped.push(error.message()),
            }
        }
        if matches!(choice, EncoderChoice::Auto | EncoderChoice::Software) {
            match Self::software(config) {
                Ok(mut encoder) => {
                    encoder.skipped = skipped;
                    return Ok(encoder);
                }
                Err(error) => skipped.push(error.message()),
            }
        }
        if skipped.is_empty() {
            skipped.push(format!("{choice:?}: not on macOS"));
        }
        Err(Error::new(skipped.join("; ")))
    }

    /// VideoToolbox's hardware encoder.
    pub fn hardware(config: &EncoderConfig) -> Result<Self> {
        let encoder = VtEncoder::open(config).map_err(Error::new)?;
        Ok(Self {
            backend: Backend::VideoToolbox(Box::new(encoder)),
            skipped: Vec::new(),
        })
    }

    /// OpenH264 (H.264 4:2:0).
    pub fn software(config: &EncoderConfig) -> Result<Self> {
        if config.codec != VideoCodec::H264 || config.format != EncodeFormat::H264 {
            return Err(Error::new(format!(
                "OpenH264 makes H.264 4:2:0 only ({} asked)",
                config.format.name()
            )));
        }
        let core = SoftwareCore::open(config).map_err(Error::new)?;
        Ok(Self {
            backend: Backend::Software(Box::new(core)),
            skipped: Vec::new(),
        })
    }

    pub fn name(&self) -> &str {
        match &self.backend {
            Backend::VideoToolbox(encoder) => encoder.name(),
            Backend::Software(core) => &core.name,
        }
    }

    pub fn is_hardware(&self) -> bool {
        matches!(self.backend, Backend::VideoToolbox(_))
    }

    /// Where a software encoder's time goes.
    pub fn software_timing(&self) -> Option<SoftwareTiming> {
        match &self.backend {
            Backend::Software(core) => Some(core.timing),
            Backend::VideoToolbox(_) => None,
        }
    }

    /// Encoders tried before this one, each with the reason it was not used.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Settings the encoder did not take (VideoToolbox's properties it refused).
    pub fn refused_settings(&self) -> &[&'static str] {
        match &self.backend {
            Backend::VideoToolbox(encoder) => encoder.refused(),
            Backend::Software(_) => &[],
        }
    }

    /// Keyframes that came out without being asked for (after the first frame).
    pub fn unasked_keyframes(&self) -> u32 {
        match &self.backend {
            Backend::VideoToolbox(encoder) => encoder.unasked_keyframes(),
            Backend::Software(_) => 0,
        }
    }

    /// How frames the encoder holds back are got out, where it holds any (None: it holds none).
    pub fn held_frames(&self) -> Option<&'static str> {
        match &self.backend {
            Backend::VideoToolbox(encoder) => match encoder.holding() {
                Holding::None => None,
                Holding::CompleteEach => Some("each frame completed at once"),
                Holding::OneLate => {
                    Some("each frame out with the next (completing makes keyframes)")
                }
            },
            Backend::Software(_) => None,
        }
    }

    /// What the encoder makes.
    pub fn format(&self) -> EncodeFormat {
        match &self.backend {
            Backend::VideoToolbox(encoder) => encoder.format(),
            Backend::Software(_) => EncodeFormat::H264,
        }
    }

    /// The pixel format the encoder takes.
    fn input_format(&self) -> u32 {
        match &self.backend {
            Backend::VideoToolbox(encoder) => encoder.input_format(),
            Backend::Software(_) => NV12,
        }
    }

    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        match &mut self.backend {
            Backend::VideoToolbox(encoder) => encoder.set_bitrate(bitrate),
            Backend::Software(core) => core.set_bitrate(bitrate),
        }
        .map_err(Error::new)
    }

    /// Encodes `surface` (of the encoder's size and input format) now and collects it into `out`.
    fn encode(
        &mut self,
        surface: &Surface,
        (time, keyframe): (i64, bool),
        convert_ms: f64,
        out: &mut Vec<EncodedFrame>,
    ) -> Result<()> {
        match &mut self.backend {
            Backend::VideoToolbox(encoder) => encoder
                .encode(surface, time, keyframe, out)
                .map_err(Error::new),
            Backend::Software(core) => {
                let started = Instant::now();
                let lock = surface.lock(true).map_err(|e| Error::new(e.message()))?;
                let size = (surface.width() as usize, surface.height() as usize);
                let (y, uv) = (lock.plane(0), lock.plane(1));
                let (y_pitch, uv_pitch) = (lock.pitch(0), lock.pitch(1));
                // OpenH264's wrapper takes one pitch for both planes: the chroma copied when they differ.
                let packed;
                let uv = if uv_pitch == y_pitch {
                    uv
                } else {
                    packed = repitch(uv, uv_pitch, y_pitch, size.0, size.1.div_ceil(2));
                    &packed
                };
                let copy_ms = convert_ms + started.elapsed().as_secs_f64() * 1e3;
                core.encode_nv12(y, uv, y_pitch, size, time, keyframe, copy_ms)
                    .map_err(Error::new)?;
                core.poll(out);
                Ok(())
            }
        }
    }
}

/// `rows` rows of `width` bytes from rows `from` bytes apart into rows `to` bytes apart.
fn repitch(plane: &[u8], from: usize, to: usize, width: usize, rows: usize) -> Vec<u8> {
    let mut out = vec![0u8; to * rows];
    for (target, source) in out.chunks_exact_mut(to).zip(plane.chunks(from)) {
        let length = width.min(source.len()).min(target.len());
        target[..length].copy_from_slice(&source[..length]);
    }
    out
}

/// Whether this Mac can encode `codec`: H.264 always (OpenH264 is built in), H.265 when VideoToolbox's hardware
/// encoder opens for it (1280x720 at 60 fps, closed again; Apple silicon, and Intel Macs from 2017 or with a T2 chip).
/// Not H.265 when software encoding is forced (tests). No AV1: Apple's hardware makes none.
pub fn can_encode(codec: VideoCodec, _device: &Device) -> bool {
    match codec {
        VideoCodec::H264 => true,
        VideoCodec::H265 if EncoderChoice::from_env() == EncoderChoice::Software => false,
        VideoCodec::H265 => {
            let config = EncoderConfig::for_screen(1280, 720, 60).with_format(EncodeFormat {
                codec: crate::Codec::H265,
                chroma444: false,
                ten_bit: false,
                hdr: false,
            });
            VtEncoder::open(&config).is_ok()
        }
        VideoCodec::Av1 => false,
    }
}

/// Whether this Mac encodes H.265 4:4:4: no. VideoToolbox offers H.265 Main, Main 10 and (Apple silicon) Main 4:2:2
/// 10-bit, no 4:4:4 profile, and H.264 only 4:2:0 in hardware; a Mac sends 4:2:0 (a viewer asking for 4:4:4 gets
/// the agent's 4:2:0 fallback).
pub fn can_encode_hevc444(_device: &Device) -> bool {
    false
}

/// VideoToolbox's pixel transfer: scales and converts a picture on the GPU into a pool's buffer.
struct Transfer {
    session: CFRetained<VTPixelTransferSession>,
    pool: CFRetained<CVPixelBufferPool>,
    size: (u32, u32),
    format: u32,
}

// Used from the encoder's thread only.
unsafe impl Send for Transfer {}

impl Transfer {
    fn new((width, height): (u32, u32), format: u32) -> Result<Transfer> {
        let mut session: *mut VTPixelTransferSession = std::ptr::null_mut();
        let status =
            unsafe { VTPixelTransferSession::create(None, std::ptr::NonNull::from(&mut session)) };
        let session = std::ptr::NonNull::new(session)
            .filter(|_| status == 0)
            .ok_or_else(|| Error::new(format!("VTPixelTransferSessionCreate: {status}")))?;
        let session = unsafe { CFRetained::from_raw(session) };
        let as_session: &objc2_core_foundation::CFType = session.as_ref();
        // BT.709 out, as the encoders signal it (scaling keeps the screen's aspect: the size is in proportion).
        unsafe {
            for (key, value) in [
                (
                    kVTPixelTransferPropertyKey_DestinationYCbCrMatrix,
                    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                ),
                (
                    kVTPixelTransferPropertyKey_DestinationColorPrimaries,
                    kCVImageBufferColorPrimaries_ITU_R_709_2,
                ),
                (
                    kVTPixelTransferPropertyKey_DestinationTransferFunction,
                    kCVImageBufferTransferFunction_ITU_R_709_2,
                ),
            ] {
                crate::mac_cf::set_property(as_session, key, value.as_ref());
            }
        }
        let attributes = sized_attributes(width, height, format);
        let mut pool: *mut CVPixelBufferPool = std::ptr::null_mut();
        let status = unsafe {
            CVPixelBufferPool::create(
                None,
                None,
                Some(attributes.as_opaque()),
                std::ptr::NonNull::from(&mut pool),
            )
        };
        let pool = std::ptr::NonNull::new(pool)
            .filter(|_| status == kCVReturnSuccess)
            .ok_or_else(|| Error::new(format!("CVPixelBufferPoolCreate: {status}")))?;
        Ok(Transfer {
            session,
            pool: unsafe { CFRetained::from_raw(pool) },
            size: (width, height),
            format,
        })
    }

    /// `source` scaled and converted into a new buffer of the pool.
    fn convert(&self, source: &Surface) -> Result<Surface> {
        let mut target: *mut CVPixelBuffer = std::ptr::null_mut();
        let status = unsafe {
            CVPixelBufferPool::create_pixel_buffer(
                None,
                &self.pool,
                std::ptr::NonNull::from(&mut target),
            )
        };
        let target = std::ptr::NonNull::new(target)
            .filter(|_| status == kCVReturnSuccess)
            .ok_or_else(|| Error::new(format!("CVPixelBufferPoolCreatePixelBuffer: {status}")))?;
        let target = Surface::from_pixel_buffer(unsafe { CFRetained::from_raw(target) });
        let status = unsafe {
            self.session
                .transfer_image(source.pixel_buffer(), target.pixel_buffer())
        };
        if status != 0 {
            return Err(Error::new(format!(
                "VTPixelTransferSessionTransferImage {:?} -> {}x{}: {status}",
                source, self.size.0, self.size.1
            )));
        }
        Ok(target)
    }
}

pub struct ScreenEncoder {
    encoder: H264Encoder,
    config: EncoderConfig,
    screen: (u32, u32),
    /// Made when a picture first needs scaling or converting.
    transfer: Option<Transfer>,
    /// The frame kept for the next `encode_kept` (a retain: the capture's surface itself).
    kept: Option<Surface>,
    index: u32,
    /// The next frame's time in 100 ns units (it follows the rate, also when the rate changes).
    time: i64,
    notes: Vec<String>,
    bitrate: u32,
}

impl ScreenEncoder {
    /// An encoder for a screen of `screen` pixels at up to `fps` frames per second. With `fixed_fps` the rate is kept
    /// even for the software encoder (normally capped at 30).
    pub fn new(
        device: &Device,
        context: &Context,
        screen: (u32, u32),
        fps: u32,
        fixed_fps: bool,
    ) -> Result<Self> {
        Self::with_limit(device, context, screen, fps, fixed_fps, None)
    }

    /// As `new`, with the picture no larger than `limit` (long side, short side), e.g. (1280, 720).
    pub fn with_limit(
        device: &Device,
        context: &Context,
        screen: (u32, u32),
        fps: u32,
        fixed_fps: bool,
        limit: Option<(u32, u32)>,
    ) -> Result<Self> {
        Self::with_codec(
            device,
            context,
            screen,
            fps,
            fixed_fps,
            limit,
            VideoCodec::H264,
        )
    }

    /// As `with_limit`, in `codec` (H.265: the hardware only; AV1: none on a Mac).
    pub fn with_codec(
        device: &Device,
        context: &Context,
        screen: (u32, u32),
        fps: u32,
        fixed_fps: bool,
        limit: Option<(u32, u32)>,
        codec: VideoCodec,
    ) -> Result<Self> {
        let format = match codec {
            VideoCodec::H265 => EncodeFormat::from_name("hevc").unwrap_or(EncodeFormat::H264),
            _ => EncodeFormat::H264,
        };
        Self::with_format(
            device, context, screen, fps, fixed_fps, limit, codec, format,
        )
    }

    /// As `with_codec`, making `format` (H.265 Main 10 too; no 4:4:4 on a Mac).
    #[allow(clippy::too_many_arguments)]
    pub fn with_format(
        _device: &Device,
        _context: &Context,
        screen: (u32, u32),
        fps: u32,
        fixed_fps: bool,
        limit: Option<(u32, u32)>,
        codec: VideoCodec,
        format: EncodeFormat,
    ) -> Result<Self> {
        if codec == VideoCodec::Av1 {
            return Err(Error::new(
                "AV1: no encoder on a Mac (Apple's hardware makes none)",
            ));
        }
        let choice = EncoderChoice::from_env();
        let (list, mut notes) = attempts(screen, limit, fps, fixed_fps, choice, codec, format);
        let mut opened = None;
        for Attempt {
            width,
            height,
            fps,
            hardware,
        } in list
        {
            let config = EncoderConfig {
                codec,
                format,
                ..EncoderConfig::for_screen(width, height, fps)
            };
            let made = if hardware {
                H264Encoder::hardware(&config)
            } else {
                H264Encoder::software(&config)
            };
            match made {
                Ok(mut encoder) => {
                    encoder.skipped = notes.clone();
                    opened = Some((encoder, config));
                    break;
                }
                Err(error) => notes.push(format!(
                    "{width}x{height} {}: {}",
                    if hardware { "hardware" } else { "software" },
                    error.message()
                )),
            }
        }
        let (encoder, config) =
            opened.ok_or_else(|| Error::new(format!("no encoder: {}", notes.join("; "))))?;
        Ok(ScreenEncoder {
            screen,
            encoder,
            transfer: None,
            kept: None,
            index: 0,
            time: 0,
            bitrate: config.bitrate,
            config,
            notes,
        })
    }

    pub fn codec(&self) -> VideoCodec {
        self.config.codec
    }

    pub fn format(&self) -> EncodeFormat {
        self.encoder.format()
    }

    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }

    pub fn encoder(&self) -> &H264Encoder {
        &self.encoder
    }

    /// The bitrate now (it starts at `config().bitrate` and changes with `set_bitrate`).
    pub fn bitrate(&self) -> u32 {
        self.bitrate
    }

    /// Changes the bitrate for the next frames (adaptive bitrate: the network's estimate), on the running encoder.
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        self.encoder.set_bitrate(bitrate)?;
        self.bitrate = bitrate;
        Ok(())
    }

    /// Whether the encoder can make a frame from an older one the viewer has, after a loss: not here (VideoToolbox).
    pub fn recovers(&self) -> bool {
        false
    }

    /// After a loss: a keyframe is needed here (false).
    pub fn recover(&mut self, _good: i64) -> bool {
        false
    }

    /// Changes the frame rate the encoder plans for (and the frames' times) on the running encoder.
    pub fn set_frame_rate(&mut self, fps: u32) -> Result<()> {
        let fps = fps.max(1);
        if self.config.fps == fps {
            return Ok(());
        }
        // Frame timestamps still use the new cadence if the driver rejects the
        // optional ExpectedFrameRate hint. Avoid rewriting it on every frame.
        self.config.fps = fps;
        if let Backend::VideoToolbox(encoder) = &mut self.encoder.backend {
            encoder.set_frame_rate(fps).map_err(Error::new)?;
        }
        Ok(())
    }

    pub fn converter_description(&self) -> String {
        if (self.config.width, self.config.height) == self.screen {
            "none (the encoder takes the captured surface)".into()
        } else {
            "VideoToolbox's pixel transfer (GPU: scaling, BT.709)".into()
        }
    }

    /// Sizes that were refused before this one was chosen.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Keeps `frame` for the next `encode_kept` (its surface retained, not copied).
    pub fn keep(&mut self, frame: &Frame) {
        self.kept = Some(frame.surface().clone());
    }

    /// Encodes the frame kept last; nothing before one was kept.
    pub fn encode_kept(&mut self, keyframe: bool) -> Result<Vec<EncodedFrame>> {
        match self.kept.clone() {
            Some(surface) => self.encode(&surface, keyframe),
            None => Ok(Vec::new()),
        }
    }

    /// Encodes `surface` (the agent's latest picture, of the screen's size) now, as Windows' encode takes the agent's
    /// latest texture. Returns the frames that came out: this one.
    pub fn encode(&mut self, surface: &Surface, keyframe: bool) -> Result<Vec<EncodedFrame>> {
        let size = (self.config.width, self.config.height);
        let wanted = self.encoder.input_format();
        // VideoToolbox converts BGRA itself; anything else of another size or format goes through the transfer.
        let takes = surface.pixel_format() == wanted
            || (self.encoder.is_hardware() && wanted == NV12 && surface.pixel_format() == BGRA);
        let started = Instant::now();
        let input = if (surface.width(), surface.height()) == size && takes {
            surface.clone()
        } else {
            if self
                .transfer
                .as_ref()
                .is_none_or(|transfer| (transfer.size, transfer.format) != (size, wanted))
            {
                self.transfer = Some(Transfer::new(size, wanted)?);
            }
            match &self.transfer {
                Some(transfer) => transfer.convert(surface)?,
                None => return Err(Error::new("no pixel transfer")),
            }
        };
        let convert_ms = started.elapsed().as_secs_f64() * 1e3;
        let picture = (self.time, keyframe || self.index == 0);
        let mut out = Vec::new();
        self.encoder.encode(&input, picture, convert_ms, &mut out)?;
        self.index += 1;
        self.time += 10_000_000 / i64::from(self.config.fps.max(1));
        Ok(out)
    }

    /// Encodes B, G, R, X pixels of the screen's size (rows `stride` bytes apart): copied into a surface first
    /// (tests, probes; capture gives surfaces).
    pub fn encode_bgra(
        &mut self,
        pixels: &[u8],
        stride: usize,
        keyframe: bool,
    ) -> Result<Vec<EncodedFrame>> {
        let (width, height) = (self.screen.0 as usize, self.screen.1 as usize);
        let needed = stride * height.saturating_sub(1) + width * 4;
        if pixels.len() < needed || stride < width * 4 {
            return Err(Error::new(format!(
                "a frame of {} bytes, {needed} needed",
                pixels.len()
            )));
        }
        let mut packed = Vec::with_capacity(width * height * 4);
        for row in pixels.chunks(stride).take(height) {
            packed.extend_from_slice(&row[..width * 4]);
        }
        let image = BgraImage {
            width: self.screen.0,
            height: self.screen.1,
            pixels: packed,
        };
        let surface = Surface::from_bgra(&image).map_err(|e| Error::new(e.message()))?;
        self.encode(&surface, keyframe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DecoderChoice, H264Decoder};

    /// Encodes `count` frames of mid grey (a keyframe asked for at frame 3) and decodes them with VideoToolbox: each
    /// frame comes out at once, decodes to the grey it was made of (Y 126, U V 128 in BT.709 limited range).
    fn round_trip(codec: VideoCodec) {
        let (width, height) = (640u32, 360u32);
        let mut encoder =
            ScreenEncoder::with_codec(&Device, &Context, (width, height), 30, true, None, codec)
                .unwrap();
        eprintln!(
            "{}: {:?}, refused {:?}",
            encoder.encoder().name(),
            encoder.notes(),
            encoder.encoder().refused_settings()
        );
        let mut decoder =
            H264Decoder::with_codec(codec, &Device, &Context, DecoderChoice::Auto).unwrap();
        let pixels = vec![128u8; (width * height * 4) as usize];
        let mut pictures = Vec::new();
        for index in 0..6 {
            let frames = encoder
                .encode_bgra(&pixels, width as usize * 4, index == 3)
                .unwrap();
            assert_eq!(frames.len(), 1, "frame {index}");
            assert_eq!(
                frames[0].keyframe,
                index == 0 || index == 3,
                "frame {index}"
            );
            assert_eq!(
                crate::is_keyframe(codec, &frames[0].data),
                frames[0].keyframe,
                "frame {index}"
            );
            decoder
                .decode(&frames[0].data, frames[0].time, &mut pictures)
                .unwrap();
        }
        assert_eq!(pictures.len(), 6);
        let last = pictures.last().unwrap();
        assert_eq!((last.width, last.height), (width, height));
        let mut memory = Vec::new();
        let (pitch, rows) = last.texture.read(&mut memory).unwrap();
        assert_eq!(rows, height as usize);
        let y = memory[pitch * rows / 2 + width as usize / 2];
        let (u, v) = (memory[pitch * rows], memory[pitch * rows + 1]);
        assert!((i32::from(y) - 126).abs() <= 3, "Y {y}");
        assert!(
            [u, v].iter().all(|&c| (i32::from(c) - 128).abs() <= 3),
            "U V {u} {v}"
        );
        // The bitrate changes on the running encoder.
        encoder.set_bitrate(1_000_000).unwrap();
        assert_eq!(encoder.bitrate(), 1_000_000);
        let mut previous = pictures.last().unwrap().time;
        for fps in [60, 120, 60, 240] {
            encoder.set_frame_rate(fps).unwrap();
            let frames = encoder.encode_bgra(&pixels, width as usize * 4, false).unwrap();
            assert_eq!(frames.len(), 1);
            assert!(!frames[0].keyframe, "changing to {fps} fps reset the encoder");
            assert!(frames[0].time > previous);
            previous = frames[0].time;
            let mut out = Vec::new();
            decoder.decode(&frames[0].data, previous, &mut out).unwrap();
            assert_eq!(out.len(), 1);
        }
    }

    #[test]
    fn h264_round_trip() {
        round_trip(VideoCodec::H264);
    }

    #[test]
    fn h265_round_trip_where_the_hardware_makes_it() {
        if !can_encode(VideoCodec::H265, &Device) {
            eprintln!("no H.265 encoder here: skipped");
            return;
        }
        round_trip(VideoCodec::H265);
    }

    #[test]
    fn a_smaller_picture_is_scaled_on_the_gpu() {
        // 2560x1600 within a 1280x720 box: 1152x720 (the ladder's smallest size), scaled by the pixel transfer.
        let (width, height) = (2560usize, 1600usize);
        let mut encoder = ScreenEncoder::with_limit(
            &Device,
            &Context,
            (width as u32, height as u32),
            30,
            true,
            Some((1280, 720)),
        )
        .unwrap();
        eprintln!(
            "{}: {:?}; {}",
            encoder.encoder().name(),
            encoder.notes(),
            encoder.converter_description()
        );
        assert_eq!(
            (encoder.config().width, encoder.config().height),
            (1152, 720)
        );
        let pixels = vec![200u8; width * height * 4];
        let frames = encoder.encode_bgra(&pixels, width * 4, false).unwrap();
        assert!(frames[0].keyframe);
        assert_eq!(
            crate::sps::shape(crate::Codec::H264, &frames[0].data).map(|s| (s.width, s.height)),
            Some((1152, 720))
        );
    }

    /// A gradient with a box at `offset` (each frame different, as a changing screen).
    fn changing_picture(width: usize, height: usize, offset: usize) -> Vec<u8> {
        let mut pixels = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let inside = (offset..offset + 96).contains(&x) && (100..196).contains(&y);
                let value = if inside { 250 } else { (x * 255 / width) as u8 };
                let at = (y * width + x) * 4;
                pixels[at..at + 4].copy_from_slice(&[value, (y * 255 / height) as u8, 90, 255]);
            }
        }
        pixels
    }

    /// The same as an NV12 surface, as capture gives them (luma only changes; chroma grey).
    fn changing_nv12(width: u32, height: u32, offset: usize) -> Surface {
        let surface = Surface::new(width, height, NV12).unwrap();
        {
            let mut lock = surface.lock(false).unwrap();
            let pitch = lock.pitch(0);
            for (y, row) in lock.plane_mut(0).chunks_mut(pitch).enumerate() {
                for (x, sample) in row.iter_mut().take(width as usize).enumerate() {
                    let inside = (offset..offset + 96).contains(&x) && (100..196).contains(&y);
                    *sample = if inside {
                        235
                    } else {
                        (16 + x * 200 / width as usize) as u8
                    };
                }
            }
            lock.plane_mut(1).fill(128);
        }
        surface
    }

    /// Keyframes only where asked (the first frame and frame 10) in 24 changing frames at 1024x768, 60 fps, for each
    /// way the session drives the encoder: plainly, with bitrate changes, with a frame-rate change, from NV12 surfaces
    /// as capture gives them, and with each frame completed (as for an encoder that holds frames back, where one
    /// keyframe more is allowed if completing makes them: the encoder then stops completing). Every case's keyframes are
    /// said (a CI session of macOS 15 had every frame a keyframe).
    #[test]
    fn keyframes_only_where_asked() {
        let (width, height) = (1024u32, 768u32);
        let mut report = Vec::new();
        let mut failed = false;
        for case in [
            "plain",
            "bitrate changes",
            "frame rate change",
            "NV12 surfaces",
            "each frame completed",
        ] {
            let mut encoder = ScreenEncoder::with_codec(
                &Device,
                &Context,
                (width, height),
                60,
                true,
                None,
                VideoCodec::H264,
            )
            .unwrap();
            if case == "each frame completed" {
                match &mut encoder.encoder.backend {
                    Backend::VideoToolbox(vt) => vt.complete_each_frame(),
                    Backend::Software(_) => {
                        report.push(format!("{case}: skipped (no VideoToolbox encoder here)"));
                        continue;
                    }
                }
            }
            let (mut idr, mut with_sets, mut flagged) = (Vec::new(), Vec::new(), Vec::new());
            for index in 0..24usize {
                if case == "bitrate changes" && index % 3 == 2 {
                    encoder
                        .set_bitrate(2_000_000 + index as u32 * 150_000)
                        .unwrap();
                }
                if case == "frame rate change" && index == 6 {
                    encoder.set_frame_rate(30).unwrap();
                }
                let asked = index == 10;
                let frames = if case == "NV12 surfaces" {
                    encoder.encode(&changing_nv12(width, height, index * 16), asked)
                } else {
                    let pixels = changing_picture(width as usize, height as usize, index * 16);
                    encoder.encode_bgra(&pixels, width as usize * 4, asked)
                }
                .unwrap();
                for frame in frames {
                    if crate::is_keyframe(VideoCodec::H264, &frame.data) {
                        idr.push(index);
                    }
                    if crate::nal_types(&frame.data).contains(&7) {
                        with_sets.push(index);
                    }
                    if frame.keyframe {
                        flagged.push(index);
                    }
                }
            }
            let unasked = encoder.encoder().unasked_keyframes();
            let held = encoder.encoder().held_frames();
            let allowed_extra = usize::from(
                case == "each frame completed" && held.is_some_and(|h| h.contains("next")),
            );
            let ok = idr.len() <= 2 + allowed_extra
                && idr.contains(&0)
                && idr.contains(&10)
                && with_sets == idr
                && flagged == idr;
            failed |= !ok;
            report.push(format!(
                "{case} ({}; held frames: {held:?}): IDR at {idr:?}, parameter sets at {with_sets:?}, flagged at \
                 {flagged:?}, unasked {unasked}{}",
                encoder.encoder().name(),
                if ok { "" } else { " <- wrong" }
            ));
        }
        eprintln!("{}", report.join("\n"));
        assert!(!failed, "{}", report.join("; "));
    }
}
