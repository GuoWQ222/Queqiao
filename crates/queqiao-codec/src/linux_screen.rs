//! The agent's encoding pipeline on Linux, with the API of Windows' `ScreenEncoder` (docs/LINUX.md): the captured
//! frame (B, G, R, X in memory) -> the encoder's input on the CPU -> the encoder. NVIDIA's NVENC on CUDA first (any
//! size it takes, the screen's own first), then Intel's or AMD's encoder through VA-API (va_encode.rs: H.264, H.265 at
//! 8 or 10 bits), OpenH264 within the software limits when no GPU encoder works, as on Windows; for AV1 without a GPU
//! encoder, SVT-AV1 on the CPU at the screen's own size (svt.rs). Inputs: NV12 (P010 for 10 bits) at the encode size
//! (cpu_convert.rs: BT.709 limited range, bilinear scaling, one thread per band), or for 4:4:4 the screen's pixels as
//! they are (NVENC converts them, as on Windows).
//!
//! Where the pictures are on the GPU (Wayland's DMA-BUFs, queqiao_capture's gpu.rs), NVENC opens CUDA on that GPU and
//! the input is made there: NV12 or P010 drawn by the GPU, or the screen's pixels as they are (widened for 10 bits),
//! copied by CUDA into NVENC's input; nothing passes through memory. Read back into memory for an encoder on the CPU,
//! and for VA-API (it takes its pictures from memory for now).

use std::time::Instant;

use queqiao_capture::{BgraImage, Context, Device, Frame, GpuImage, Picture, PictureRef};

use crate::config::{EncodedFrame, EncoderChoice, EncoderConfig, SoftwareTiming};
use crate::cpu_convert::{Tap, bgra_to_nv12, bgra_to_p010, bgra_to_rgb10, taps};
use crate::nvenc_cuda::{Input, NvencCuda};
use crate::software_core::SoftwareCore;
use crate::svt::SvtCore;
use crate::va_encode::VaapiEncoder;
use crate::{EncodeFormat, SOFTWARE_START, VideoCodec, candidate_sizes};

/// The CUDA GPU NVENC runs on: the first (the one driving the display on most desktops).
const CUDA_GPU: i32 = 0;

/// An encoder error (Windows: `windows::core::Error`), shared with macOS.
pub use crate::error::{Error, Result};

enum Backend {
    Nvenc(Box<NvencCuda>),
    /// Intel's or AMD's encoder (VA-API).
    Vaapi(Box<VaapiEncoder>),
    /// Boxed: OpenH264's encoder state is several kilobytes.
    Software(Box<SoftwareCore>),
    /// AV1 on the CPU (SVT-AV1).
    Svt(Box<SvtCore>),
}

/// The encoder a `ScreenEncoder` opened, as Windows' `H264Encoder`.
pub struct H264Encoder {
    backend: Backend,
    skipped: Vec<String>,
}

impl H264Encoder {
    /// Opens an encoder for pictures of `config`'s size: NVENC, then VA-API, unless software is forced (or the other
    /// GPU encoder is); then OpenH264 for H.264 unless a GPU encoder is forced. H.265: NVENC or VA-API; AV1 (NVENC API
    /// 12) and 4:4:4: NVENC only.
    pub fn new(config: &EncoderConfig, choice: EncoderChoice) -> Result<Self> {
        Self::on_gpu(config, choice, CUDA_GPU)
    }

