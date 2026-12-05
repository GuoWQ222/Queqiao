//! Shows decoded pictures (NV12, P010, AYUV, Y410, BGRA) in a window through a D3D11 swap chain. The flip model (lowest latency,
//! Windows 10) is used when available, the older blit model otherwise. Pictures are converted to BGRA
//! and placed as the window says (crate::view: scaled to it, aspect kept, black bars; or a part at its own size) by
//! the GPU video processor, or by the CPU on devices without one (WARP, basic display drivers) or whose video
//! processor refuses the pictures (QUEQIAO_FORCE=present:cpu for tests). Presenting never waits for the display
//! refresh.

use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use windows::Win32::Foundation::{E_UNEXPECTED, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Error, Interface, Result};

use crate::view::{Placement, Span};
use crate::window::Window;
use crate::yuv::{Layout, picture_to_bgra_placed};

pub struct Presenter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// None only while [`Presenter::rebuild`] makes the next one, and after it failed.
    swap_chain: Option<IDXGISwapChain1>,
    window_size: (u32, u32),
    flip_model: bool,
    method: Option<Method>,
    gpu_refused: Option<String>,
}

enum Method {
    Gpu(Box<GpuBlit>),
    Cpu(Box<CpuBlit>),
}

impl Presenter {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        window: &Window,
    ) -> Result<Self> {
        let size = window.client_size();
        let (swap_chain, flip_model) = swap_chain(device, window, size, true)?;
        Ok(Self {
            device: device.clone(),
            context: context.clone(),
            swap_chain: Some(swap_chain),
            window_size: size,
            flip_model,
            method: None,
            gpu_refused: None,
        })
    }

    /// Draws with `device` from now on (another GPU's, or the same), through a new swap chain: the flip model where
    /// `flip` and the system has it, else the blit model. The window takes one flip-model swap chain at a time, so
    /// the one before goes first (D3D11 destroys it once its device's work is flushed). Failed, the presenter shows
    /// nothing (each show fails).
    pub fn rebuild(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        window: &Window,
        flip: bool,
    ) -> Result<()> {
        self.method = None;
        self.swap_chain = None;
        unsafe {
            self.context.ClearState();
            self.context.Flush();
        }
        let size = window.client_size();
        let (swap_chain, flip_model) = swap_chain(device, window, size, flip)?;
        self.device = device.clone();
        self.context = context.clone();
        // Black until the next picture (a swap chain never presented leaves the window's own empty surface shown).
        if let Ok(back) = unsafe { swap_chain.GetBuffer::<ID3D11Texture2D>(0) } {
            let mut target = None;
            if unsafe { device.CreateRenderTargetView(&back, None, Some(&mut target)) }.is_ok()
                && let Some(target) = target
            {
                unsafe { context.ClearRenderTargetView(&target, &[0.0, 0.0, 0.0, 1.0]) };
                let _ = unsafe { swap_chain.Present(0, DXGI_PRESENT(0)) };
            }
        }
        self.swap_chain = Some(swap_chain);
        self.window_size = size;
        self.flip_model = flip_model;
        self.gpu_refused = None;
        Ok(())
    }

    /// Whether the swap chain is the flip model's (else the blit model's).
    pub fn flip_model(&self) -> bool {
        self.flip_model
    }

    /// For reports: swap-chain model and conversion path.
    pub fn description(&self) -> String {
        let model = if self.flip_model {
            "flip model"
        } else {
            "blit model"
        };
        let method = match (&self.method, &self.gpu_refused) {
            (Some(Method::Gpu(_)), _) => "GPU video processor".to_string(),
            (Some(Method::Cpu(_)), Some(reason)) => format!("CPU ({reason})"),
            (Some(Method::Cpu(_)), None) => "CPU".to_string(),
            (None, _) => "nothing shown yet".to_string(),
        };
        format!("{model}, {method}")
    }

    /// Shows a decoded picture of `size` (width, height) in the window, where the window places it
    /// ([`Window::placement`]), and presents it.
    pub fn show(
        &mut self,
        nv12: &ID3D11Texture2D,
        size: (u32, u32),
        window: &Window,
    ) -> Result<()> {
        let placement = window.placement(size);
        let swap_chain = self.swap_chain.clone().ok_or(Error::from(E_UNEXPECTED))?;
        // The picture's own window (below the title bar, beside the scroll bars when there are any).
        let window_size = placement.area;
        if window_size != self.window_size {
            self.method = None;
            let format = DXGI_FORMAT_UNKNOWN;
            let flags = DXGI_SWAP_CHAIN_FLAG(0);
            unsafe { swap_chain.ResizeBuffers(0, window_size.0, window_size.1, format, flags) }?;
            self.window_size = window_size;
        }
        let back: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0) }?;
        let stale = match &self.method {
            Some(Method::Gpu(blit)) => blit.input != size,
            Some(Method::Cpu(blit)) => blit.input != size,
            None => true,
        };
        if stale {
            self.method = Some(self.choose(size)?);
        }
        let drawn = match self.method.as_mut() {
            Some(Method::Gpu(blit)) => blit.draw(nv12, &back, &placement),
            Some(Method::Cpu(blit)) => blit.draw(nv12, &back, &placement),
            None => Err(Error::from(E_UNEXPECTED)),
        };
        let gpu_failed = drawn.is_err() && matches!(self.method, Some(Method::Gpu(_)));
        if gpu_failed {
            // A driver may refuse the decoder's textures as video processor input: use the CPU from now on.
            self.gpu_refused = drawn.err().map(|error| error.message());
            let mut cpu = CpuBlit::new(&self.device, &self.context, size, self.window_size);
            cpu.draw(nv12, &back, &placement)?;
            self.method = Some(Method::Cpu(Box::new(cpu)));
        } else {
            drawn?;
        }
        drop(back);
        unsafe { swap_chain.Present(0, DXGI_PRESENT(0)) }.ok()
    }

    fn choose(&mut self, input: (u32, u32)) -> Result<Method> {
        if self.gpu_refused.is_none() && queqiao_core::forced("present").as_deref() == Some("cpu") {
            self.gpu_refused = Some("forced (present:cpu)".into());
        }
        if self.gpu_refused.is_none() {
            match GpuBlit::new(&self.device, &self.context, input, self.window_size) {
                Ok(blit) => return Ok(Method::Gpu(Box::new(blit))),
                Err(error) => self.gpu_refused = Some(error.message()),
            }
        }
        let cpu = CpuBlit::new(&self.device, &self.context, input, self.window_size);
        Ok(Method::Cpu(Box::new(cpu)))
    }
}

