//! The viewer's decoder on macOS, with the API of Windows' and Linux's `H264Decoder` (docs/LINUX.md): VideoToolbox
//! (vt_decode.rs: H.264 and H.265, on the hardware) into IOSurface-backed NV12 pictures the presenter draws with Metal
//! without a copy; OpenH264 for H.264 when software decoding is forced or VideoToolbox takes no session for the
//! stream. Each picture is a [`Picture`]: its surface, and its planes on the CPU for a presenter that converts there
//! (queqiao-display's yuv.rs).

use objc2_core_media::{kCMVideoCodecType_H264, kCMVideoCodecType_HEVC};
use objc2_video_toolbox::VTIsHardwareDecodeSupported;
use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig};
use openh264::formats::YUVSource;
use queqiao_capture::{Context, Device, NV12, P010, Surface};

use crate::VideoCodec;
use crate::config::DecoderChoice;
use crate::error::{Error, Result};
use crate::format::Codec;
use crate::vt_decode::{NO_SESSION, VtDecoder};

/// How many decoded pictures may be held at once (as Windows' ring of textures; here each frame owns its surface,
/// which goes back to the decoder's pool when the frame is dropped).
pub const RING: usize = 4;

/// How a picture's samples lie in memory (see [`Picture::read`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureFormat {
    /// 8-bit luma, then 8-bit U V pairs, half as many rows.
    Nv12,
    /// 16-bit samples, 10 bits in the high bits, as NV12 (10-bit H.265).
    P016,
}

/// A decoded picture (Windows: a texture; Linux: memory): an IOSurface-backed pixel buffer.
pub struct Picture {
    surface: Surface,
    pub format: PictureFormat,
}

impl Picture {
    /// The pixel buffer, for Metal (`CVMetalTextureCacheCreateTextureFromImage`, plane 0 as R8 or R16, plane 1 as RG8
    /// or RG16; BT.709 limited range).
    pub fn surface(&self) -> &Surface {
        &self.surface
    }

    /// Copies the picture into `out` as Linux's `Picture` lies (luma rows, then the U V rows, all `pitch` bytes apart):
    /// what queqiao-display's yuv.rs converts (`Layout::Nv12` or `Layout::P010`). Returns the pitch and the luma rows.
    pub fn read(&self, out: &mut Vec<u8>) -> Result<(usize, usize)> {
        let lock = self
            .surface
            .lock(true)
            .map_err(|e| Error::new(e.message()))?;
        let pitch = lock.pitch(0).max(lock.pitch(1));
        let (rows, chroma_rows) = (lock.rows(0), lock.rows(1));
        out.clear();
        out.resize(pitch * (rows + chroma_rows), 0);
        for (plane, first_row) in [(0, 0), (1, rows)] {
            let (source, source_pitch) = (lock.plane(plane), lock.pitch(plane));
            for (row, line) in source.chunks(source_pitch.max(1)).enumerate() {
                let at = (first_row + row) * pitch;
                let length = line.len().min(pitch);
                if let Some(target) = out.get_mut(at..at + length) {
                    target.copy_from_slice(&line[..length]);
                }
            }
        }
        Ok((pitch, rows))
    }
}

/// One decoded picture.
pub struct DecodedFrame {
    /// The picture (named as Windows' texture, so the viewer reads the same).
    pub texture: Picture,
    pub width: u32,
    pub height: u32,
    /// The time given to [`H264Decoder::decode`] with the frame's data, in 100 ns units.
    pub time: i64,
}

enum Inner {
    VideoToolbox(Box<VtDecoder>),
    OpenH264(Box<Decoder>),
}

pub struct H264Decoder {
    inner: Inner,
    codec: VideoCodec,
    choice: DecoderChoice,
    name: String,
    skipped: Vec<String>,
}

impl H264Decoder {
    pub fn new(device: &Device, context: &Context, choice: DecoderChoice) -> Result<Self> {
        Self::with_codec(VideoCodec::H264, device, context, choice)
    }