    /// As `new`, NVENC on CUDA GPU `cuda` (the one the pictures are on).
    pub fn on_gpu(config: &EncoderConfig, choice: EncoderChoice, cuda: i32) -> Result<Self> {
        let mut skipped = Vec::new();
        match choice {
            EncoderChoice::Software => {
                skipped.push("hardware encoders: not tried (software forced)".into());
            }
            EncoderChoice::Vpl | EncoderChoice::Amf => {
                return Err(Error::new(format!("{choice:?}: Windows only")));
            }
            _ => {
                if choice != EncoderChoice::Vaapi {
                    match NvencCuda::open(cuda, config, config.format) {
                        Ok(encoder) => {
                            return Ok(Self {
                                backend: Backend::Nvenc(Box::new(encoder)),
                                skipped,
                            });
                        }
                        Err(error) => skipped.push(format!("Nvenc: {error}")),
                    }
                }
                if choice != EncoderChoice::Nvenc {
                    match VaapiEncoder::open(config, config.format) {
                        Ok(encoder) => {
                            return Ok(Self {
                                backend: Backend::Vaapi(Box::new(encoder)),
                                skipped,
                            });
                        }
                        Err(error) => skipped.push(format!("VA-API: {error}")),
                    }
                }
            }
        }
        // AV1 without a GPU encoder: SVT-AV1 (not when a GPU encoder is forced).
        if config.codec == VideoCodec::Av1
            && matches!(choice, EncoderChoice::Auto | EncoderChoice::Software)
        {
            match SvtCore::open(config) {
                Ok(core) => {
                    return Ok(Self {
                        backend: Backend::Svt(Box::new(core)),
                        skipped,
                    });
                }
                Err(error) => skipped.push(error),
            }
        }
        let software_possible = config.codec == VideoCodec::H264
            && config.format == EncodeFormat::H264
            && matches!(choice, EncoderChoice::Auto | EncoderChoice::Software);
        if software_possible {
            match SoftwareCore::open(config) {
                Ok(core) => {
                    return Ok(Self {
                        backend: Backend::Software(Box::new(core)),
                        skipped,
                    });
                }
                Err(error) => skipped.push(error),
            }
        }
        Err(Error::new(skipped.join("; ")))
    }

    pub fn name(&self) -> &str {
        match &self.backend {
            Backend::Nvenc(encoder) => encoder.name(),
            Backend::Vaapi(encoder) => encoder.name(),
            Backend::Software(core) => &core.name,
            Backend::Svt(core) => &core.name,
        }
    }

    pub fn is_hardware(&self) -> bool {
        matches!(self.backend, Backend::Nvenc(_) | Backend::Vaapi(_))
    }

    /// Whether it encodes the screen at its own size (a GPU encoder, or SVT-AV1); OpenH264 starts within
    /// SOFTWARE_START.
    fn takes_the_screens_size(&self) -> bool {
        matches!(
            self.backend,
            Backend::Nvenc(_) | Backend::Vaapi(_) | Backend::Svt(_)
        )
    }

    /// Where a software encoder's time goes.
    pub fn software_timing(&self) -> Option<SoftwareTiming> {
        match &self.backend {
            Backend::Software(core) => Some(core.timing),
            Backend::Svt(core) => Some(core.timing),
            Backend::Nvenc(_) | Backend::Vaapi(_) => None,
        }
    }

    /// Encoders tried before this one, each with the reason it was not used.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Settings the encoder did not accept (none: Media Foundation's list on Windows).
    pub fn refused_settings(&self) -> &[&'static str] {
        &[]
    }

    /// What the encoder makes.
    pub fn format(&self) -> EncodeFormat {
        match &self.backend {
            Backend::Nvenc(encoder) => encoder.format(),
            Backend::Vaapi(encoder) => encoder.format(),
            // AV1 is said by the config's codec; its format stays the 4:2:0 8-bit placeholder.
            Backend::Software(_) | Backend::Svt(_) => EncodeFormat::H264,
        }
    }

