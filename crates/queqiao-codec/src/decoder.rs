//! The H.264 decoder used by the viewer. First choice: Windows' H.264 decoder with D3D11 video
//! acceleration (it decodes on the GPU of any vendor). Fallback: OpenH264 on the CPU, on any PC.
//! Both hand out NV12 textures on our device. `QUEQIAO_FORCE=decode:software` or `decode:hardware`
//! forces one kind.

use std::sync::{Arc, mpsc};

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::core::{Error, Result};

use crate::amf_decode::AmfDecoder;
use crate::format::Codec;

pub use crate::config::DecoderChoice;
use crate::mf_decode::MfDecoder;
use crate::nvdec::NvdecDecoder;
use crate::software_decode::SoftwareDecoder;
use crate::vpl_decode::VplDecoder;

/// One decoded picture.
pub struct DecodedFrame {
    /// NV12, the picture's size. Owned by the decoder and reused after [`RING`] more frames.
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    /// The time given to [`H264Decoder::decode`] with the frame's data, in 100 ns units.
    pub time: i64,
}

/// How many decoded textures exist before the first one is written again.
pub const RING: usize = 4;

enum Backend {
    Hardware(Box<MfDecoder>),
    Software(Box<SoftwareDecoder>),
    Vpl {
        decoder: Option<Box<VplDecoder>>,
        jobs: Option<mpsc::SyncSender<VplDecodeJob>>,
        name: String,
    },
    Nvdec(Box<NvdecDecoder>),
    Amf(Box<AmfDecoder>),
}

pub struct H264Decoder {
    backend: Backend,
    skipped: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HevcBackend {
    Vpl,
    Nvdec,
    Amf,
    Windows,
}

pub(crate) fn hevc_backend(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
) -> Option<(HevcBackend, u8)> {
    select_hevc_backend(|backend| match backend {
        HevcBackend::Vpl => crate::vpl_decode::hevc_caps(device, context),
        HevcBackend::Nvdec => crate::nvdec::hevc_caps(device),
        HevcBackend::Amf => crate::amf_decode::hevc_caps(device, context),
        HevcBackend::Windows => {
            if crate::decodes_profile(device, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN)
                && crate::mf_decode::has_decoder(crate::VideoCodec::H265)
            {
                queqiao_core::protocol::hevc::MAIN
            } else {
                0
            }
        }
    })
}

fn select_hevc_backend(probe: impl Fn(HevcBackend) -> u8) -> Option<(HevcBackend, u8)> {
    use HevcBackend::*;
    [Vpl, Nvdec, Amf, Windows].into_iter().find_map(|backend| {
        let caps = probe(backend);
        (caps != 0).then_some((backend, caps))
    })
}

impl H264Decoder {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        choice: DecoderChoice,
    ) -> Result<Self> {
        Self::with_codec(crate::VideoCodec::H264, device, context, choice)
    }

    /// A decoder for `codec`: H.264 as `new`; AV1 through Windows' AV1 decoder only (no software fallback built in).
    pub fn with_codec(
        codec: crate::VideoCodec,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        choice: DecoderChoice,
    ) -> Result<Self> {
        let mut skipped = Vec::new();
        if choice == DecoderChoice::Vpl && codec == crate::VideoCodec::H264 {
            return Self::vpl(device, context, Codec::H264);
        }
        if choice == DecoderChoice::Nvdec && codec == crate::VideoCodec::H264 {
            return Self::nvdec(device, context, Codec::H264);
        }
        if choice == DecoderChoice::Amf && codec == crate::VideoCodec::H264 {
            return Self::amf(device, context, Codec::H264);
        }
        if codec == crate::VideoCodec::H265 {
            // Select the same backend that advertised the HEVC profiles for this adapter.
            // Creating a CUVID parser alone also succeeds on GPUs without an HEVC decoder.
            let (backend, _) = hevc_backend(device, context)
                .ok_or_else(|| Error::new(E_FAIL, "no supported H.265 decoder on this adapter"))?;
            return match backend {
                HevcBackend::Vpl => Self::vpl(device, context, Codec::H265),
                HevcBackend::Nvdec => Self::nvdec(device, context, Codec::H265),
                HevcBackend::Amf => Self::amf(device, context, Codec::H265),
                HevcBackend::Windows => {
                    MfDecoder::open(device, context, codec).map(|decoder| Self {
                        backend: Backend::Hardware(Box::new(decoder)),
                        skipped,
                    })
                }
            };
        }
        if codec != crate::VideoCodec::H264 {
            return MfDecoder::open(device, context, codec)
                .map(|decoder| Self {
                    backend: Backend::Hardware(Box::new(decoder)),
                    skipped: Vec::new(),
                })
                .map_err(|error| {
                    Error::new(
                        E_FAIL,
                        format!("{} decoding: {}", codec.name(), error.message()),
                    )
                });
        }
        if choice == DecoderChoice::Software {
            skipped.push("GPU decoding: not tried (software forced)".into());
        } else {
            match MfDecoder::open(device, context, codec) {
                Ok(decoder) => {
                    return Ok(Self {
                        backend: Backend::Hardware(Box::new(decoder)),
                        skipped,
                    });
                }
                Err(error) => skipped.push(format!("GPU decoding: {}", error.message())),
            }
        }
        if choice != DecoderChoice::Hardware {
            match SoftwareDecoder::open(device, context) {
                Ok(decoder) => {
                    return Ok(Self {
                        backend: Backend::Software(Box::new(decoder)),
                        skipped,
                    });
                }
                Err(error) => skipped.push(error.message()),
            }
        }
        Err(Error::new(E_FAIL, skipped.join("; ")))
    }