/// A swap chain for the picture's own window (below the title bar), `size` large: the flip model where `flip` and the
/// system has it (Windows 10; lowest latency), else the blit model; and which it is.
fn swap_chain(
    device: &ID3D11Device,
    window: &Window,
    size: (u32, u32),
    flip: bool,
) -> Result<(IDXGISwapChain1, bool)> {
    let factory: IDXGIFactory2 =
        unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent() }?;
    let mut desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: size.0,
        Height: size.1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        ..Default::default()
    };
    let hwnd = window.picture_hwnd();
    let none = None::<&IDXGIOutput>;
    if flip
        && let Ok(chain) =
            unsafe { factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, none) }
    {
        return Ok((chain, true));
    }
    // The blit model: before Windows 10, on drivers without the flip model, or asked for.
    desc.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
    desc.BufferCount = 1;
    let chain = unsafe { factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, none) }?;
    Ok((chain, false))
}

/// The aspect-preserving area of `output` that an `input`-sized picture fills, centred.
pub fn fit(input: (u32, u32), output: (u32, u32)) -> RECT {
    rect(crate::view::fit_span(input, output))
}

fn rect(span: Span) -> RECT {
    RECT {
        left: span.left as i32,
        top: span.top as i32,
        right: span.right() as i32,
        bottom: span.bottom() as i32,
    }
}