    /// What the encoder takes from memory.
    fn input(&self) -> Input {
        match &self.backend {
            Backend::Nvenc(encoder) => encoder.input(),
            Backend::Vaapi(encoder) => encoder.input(),
            Backend::Software(_) | Backend::Svt(_) => Input::Nv12,
        }
    }

    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        match &mut self.backend {
            Backend::Nvenc(encoder) => encoder.set_bitrate(bitrate),
            Backend::Vaapi(encoder) => encoder.set_bitrate(bitrate),
            Backend::Software(core) => core.set_bitrate(bitrate),
            Backend::Svt(core) => core.set_bitrate(bitrate),
        }
        .map_err(Error::new)
    }

    /// Whether the encoder keeps long-term references for `recover` (NVENC, when asked).
    pub fn recovers(&self) -> bool {
        matches!(&self.backend, Backend::Nvenc(encoder) if encoder.recovers())
    }

    /// After a loss, the viewer's last good frame being the one made at `good`: true when the next frame is made from
    /// what the viewer has, false when a keyframe is needed.
    pub fn recover(&mut self, good: i64) -> bool {
        match &mut self.backend {
            Backend::Nvenc(encoder) => encoder.recover(good).unwrap_or(false),
            _ => false,
        }
    }

    /// Encodes one picture now (every encoder here is synchronous) and collects it into `out`. `planes` as `input`
    /// says, rows `pitch` bytes apart; `convert_ms` (how long making them took) goes into the software timing.
    fn encode(
        &mut self,
        planes: &[&[u8]],
        pitch: usize,
        size: (usize, usize),
        (time, keyframe): (i64, bool),
        convert_ms: f64,
        out: &mut Vec<EncodedFrame>,
    ) -> Result<()> {
        match &mut self.backend {
            Backend::Nvenc(encoder) => {
                encoder
                    .encode(planes, pitch, time, keyframe)
                    .map_err(Error::new)?;
                encoder.poll(out);
            }
            Backend::Vaapi(encoder) => {
                encoder
                    .encode(planes, pitch, size, time, keyframe)
                    .map_err(Error::new)?;
                encoder.poll(out);
            }
            Backend::Software(core) => {
                let [y, uv] = planes else {
                    return Err(Error::new("OpenH264 takes NV12"));
                };
                core.encode_nv12(y, uv, pitch, size, time, keyframe, convert_ms)
                    .map_err(Error::new)?;
                core.poll(out);
            }
            Backend::Svt(core) => {
                let [y, uv] = planes else {
                    return Err(Error::new("SVT-AV1 takes NV12 here"));
                };
                core.encode_nv12(y, uv, pitch, size, time, keyframe, convert_ms)
                    .map_err(Error::new)?;
                core.poll(out);
            }
        }
        Ok(())
    }
}

/// Whether this PC can encode `codec` (as Windows' can_encode): H.264 always (OpenH264 is built in), H.265 when NVENC
/// or a VA-API driver opens for it, AV1 when NVENC does (1280x720 at 60 fps, closed again; AV1 needs NVENC API 12 and a
/// GPU that makes AV1). Not H.265 when software encoding is forced (tests: H.264 only then).
pub fn can_encode(codec: VideoCodec, _device: &Device) -> bool {
    match codec {
        VideoCodec::H264 => true,
        VideoCodec::H265 if crate::EncoderChoice::from_env() == crate::EncoderChoice::Software => {
            false
        }
        VideoCodec::H265 => {
            let format = EncodeFormat::from_name("hevc").unwrap_or(EncodeFormat::H264);
            let config = EncoderConfig {
                codec,
                format,
                ..EncoderConfig::for_screen(1280, 720, 60)
            };
            // The GPU encoders a session would try (OpenH264 makes no H.265).
            H264Encoder::new(&config, crate::EncoderChoice::from_env()).is_ok()
        }
        VideoCodec::Av1 => {
            let config = EncoderConfig {
                codec,
                ..EncoderConfig::for_screen(1280, 720, 60)
            };
            NvencCuda::open(CUDA_GPU, &config, EncodeFormat::H264).is_ok()
        }
    }
}

/// Whether NVENC here encodes H.265 4:4:4 at 8 bits (1280x720 opened and closed again; as Windows'
/// can_encode_hevc444). Not when software encoding is forced.
pub fn can_encode_hevc444(_device: &Device) -> bool {
    if crate::EncoderChoice::from_env() == crate::EncoderChoice::Software {
        return false;
    }
    let format = EncodeFormat {
        codec: crate::Codec::H265,
        chroma444: true,
        ten_bit: false,
        hdr: false,
    };
    let config = EncoderConfig {
        codec: VideoCodec::H265,
        format,
        ..EncoderConfig::for_screen(1280, 720, 60)
    };
    NvencCuda::open(CUDA_GPU, &config, format).is_ok()
}