    /// Intel's oneVPL decoder for `codec` (H.264 or H.265, any chroma and depth the GPU decodes); its pictures come
    /// in the decoder's own format (NV12, P010, AYUV or Y410).
    pub fn vpl(device: &ID3D11Device, context: &ID3D11DeviceContext, codec: Codec) -> Result<Self> {
        VplDecoder::open(device, context, codec).map(|decoder| Self {
            backend: Backend::Vpl {
                name: decoder.name.clone(),
                decoder: Some(Box::new(decoder)),
                jobs: None,
            },
            skipped: Vec::new(),
        })
    }

    /// NVIDIA's NVDEC decoder for `codec`; its pictures come as BGRA (converted on the GPU).
    pub fn nvdec(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        codec: Codec,
    ) -> Result<Self> {
        NvdecDecoder::open(device, context, codec).map(|decoder| Self {
            backend: Backend::Nvdec(Box::new(decoder)),
            skipped: Vec::new(),
        })
    }

    /// AMD's AMF decoder for `codec` (8 or 10 bits, 4:2:0); its pictures come as NV12 or P010.
    pub fn amf(device: &ID3D11Device, context: &ID3D11DeviceContext, codec: Codec) -> Result<Self> {
        AmfDecoder::open(device, context, codec).map(|decoder| Self {
            backend: Backend::Amf(Box::new(decoder)),
            skipped: Vec::new(),
        })
    }

    pub fn name(&self) -> &str {
        match &self.backend {
            Backend::Hardware(decoder) => &decoder.name,
            Backend::Software(decoder) => &decoder.name,
            Backend::Vpl { name, .. } => name,
            Backend::Nvdec(decoder) => &decoder.name,
            Backend::Amf(decoder) => &decoder.name,
        }
    }

    /// What the stream turned out to be, for the oneVPL decoder once its headers were read ("H.265 4:4:4 10-bit");
    /// empty otherwise.
    pub fn stream(&self) -> String {
        match &self.backend {
            Backend::Vpl { decoder, .. } => decoder
                .as_ref()
                .map_or_else(String::new, |decoder| decoder.stream.clone()),
            Backend::Nvdec(decoder) => decoder.stream(),
            Backend::Amf(decoder) => decoder.stream(),
            _ => String::new(),
        }
    }

    /// True when frames are decoded on the GPU (the Windows decoder can also fall back to the CPU
    /// inside; then its frames arrive in memory and this turns false).
    pub fn is_hardware(&self) -> bool {
        match &self.backend {
            Backend::Hardware(decoder) => decoder.cpu_frames == 0,
            Backend::Software(_) => false,
            Backend::Vpl { .. } | Backend::Nvdec(_) | Backend::Amf(_) => true,
        }
    }