/// NV12 -> BGRA on the GPU, straight into the swap chain's buffer.
struct GpuBlit {
    input: (u32, u32),
    /// Whether the pictures come as RGB (NVIDIA's decoder converts them itself), as the stream's colour space was
    /// last set.
    rgb_input: Option<bool>,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// The picture's part and its place in the window as last set on the processor.
    placed: Option<Placement>,
}

impl GpuBlit {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        input: (u32, u32),
        output: (u32, u32),
    ) -> Result<Self> {
        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = context.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content) }?;
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0) }?;
        let whole = RECT {
            left: 0,
            top: 0,
            right: output.0 as i32,
            bottom: output.1 as i32,
        };
        let black = D3D11_VIDEO_COLOR {
            Anonymous: D3D11_VIDEO_COLOR_0 {
                RGBA: D3D11_VIDEO_COLOR_RGBA {
                    R: 0.0,
                    G: 0.0,
                    B: 0.0,
                    A: 1.0,
                },
            },
        };
        unsafe {
            let vc = &video_context;
            vc.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            vc.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            vc.VideoProcessorSetOutputTargetRect(&processor, true, Some(&whole));
            vc.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            if let Ok(vc1) = video_context.cast::<ID3D11VideoContext1>() {
                let yuv = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
                vc1.VideoProcessorSetStreamColorSpace1(&processor, 0, yuv);
                vc1.VideoProcessorSetOutputColorSpace1(
                    &processor,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                );
            } else {
                // Bit field: bit 2 YCbCr_Matrix = BT.709, bits 4-5 Nominal_Range = 16-235; output RGB full.
                let stream = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: 0b1_0100,
                };
                let out = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
                vc.VideoProcessorSetStreamColorSpace(&processor, 0, &stream);
                vc.VideoProcessorSetOutputColorSpace(&processor, &out);
            }
        }
        Ok(Self {
            input,
            rgb_input: None,
            video_device,
            video_context,
            enumerator,
            processor,
            placed: None,
        })
    }

    fn draw(
        &mut self,
        nv12: &ID3D11Texture2D,
        back: &ID3D11Texture2D,
        placement: &Placement,
    ) -> Result<()> {
        // The part of the picture shown and where (the black around it: the output's background).
        if self.placed != Some(*placement) {
            self.placed = Some(*placement);
            let (source, dest) = (rect(placement.source), rect(placement.dest));
            let vc = &self.video_context;
            unsafe {
                vc.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&source));
                vc.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dest));
            }
        }
        // YUV pictures (NV12, P010, AYUV, Y410) are BT.709 limited range; BGRA ones (NVDEC's, converted on the GPU)
        // full-range RGB already.
        let mut picture_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { nv12.GetDesc(&mut picture_desc) };
        let rgb = matches!(
            picture_desc.Format,
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM
        );
        if self.rgb_input != Some(rgb) {
            self.rgb_input = Some(rgb);
            if let Ok(vc1) = self.video_context.cast::<ID3D11VideoContext1>() {
                let space = if rgb {
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
                } else {
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
                };
                unsafe { vc1.VideoProcessorSetStreamColorSpace1(&self.processor, 0, space) };
            } else {
                let stream = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: if rgb { 0 } else { 0b1_0100 },
                };
                unsafe {
                    self.video_context.VideoProcessorSetStreamColorSpace(
                        &self.processor,
                        0,
                        &stream,
                    )
                };
            }
        }
        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut input: Option<ID3D11VideoProcessorInputView> = None;
        let mut output: Option<ID3D11VideoProcessorOutputView> = None;
        let (vd, en) = (&self.video_device, &self.enumerator);
        unsafe {
            vd.CreateVideoProcessorInputView(nv12, en, &input_desc, Some(&mut input))?;
            vd.CreateVideoProcessorOutputView(back, en, &output_desc, Some(&mut output))?;
        }
        let output = output.ok_or_else(|| Error::from(E_UNEXPECTED))?;
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: null_mut(),
            pInputSurface: ManuallyDrop::new(input),
            ppFutureSurfaces: null_mut(),
            ppPastSurfacesRight: null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: null_mut(),
        };
        let streams = std::slice::from_ref(&stream);
        let vc = &self.video_context;
        let result = unsafe { vc.VideoProcessorBlt(&self.processor, &output, 0, streams) };
        drop(ManuallyDrop::into_inner(stream.pInputSurface));
        result
    }
}