pub struct ScreenEncoder {
    encoder: H264Encoder,
    config: EncoderConfig,
    screen: (u32, u32),
    columns: Vec<Tap>,
    rows: Vec<Tap>,
    nv12: Vec<u8>,
    /// 10-bit encoding: the converted picture (P010, or R10G10B10A2 words).
    ten_bit: Vec<u8>,
    /// The frame kept for the next encode (`keep`), as Windows copies the latest frame into a texture of its own:
    /// a captured frame is valid only until the next capture.
    kept: Option<Picture>,
    index: u32,
    notes: Vec<String>,
    bitrate: u32,
    /// The pictures come on the GPU (the capture's Device).
    pictures_on_gpu: bool,
    /// Why NVENC could not take a picture on the GPU: they are read back into memory since.
    gpu_input_failed: Option<String>,
    /// Whether the last picture encoded was on the GPU (the capture goes back to memory where the GPU fails).
    last_on_gpu: Option<bool>,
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

    /// As `with_limit`, in `codec` (H.265: NVENC only; AV1: NVENC, else SVT-AV1 on the CPU).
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

    /// As `with_codec`, making `format` (4:4:4 at the screen's own size only: its pixels go to NVENC as they are).
    #[allow(clippy::too_many_arguments)]
    pub fn with_format(
        device: &Device,
        _context: &Context,
        screen: (u32, u32),
        fps: u32,
        fixed_fps: bool,
        limit: Option<(u32, u32)>,
        codec: VideoCodec,
        format: EncodeFormat,
    ) -> Result<Self> {
        let mut notes = Vec::new();
        let mut choice = EncoderChoice::from_env();
        // NVENC on the GPU the pictures are on, so they stay there.
        let cuda = device.gpu().map_or(CUDA_GPU, |gpu| gpu.cuda_device());
        let mut limit = limit.unwrap_or((u32::MAX, u32::MAX));
        let mut fps = fps.max(1);
        let mut opened = None;
        // As on Windows: the screen's size or the largest that fits the limit; when only the software encoder
        // works, again within its starting limits.
        'attempts: for _ in 0..2 {
            for (w, h) in candidate_sizes(screen.0, screen.1) {
                if w.max(h) > limit.0 || w.min(h) > limit.1 {
                    continue;
                }
                if format.chroma444 && (w, h) != screen {
                    notes.push(format!(
                        "{w}x{h} refused: 4:4:4 is encoded at the screen's size"
                    ));
                    continue;
                }
                let config = EncoderConfig {
                    codec,
                    format,
                    ..EncoderConfig::for_screen(w, h, fps)
                };
                match H264Encoder::on_gpu(&config, choice, cuda) {
                    Ok(encoder) if encoder.takes_the_screens_size() || limit.0 != u32::MAX => {
                        opened = Some((encoder, config));
                        break 'attempts;
                    }
                    Ok(_) => {
                        let (long, short, max_fps) = SOFTWARE_START;
                        limit = (long, short);
                        if !fixed_fps {
                            fps = fps.min(max_fps);
                        }
                        choice = EncoderChoice::Software;
                        continue 'attempts;
                    }
                    Err(error) => notes.push(format!("{w}x{h} refused: {}", error.message())),
                }
            }
        }
        let (encoder, config) =
            opened.ok_or_else(|| Error::new(format!("no encoder: {}", notes.join("; "))))?;
        Ok(ScreenEncoder {
            columns: taps(screen.0, config.width),
            rows: taps(screen.1, config.height),
            screen,
            encoder,
            nv12: Vec::new(),
            ten_bit: Vec::new(),
            kept: None,
            index: 0,
            bitrate: config.bitrate,
            config,
            notes,
            pictures_on_gpu: device.gpu().is_some(),
            gpu_input_failed: None,
            last_on_gpu: None,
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

    /// Changes the bitrate for the next frames (adaptive bitrate: the network's estimate).
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        self.encoder.set_bitrate(bitrate)?;
        self.bitrate = bitrate;
        Ok(())
    }

    /// Whether the encoder can make a frame from an older one the viewer has, after a loss (`recover`), rather than a
    /// keyframe: NVIDIA's encoder asked for it (`want_recovery`).
    pub fn recovers(&self) -> bool {
        self.encoder.recovers()
    }

    /// After a loss, the viewer's last good frame being the one made at `good` (its time): true when the next frame is
    /// made from what the viewer has; false when a keyframe is needed (no recovery here, that frame too old, or the
    /// encoder refused).
    pub fn recover(&mut self, good: i64) -> bool {
        self.encoder.recover(good)
    }

    pub fn converter_description(&self) -> String {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().clamp(1, 8));
        if self.pictures_on_gpu && self.last_on_gpu != Some(false) {
            let nvenc = matches!(self.encoder.backend, Backend::Nvenc(_));
            return match (self.encoder.input(), nvenc, &self.gpu_input_failed) {
                (Input::Nv12, true, None) => {
                    "the GPU (BT.709, bilinear; pictures stay on the GPU, CUDA copies them to the encoder)".into()
                }
                (Input::Bgrx, true, None) => {
                    "none (the screen's pixels stay on the GPU; the encoder converts them)".into()
                }
                (Input::P010, true, None) => {
                    "the GPU (BT.709 in 10 bits, P010, bilinear; pictures stay on the GPU, CUDA copies them to the encoder)"
                        .into()
                }
                (Input::Rgb10, true, None) => {
                    "the GPU (the screen's pixels widened to 10 bits a colour; pictures stay on the GPU, the encoder converts them)"
                        .into()
                }
                (_, _, Some(why)) => format!("read back from the GPU into memory ({why}), then the CPU"),
                _ => "read back from the GPU into memory, then the CPU".into(),
            };
        }
        let converter = match self.encoder.input() {
            Input::Nv12 => format!("CPU (BT.709, bilinear, {threads} threads)"),
            Input::P010 => format!("CPU (BT.709 in 10 bits, P010, bilinear, {threads} threads)"),
            Input::Bgrx => "none (the encoder converts the screen's pixels)".into(),
            Input::Rgb10 => format!(
                "CPU (the screen's pixels widened to 10 bits a colour, {threads} threads; the encoder converts them)"
            ),
        };
        if !self.pictures_on_gpu {
            return converter;
        }
        match queqiao_capture::gpu_failure() {
            Some(why) => format!("{converter}; the pictures came in memory ({why})"),
            None => format!("{converter}; the pictures came in memory"),
        }
    }