    /// Decoders tried before this one, each with the reason it was not used.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Decodes one access unit (Annex-B H.264, as the encoder produced it) and appends the pictures
    /// that are ready to `out`.
    pub fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<DecodedFrame>) -> Result<()> {
        match &mut self.backend {
            Backend::Hardware(decoder) => decoder.decode(data, time, out),
            Backend::Software(decoder) => decoder.decode(data, time, out),
            Backend::Vpl { decoder, .. } => decoder
                .as_mut()
                .ok_or_else(|| {
                    Error::new(E_FAIL, "oneVPL is decoding a picture in the background")
                })?
                .decode(data, time, out),
            Backend::Nvdec(decoder) => decoder.decode(data, time, out),
            Backend::Amf(decoder) => decoder.decode(data, time, out),
        }
    }
}

/// A oneVPL picture completed on its owning thread.
pub struct VplDecodeResult {
    pub pictures: Vec<DecodedFrame>,
    pub result: Result<()>,
}

struct VplDecodeJob {
    data: Arc<[u8]>,
    time: i64,
    done: mpsc::SyncSender<VplDecodeResult>,
}

impl H264Decoder {
    /// Move the oneVPL decoder to a dedicated thread on the first submission. It stays there,
    /// including driver cleanup. Dropping this decoder closes the queue without a thread join.
    /// Other backends keep using their synchronous API (some are COM apartment-bound).
    pub fn submit_vpl(
        &mut self,
        data: Arc<[u8]>,
        time: i64,
    ) -> Result<Option<mpsc::Receiver<VplDecodeResult>>> {
        let Backend::Vpl { decoder, jobs, .. } = &mut self.backend else {
            return Ok(None);
        };
        if let Some(mut decoder) = decoder.take() {
            let (send, input) = mpsc::sync_channel::<VplDecodeJob>(1);
            std::thread::Builder::new()
                .name("queqiao-onevpl-decode".into())
                .spawn(move || {
                    while let Ok(job) = input.recv() {
                        let mut pictures = Vec::new();
                        let result = decoder.decode(&job.data, job.time, &mut pictures);
                        let _ = job.done.send(VplDecodeResult { pictures, result });
                    }
                })
                .map_err(|error| Error::new(E_FAIL, error.to_string()))?;
            *jobs = Some(send);
        }
        let send = jobs
            .as_ref()
            .ok_or_else(|| Error::new(E_FAIL, "oneVPL decoding thread is gone"))?;
        let (done, output) = mpsc::sync_channel(1);
        send.try_send(VplDecodeJob { data, time, done })
            .map_err(|_| Error::new(E_FAIL, "oneVPL decoding thread cannot accept a picture"))?;
        Ok(Some(output))
    }
}

/// A few NV12 textures of one size, handed out in turn.
pub(crate) struct Nv12Ring {
    textures: Vec<ID3D11Texture2D>,
    next: usize,
    size: (u32, u32),
}

impl Nv12Ring {
    pub(crate) fn new() -> Self {
        Self {
            textures: Vec::new(),
            next: 0,
            size: (0, 0),
        }
    }

    pub(crate) fn next(
        &mut self,
        device: &ID3D11Device,
        size: (u32, u32),
    ) -> Result<ID3D11Texture2D> {
        if self.size != size || self.textures.is_empty() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: 0,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            self.textures.clear();
            for _ in 0..RING {
                let mut out: Option<ID3D11Texture2D> = None;
                unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }?;
                self.textures.extend(out);
            }
            self.size = size;
            self.next = 0;
        }
        let texture = self.textures[self.next % self.textures.len()].clone();
        self.next = (self.next + 1) % self.textures.len();
        Ok(texture)
    }
}

#[cfg(test)]
mod hevc_tests {
    use super::{HevcBackend, select_hevc_backend};
    use queqiao_core::protocol::hevc;

    #[test]
    fn media_foundation_only_adapter_selects_the_windows_decoder() {
        let selected = select_hevc_backend(|backend| match backend {
            HevcBackend::Windows => hevc::MAIN,
            _ => 0,
        });
        assert_eq!(selected, Some((HevcBackend::Windows, hevc::MAIN)));
        assert_eq!(select_hevc_backend(|_| 0), None);
    }

    #[test]
    fn the_advertised_profiles_belong_to_the_selected_backend() {
        let selected = select_hevc_backend(|backend| match backend {
            HevcBackend::Vpl => 0,
            HevcBackend::Nvdec => hevc::MAIN,
            _ => panic!("a working backend was already selected"),
        });
        assert_eq!(selected, Some((HevcBackend::Nvdec, hevc::MAIN)));
    }
}