/// NV12 -> BGRA on the CPU: picture read back, converted and scaled in memory, written into the buffer.
struct CpuBlit {
    input: (u32, u32),
    output: (u32, u32),
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<ID3D11Texture2D>,
    /// The staging copy's format, width and height (the pictures').
    staging_key: Option<(DXGI_FORMAT, u32, u32)>,
    bgra: Vec<u8>,
}

impl CpuBlit {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        input: (u32, u32),
        output: (u32, u32),
    ) -> Self {
        Self {
            input,
            output,
            device: device.clone(),
            context: context.clone(),
            staging: None,
            staging_key: None,
            bgra: Vec::new(),
        }
    }

    /// Draws `picture` (any format the decoders give: NV12, P010, AYUV, Y410, BGRA) into `back`. The staging copy
    /// follows the picture: a decoder switched in a session (another codec, 4:4:4 to 4:2:0) gives another format.
    fn draw(
        &mut self,
        picture: &ID3D11Texture2D,
        back: &ID3D11Texture2D,
        placement: &Placement,
    ) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { picture.GetDesc(&mut desc) };
        let layout = match desc.Format {
            DXGI_FORMAT_NV12 => Layout::Nv12,
            DXGI_FORMAT_P010 => Layout::P010,
            DXGI_FORMAT_AYUV => Layout::Ayuv,
            DXGI_FORMAT_Y410 => Layout::Y410,
            DXGI_FORMAT_B8G8R8A8_UNORM => Layout::Bgra,
            other => {
                return Err(Error::new(
                    E_UNEXPECTED,
                    format!("pictures in {other:?} cannot be drawn by the CPU"),
                ));
            }
        };
        let key = (desc.Format, desc.Width, desc.Height);
        if self.staging.is_none() || self.staging_key != Some(key) {
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            desc.MipLevels = 1;
            desc.ArraySize = 1;
            let mut out: Option<ID3D11Texture2D> = None;
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut out)) }?;
            self.staging = out;
            self.staging_key = Some(key);
        }
        let staging = self
            .staging
            .as_ref()
            .ok_or_else(|| Error::from(E_UNEXPECTED))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.CopyResource(staging, picture);
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        // The shown part (the picture's size) of planes as high as the texture (a decoder's may be padded).
        let (width, height) = (
            (self.input.0 as usize).min(key.1 as usize),
            (self.input.1 as usize).min(key.2 as usize),
        );
        let (pitch, rows) = (mapped.RowPitch as usize, key.2 as usize);
        let length = layout.bytes(pitch, rows);
        // Never past what Windows mapped (DepthPitch: the whole subresource, where the driver says it).
        if mapped.DepthPitch != 0 && (mapped.DepthPitch as usize) < length {
            unsafe { self.context.Unmap(staging, 0) };
            return Err(Error::new(
                E_UNEXPECTED,
                format!(
                    "the mapped picture is {} bytes, {length} needed",
                    mapped.DepthPitch
                ),
            ));
        }
        let data = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), length) };
        let out_size = (self.output.0 as usize, self.output.1 as usize);
        self.bgra.resize(out_size.0 * out_size.1 * 4, 0);
        picture_to_bgra_placed(
            data,
            pitch,
            rows,
            layout,
            (width, height),
            &mut self.bgra,
            out_size,
            placement.source,
            placement.dest,
        );
        unsafe {
            self.context.Unmap(staging, 0);
            let row_pitch = self.output.0 * 4;
            let bytes = self.bgra.as_ptr().cast();
            self.context
                .UpdateSubresource(back, 0, None, bytes, row_pitch, 0);
        }
        Ok(())
    }
}