    /// Sizes that were refused before this one was chosen.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Keeps a copy of `frame` for the next `encode_kept` (the frame itself is valid only until the next capture): in
    /// memory, or on the GPU where the frame is.
    pub fn keep(&mut self, frame: &Frame) {
        let kept = self.kept.get_or_insert_with(|| {
            Picture::Memory(BgraImage {
                width: 0,
                height: 0,
                pixels: Vec::new(),
            })
        });
        queqiao_capture::keep_frame(kept, frame);
    }

    /// Encodes the frame kept last; nothing before one was kept.
    pub fn encode_kept(&mut self, keyframe: bool) -> Result<Vec<EncodedFrame>> {
        let Some(kept) = self.kept.take() else {
            return Ok(Vec::new());
        };
        let result = match &kept {
            Picture::Memory(image) if image.pixels.is_empty() => Ok(Vec::new()),
            picture => self.encode(picture, keyframe),
        };
        self.kept = Some(kept);
        result
    }

    /// Converts and encodes `picture` (the screen's size, the agent's latest picture: a `&BgraImage` in memory or a
    /// `&Picture`, which may be on the GPU) now, as Windows' encode takes the agent's latest texture.
    pub fn encode<'a>(
        &mut self,
        picture: impl Into<PictureRef<'a>>,
        keyframe: bool,
    ) -> Result<Vec<EncodedFrame>> {
        match picture.into() {
            PictureRef::Memory(image) => {
                self.last_on_gpu = Some(false);
                self.encode_bgra(&image.pixels, image.width as usize * 4, keyframe)
            }
            PictureRef::Gpu(image) => {
                self.last_on_gpu = Some(true);
                self.encode_gpu(image, keyframe)
            }
        }
    }

    /// A picture on the GPU: NVENC takes it there (each input drawn there: NV12, P010, the screen's pixels as they are
    /// or widened to 10 bits); otherwise, or after that failed once, it is read back into memory.
    fn encode_gpu(&mut self, image: &GpuImage, keyframe: bool) -> Result<Vec<EncodedFrame>> {
        if (image.width(), image.height()) != self.screen {
            return Err(Error::new(format!(
                "a picture of {}x{} for a screen of {}x{}",
                image.width(),
                image.height(),
                self.screen.0,
                self.screen.1
            )));
        }
        if self.gpu_input_failed.is_none()
            && let Backend::Nvenc(encoder) = &mut self.encoder.backend
        {
            let time = i64::from(self.index) * 10_000_000 / i64::from(self.config.fps);
            match encoder.encode_gpu(image, time, keyframe || self.index == 0) {
                Ok(()) => {
                    let mut out = Vec::new();
                    encoder.poll(&mut out);
                    self.index += 1;
                    return Ok(out);
                }
                Err(error) => {
                    self.notes.push(format!(
                        "NVENC could not take the pictures on the GPU: {error}"
                    ));
                    self.gpu_input_failed = Some(error);
                }
            }
        }
        let pixels = image.read().map_err(Error::new)?;
        self.encode_bgra(&pixels.pixels, pixels.width as usize * 4, keyframe)
    }

    /// Converts and encodes B, G, R, X pixels of the screen's size (rows `stride` bytes apart). Returns the frames
    /// that came out: this one (both encoders are synchronous).
    pub fn encode_bgra(
        &mut self,
        pixels: &[u8],
        stride: usize,
        keyframe: bool,
    ) -> Result<Vec<EncodedFrame>> {
        let (screen_width, screen_height) = (self.screen.0 as usize, self.screen.1 as usize);
        let needed = stride * screen_height.saturating_sub(1) + screen_width * 4;
        if pixels.len() < needed || stride < screen_width * 4 {
            return Err(Error::new(format!(
                "a frame of {} bytes, {needed} needed",
                pixels.len()
            )));
        }
        let time = i64::from(self.index) * 10_000_000 / i64::from(self.config.fps);
        let picture = (time, keyframe || self.index == 0);
        let size = (self.config.width as usize, self.config.height as usize);
        let mut out = Vec::new();
        match self.encoder.input() {
            Input::Nv12 => {
                let started = Instant::now();
                bgra_to_nv12(pixels, stride, &self.columns, &self.rows, &mut self.nv12);
                let convert_ms = started.elapsed().as_secs_f64() * 1e3;
                let (y, uv) = self.nv12.split_at(size.0 * size.1);
                self.encoder
                    .encode(&[y, uv], size.0, size, picture, convert_ms, &mut out)?;
            }
            Input::P010 => {
                bgra_to_p010(pixels, stride, &self.columns, &self.rows, &mut self.ten_bit);
                let (y, uv) = self.ten_bit.split_at(size.0 * size.1 * 2);
                self.encoder
                    .encode(&[y, uv], size.0 * 2, size, picture, 0.0, &mut out)?;
            }
            Input::Bgrx => {
                self.encoder
                    .encode(&[pixels], stride, size, picture, 0.0, &mut out)?;
            }
            Input::Rgb10 => {
                // 4:4:4 is encoded at the screen's size: the pixels as they are, widened.
                bgra_to_rgb10(
                    pixels,
                    stride,
                    screen_width,
                    screen_height,
                    &mut self.ten_bit,
                );
                self.encoder.encode(
                    &[&self.ten_bit],
                    screen_width * 4,
                    size,
                    picture,
                    0.0,
                    &mut out,
                )?;
            }
        }
        self.index += 1;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture with something in it: a gradient with a box at `offset`.
    fn picture(width: usize, height: usize, offset: usize) -> Vec<u8> {
        let mut pixels = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let i = (y * width + x) * 4;
                let inside = (offset..offset + 64).contains(&x) && y < 64;
                let value = if inside { 255 } else { (x * 255 / width) as u8 };
                pixels[i..i + 4].copy_from_slice(&[value, (y * 255 / height) as u8, 128, 255]);
            }
        }
        pixels
    }

    /// Encodes 5 frames and decodes them with OpenH264 (H.264 only).
    fn encode_and_decode(encoder: &mut ScreenEncoder, (width, height): (usize, usize)) {
        let config = encoder.config().clone();
        let mut decoder = openh264::decoder::Decoder::new().unwrap();
        let mut decoded = 0;
        for index in 0..5 {
            let frames = encoder
                .encode_bgra(&picture(width, height, index * 40), width * 4, false)
                .unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].keyframe, index == 0, "frame {index}");
            if let Some(yuv) = decoder.decode(&frames[0].data).unwrap() {
                use openh264::formats::YUVSource;
                assert_eq!(
                    yuv.dimensions(),
                    (config.width as usize, config.height as usize)
                );
                decoded += 1;
            }
        }
        assert_eq!(decoded, 5);
    }

    #[test]
    fn software_frames_come_out_and_decode_at_the_encode_size() {
        // 2560x1440 goes down to the software limit's size.
        let (width, height) = (2560usize, 1440usize);
        let config = EncoderConfig::for_screen(width as u32, height as u32, 60);
        let mut encoder = ScreenEncoder {
            encoder: H264Encoder {
                backend: Backend::Software(Box::new(
                    SoftwareCore::open(&EncoderConfig::for_screen(1920, 1080, 30)).unwrap(),
                )),
                skipped: Vec::new(),
            },
            config: EncoderConfig {
                width: 1920,
                height: 1080,
                fps: 30,
                ..config
            },
            screen: (width as u32, height as u32),
            columns: taps(width as u32, 1920),
            rows: taps(height as u32, 1080),
            nv12: Vec::new(),
            ten_bit: Vec::new(),
            kept: None,
            index: 0,
            notes: Vec::new(),
            bitrate: 0,
            pictures_on_gpu: false,
            gpu_input_failed: None,
            last_on_gpu: None,
        };
        encode_and_decode(&mut encoder, (width, height));
        // The bitrate follows, a short buffer is refused, nothing is kept yet.
        encoder.set_bitrate(3_000_000).unwrap();
        assert_eq!(encoder.bitrate(), 3_000_000);
        assert!(encoder.encode_bgra(&[0u8; 16], width * 4, false).is_err());
        assert!(encoder.encode_kept(false).unwrap().is_empty());
        let timing = encoder.encoder().software_timing().unwrap();
        assert_eq!(timing.frames, 5);
    }

    #[test]
    fn the_chosen_encoder_encodes_the_screen() {
        // NVENC where the machine has it (at the screen's size), else OpenH264 within its limits.
        let (width, height) = (2560usize, 1440usize);
        let mut encoder = ScreenEncoder::new(
            &Device::default(),
            &Context,
            (width as u32, height as u32),
            60,
            false,
        )
        .unwrap();
        let config = encoder.config().clone();
        eprintln!(
            "{}: {}x{} at {} fps; {:?}",
            encoder.encoder().name(),
            config.width,
            config.height,
            config.fps,
            encoder.encoder().skipped()
        );
        if encoder.encoder().is_hardware() {
            assert_eq!((config.width, config.height, config.fps), (2560, 1440, 60));
        } else {
            assert!(config.width <= 1920 && config.height <= 1080, "{config:?}");
            assert_eq!(config.fps, 30);
            assert!(!encoder.notes().is_empty() || config.width == 1920);
        }
        encode_and_decode(&mut encoder, (width, height));
        encoder.set_bitrate(3_000_000).unwrap();
        let frames = encoder
            .encode_bgra(&picture(width, height, 7), width * 4, true)
            .unwrap();
        assert!(frames[0].keyframe);
    }

    /// AV1 where NVENC makes it (API 12 and a GPU with AV1), else from SVT-AV1 on the CPU (svt.rs) where that is
    /// usable: its keyframe carries the sequence header (what a decoder starts from), the next frame does not.
    /// Elsewhere the error says AV1.
    #[test]
    fn av1_from_nvenc_else_the_cpu() {
        let made = ScreenEncoder::with_codec(
            &Device::default(),
            &Context,
            (1920, 1080),
            30,
            false,
            None,
            VideoCodec::Av1,
        );
        let maker = if can_encode(VideoCodec::Av1, &Device::default()) {
            "NVENC AV1"
        } else if crate::can_encode_av1_software() {
            "SVT-AV1"
        } else {
            let error = made.err().unwrap();
            assert!(error.message().contains("AV1"), "{error}");
            return;
        };
        let mut encoder = made.unwrap();
        assert!(
            encoder.encoder().name().contains(maker),
            "{}",
            encoder.encoder().name()
        );
        // At the size asked for (OpenH264 would start within SOFTWARE_START).
        assert_eq!(
            (encoder.config().width, encoder.config().height),
            (1920, 1080)
        );
        let key = encoder
            .encode_bgra(&picture(1920, 1080, 0), 1920 * 4, true)
            .unwrap();
        assert!(key[0].keyframe);
        assert!(crate::is_keyframe(VideoCodec::Av1, &key[0].data));
        let next = encoder
            .encode_bgra(&picture(1920, 1080, 32), 1920 * 4, false)
            .unwrap();
        assert!(!next[0].keyframe);
        assert!(!crate::is_keyframe(VideoCodec::Av1, &next[0].data));
    }

    #[test]
    fn nvenc_makes_each_8bit_format_where_there_is_one() {
        let probe = NvencCuda::open(
            CUDA_GPU,
            &EncoderConfig::for_screen(640, 480, 30),
            EncodeFormat::H264,
        );
        if let Err(error) = probe {
            eprintln!("skipped: no NVENC here ({error})");
            return;
        }
        let (width, height) = (1920usize, 1080usize);
        for name in ["h264", "hevc", "h264_444", "hevc444"] {
            let format = EncodeFormat::from_name(name).unwrap();
            let codec = match format.codec {
                crate::Codec::H264 => VideoCodec::H264,
                crate::Codec::H265 => VideoCodec::H265,
            };
            let mut encoder = ScreenEncoder::with_format(
                &Device::default(),
                &Context,
                (width as u32, height as u32),
                60,
                false,
                None,
                codec,
                format,
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(encoder.encoder().is_hardware(), "{name}");
            assert_eq!(encoder.format(), format, "{name}");
            for index in 0..3 {
                let frames = encoder
                    .encode_bgra(&picture(width, height, index * 40), width * 4, false)
                    .unwrap();
                assert_eq!(frames.len(), 1, "{name}");
                assert_eq!(frames[0].keyframe, index == 0, "{name} frame {index}");
                if index == 0 {
                    let shape = crate::sps::shape(format.codec, &frames[0].data);
                    let expected = crate::sps::Shape {
                        width: width as u32,
                        height: height as u32,
                        chroma444: format.chroma444,
                        bit_depth: 8,
                    };
                    assert_eq!(shape, Some(expected), "{name}");
                }
            }
        }
    }
}