    /// A decoder for `codec`: VideoToolbox (Auto, Hardware: the hardware only), OpenH264 for H.264 (Software). No AV1
    /// yet (VideoToolbox decodes it on M3 and later; not wired).
    pub fn with_codec(
        codec: VideoCodec,
        _device: &Device,
        _context: &Context,
        choice: DecoderChoice,
    ) -> Result<Self> {
        let vt_codec = match codec {
            VideoCodec::H264 => Codec::H264,
            VideoCodec::H265 => Codec::H265,
            VideoCodec::Av1 => return Err(Error::new("AV1: no decoder on a Mac yet")),
        };
        match choice {
            DecoderChoice::Auto | DecoderChoice::Hardware => {
                let require = choice == DecoderChoice::Hardware;
                Ok(Self {
                    inner: Inner::VideoToolbox(Box::new(VtDecoder::new(vt_codec, require))),
                    codec,
                    choice,
                    name: format!("VideoToolbox {}", codec.name()),
                    skipped: Vec::new(),
                })
            }
            DecoderChoice::Software if codec == VideoCodec::H264 => Ok(Self {
                inner: Inner::OpenH264(Box::new(open_h264()?)),
                codec,
                choice,
                name: "OpenH264 decoder (software)".into(),
                skipped: vec!["VideoToolbox: not tried (software forced)".into()],
            }),
            other => Err(Error::new(format!(
                "{other:?} for {}: no such decoder on macOS",
                codec.name()
            ))),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the stream is, as the decoder sees it.
    pub fn stream(&self) -> String {
        match &self.inner {
            Inner::VideoToolbox(decoder) => format!(
                "{} 4:2:0{}",
                self.codec.name(),
                if decoder.ten_bit() { " 10-bit" } else { "" }
            ),
            Inner::OpenH264(_) => "H.264 4:2:0".into(),
        }
    }

    /// On the hardware (VideoToolbox says so once its session is made; until then, whether it has this codec there).
    pub fn is_hardware(&self) -> bool {
        match &self.inner {
            Inner::VideoToolbox(decoder) => decoder
                .hardware()
                .unwrap_or_else(|| hardware_decodes(self.codec)),
            Inner::OpenH264(_) => false,
        }
    }

    /// Decoders tried before this one, each with the reason it was not used.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Decodes one frame's data; the picture (if one came out) goes into `out`.
    pub fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<DecodedFrame>) -> Result<()> {
        if let Inner::VideoToolbox(decoder) = &mut self.inner {
            let mut pictures = Vec::new();
            let decoded = decoder.decode(data, time, &mut pictures);
            out.extend(
                pictures
                    .into_iter()
                    .map(|(surface, time)| frame(surface, time)),
            );
            match decoded {
                // VideoToolbox takes no session for this H.264 stream: OpenH264 from this keyframe on.
                Err(error)
                    if error.starts_with(NO_SESSION)
                        && self.codec == VideoCodec::H264
                        && self.choice == DecoderChoice::Auto =>
                {
                    self.skipped.push(error);
                    self.inner = Inner::OpenH264(Box::new(open_h264()?));
                    self.name = "OpenH264 decoder (software)".into();
                }
                other => return other.map_err(Error::new),
            }
        }
        let Inner::OpenH264(decoder) = &mut self.inner else {
            return Ok(());
        };
        let decoded = decoder
            .decode(data)
            .map_err(|e| Error::new(format!("OpenH264 decoder: {e}")))?;
        let Some(yuv) = decoded else {
            return Ok(());
        };
        let (width, height) = yuv.dimensions();
        let surface =
            Surface::new(width as u32, height as u32, NV12).map_err(|e| Error::new(e.message()))?;
        {
            let mut lock = surface.lock(false).map_err(|e| Error::new(e.message()))?;
            let (y_pitch, uv_pitch) = (lock.pitch(0), lock.pitch(1));
            let (y_stride, u_stride, v_stride) = yuv.strides();
            let luma = lock.plane_mut(0);
            for (row, source) in yuv.y().chunks(y_stride).take(height).enumerate() {
                luma[row * y_pitch..row * y_pitch + width].copy_from_slice(&source[..width]);
            }
            let chroma = lock.plane_mut(1);
            let rows = yuv.u().chunks(u_stride).zip(yuv.v().chunks(v_stride));
            for (row, (u_row, v_row)) in rows.take(height.div_ceil(2)).enumerate() {
                let target = &mut chroma[row * uv_pitch..row * uv_pitch + width.div_ceil(2) * 2];
                for ((pair, &u), &v) in target
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(u_row)
                    .zip(v_row)
                {
                    pair[0] = u;
                    pair[1] = v;
                }
            }
        }
        out.push(frame(surface, time));
        Ok(())
    }
}

/// A decoded surface as a frame.
fn frame(surface: Surface, time: i64) -> DecodedFrame {
    let format = if surface.pixel_format() == P010 {
        PictureFormat::P016
    } else {
        PictureFormat::Nv12
    };
    DecodedFrame {
        width: surface.width(),
        height: surface.height(),
        time,
        texture: Picture { surface, format },
    }
}

fn open_h264() -> Result<Decoder> {
    Decoder::with_api_config(OpenH264API::from_source(), DecoderConfig::new())
        .map_err(|e| Error::new(format!("OpenH264 decoder: {e}")))
}

/// Whether VideoToolbox decodes `codec` on this Mac's hardware.
fn hardware_decodes(codec: VideoCodec) -> bool {
    let kind = match codec {
        VideoCodec::H264 => kCMVideoCodecType_H264,
        VideoCodec::H265 => kCMVideoCodecType_HEVC,
        VideoCodec::Av1 => return false,
    };
    unsafe { VTIsHardwareDecodeSupported(kind) }
}

/// Whether this Mac can decode `codec`: H.264 always (VideoToolbox, OpenH264), H.265 where VideoToolbox decodes it on
/// the hardware (Apple silicon; Intel Macs from 2017: a screen's size at 60 frames in software would not keep up). AV1
/// not yet.
pub fn can_decode(codec: VideoCodec) -> bool {
    match codec {
        VideoCodec::H264 => true,
        VideoCodec::H265 => hardware_decodes(codec),
        VideoCodec::Av1 => false,
    }
}

/// Whether the GPU decodes AV1 itself: Apple silicon from M3 does, but VideoToolbox's AV1 decoder is not wired yet
/// (its format description needs the stream's AV1 configuration record), so the viewer never asks for AV1.
pub fn av1_decodes_on_gpu(_device: &Device) -> bool {
    false
}

/// What H.265 this Mac decodes (`protocol::hevc` bits): Main and Main 10 where VideoToolbox decodes H.265 on the
/// hardware. 4:4:4 is not claimed: Apple documents no H.265 4:4:4 decoding for its media engines (4:2:2 10-bit on
/// Apple silicon at most), so an agent sends a Mac viewer 4:2:0.
/// What H.265 this PC decodes (`hevc_decode_caps`), and in which codecs its decoders take recovery frames: none here
/// (untested: recovery.rs).
pub fn decode_caps(device: &Device, context: &Context) -> (u8, u8) {
    (hevc_decode_caps(device, context), 0)
}

pub fn hevc_decode_caps(_device: &Device, _context: &Context) -> u8 {
    use queqiao_core::protocol::hevc;
    if can_decode(VideoCodec::H265) {
        hevc::MAIN | hevc::MAIN10
    } else {
        0
    }
}
