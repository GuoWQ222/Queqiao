//! The session picture drawn by the GPU on macOS: a CAMetalLayer in the session window, and a shader that turns the
//! decoder's planes (NV12 and P010 4:2:0, 8- and 16-bit 4:4:4; BT.709 limited range, as the encoders make them) into
//! RGB, scaled to the window with its aspect kept and black bars around (as yuv.rs does on the CPU, the same
//! coefficients). The layer waits for the screen's refresh (display sync), with at most three pictures on their way.
//!
//! Pictures in memory are written into textures of their own (three sets, so the one written is never one the GPU
//! still reads); a decoder's CVPixelBuffer is read where it lies through a CVMetalTextureCache.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use dispatch2::MainThreadBound;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount,
    CVPixelBufferGetWidthOfPlane, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVPixelFormatType_420YpCbCr10BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLSize, MTLStorageMode, MTLStoreAction,
    MTLTexture, MTLTextureDescriptor, MTLTextureUsage, MTLViewport,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use queqiao_codec::Picture;

use super::main_loop::on_main_sync;
use super::window::Native;
use super::{Error, Result};
use crate::yuv::Layout;

/// The shader: a triangle over the whole viewport (the picture's place in the window), its colour from the planes.
const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Out {
    float4 position [[position]];
    float2 uv;
};

vertex Out queqiao_vertex(uint id [[vertex_id]]) {
    float2 uv = float2((id << 1) & 2, id & 2);
    Out out;
    out.position = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}

struct Params {
    // What a sample's normalised value is multiplied by to give 8-bit code values (255 for 8 bits; 16-bit samples
    // with 10 bits in their high bits: 65535 / 256).
    float scale;
    // 2: luma and one plane of U V pairs; 3: luma, U and V planes.
    uint planes;
};

fragment float4 queqiao_fragment(Out in [[stage_in]],
                                 texture2d<float> luma [[texture(0)]],
                                 texture2d<float> first [[texture(1)]],
                                 texture2d<float> second [[texture(2)]],
                                 constant Params& p [[buffer(0)]]) {
    constexpr sampler s(filter::linear, address::clamp_to_edge);
    float y = luma.sample(s, in.uv).r * p.scale;
    float2 c = p.planes == 2
        ? first.sample(s, in.uv).rg * p.scale
        : float2(first.sample(s, in.uv).r, second.sample(s, in.uv).r) * p.scale;
    // BT.709, limited range.
    float l = (y - 16.0) / 219.0;
    float u = (c.x - 128.0) / 224.0;
    float v = (c.y - 128.0) / 224.0;
    float3 rgb = float3(l + 1.5748 * v, l - 0.1873 * u - 0.4681 * v, l + 1.8556 * u);
    return float4(saturate(rgb), 1.0);
}
"#;

/// The shader's parameters (as `Params`).
#[repr(C)]
struct Params {
    scale: f32,
    planes: u32,
}

type Device = ProtocolObject<dyn MTLDevice>;
type Texture = ProtocolObject<dyn MTLTexture>;
type CommandBuffer = ProtocolObject<dyn MTLCommandBuffer>;

/// One set of textures for a picture in memory, and the drawing that last read them.
struct Slot {
    planes: Vec<Retained<Texture>>,
    /// The layout and size they were made for.
    made_for: Option<(Layout, usize, usize)>,
    in_use: Option<Retained<CommandBuffer>>,
}

pub(super) struct MetalPresenter {
    native: Arc<MainThreadBound<Native>>,
    device: Retained<Device>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    layer: Retained<CAMetalLayer>,
    slots: Vec<Slot>,
    next: usize,
    /// Textures in shared memory (Apple's GPUs) or managed (Intel Macs' GPUs, which cannot share textures).
    storage: MTLStorageMode,
    /// The cache that turns CVPixelBuffers into textures, made when the first comes; their textures kept until the
    /// GPU has drawn them.
    cache: Option<CFRetained<CVMetalTextureCache>>,
    held: Vec<(CFRetained<CVMetalTexture>, Retained<CommandBuffer>)>,
    name: String,
}

impl MetalPresenter {
    /// Metal on the system's GPU, its layer in the window's view. An error where there is no Metal device or the
    /// shader does not build.
    pub(super) fn new(native: &Arc<MainThreadBound<Native>>) -> Result<MetalPresenter> {
        let device =
            MTLCreateSystemDefaultDevice().ok_or_else(|| Error::from("no Metal device"))?;
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| Error::from("no command queue"))?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|error| {
                Error::from(format!("the shader: {}", error.localizedDescription()))
            })?;
        let function = |name: &str| {
            library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or_else(|| Error::from(format!("the shader has no {name}")))
        };
        let (vertex, fragment) = (function("queqiao_vertex")?, function("queqiao_fragment")?);
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        // SAFETY: index 0 is the descriptor's first colour attachment, which always exists.
        unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }
            .setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .map_err(|error| {
                Error::from(format!("the pipeline: {}", error.localizedDescription()))
            })?;
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        layer.setMaximumDrawableCount(3);
        layer.setDisplaySyncEnabled(true);
        // The layer's place: the window's view, as its own layer (layer-hosting). Core Animation's layers may be
        // handed between threads; Metal's layer is drawn from the session's.
        struct SendLayer(Retained<CAMetalLayer>);
        // SAFETY: see above; the main thread only sets it as the view's layer.
        unsafe impl Send for SendLayer {}
        let view_layer = SendLayer(layer.clone());
        let view_native = native.clone();
        on_main_sync(move |mtm| {
            let view_layer = view_layer;
            let view = view_native.get(mtm).view();
            view_layer.0.setContentsScale(
                view.window()
                    .map_or(1.0, |window| window.backingScaleFactor()),
            );
            view.setLayer(Some(&view_layer.0));
            view.setWantsLayer(true);
        })?;
        let storage = if device.hasUnifiedMemory() {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Managed
        };
        let name = format!("Metal on {} (BT.709 shader, display sync)", device.name());
        Ok(MetalPresenter {
            native: native.clone(),
            device,
            queue,
            pipeline,
            layer,
            slots: (0..3)
                .map(|_| Slot {
                    planes: Vec::new(),
                    made_for: None,
                    in_use: None,
                })
                .collect(),
            next: 0,
            storage,
            cache: None,
            held: Vec::new(),
            name,
        })
    }

    pub(super) fn description(&self) -> String {
        self.name.clone()
    }

    /// The window's handle, for the CPU presenter taking over.
    pub(super) fn native(&self) -> Arc<MainThreadBound<Native>> {
        self.native.clone()
    }

    /// Draws a picture in memory of `size` into the window's drawing area `area` (pixels).
    pub(super) fn show(
        &mut self,
        picture: &Picture,
        layout: Layout,
        size: (u32, u32),
        area: (u32, u32),
    ) -> Result<()> {
        let (width, height) = (size.0 as usize, size.1 as usize);
        let index = self.next;
        self.next = (self.next + 1) % self.slots.len();
        // The GPU done with this set before it is written again.
        if let Some(buffer) = self.slots[index].in_use.take() {
            buffer.waitUntilCompleted();
        }
        if self.slots[index].made_for != Some((layout, width, height)) {
            let planes = plane_formats(layout, width, height)
                .ok_or_else(|| Error::from(format!("{layout:?} is not drawn by Metal")))?;
            let mut textures = Vec::new();
            for (format, plane_width, plane_height) in planes {
                textures.push(self.texture(format, plane_width, plane_height)?);
            }
            self.slots[index].planes = textures;
            self.slots[index].made_for = Some((layout, width, height));
        }
        // Each plane's rows from the picture: 4:2:0's colour plane after the luma rows, 4:4:4's planes one after the
        // other, each `rows` rows.
        let plane_bytes = picture.pitch * picture.rows;
        for (plane, texture) in self.slots[index].planes.iter().enumerate() {
            let start = plane * plane_bytes;
            let (plane_width, plane_height) = (texture.width(), texture.height());
            let end = start
                + picture.pitch * (plane_height.max(1) - 1)
                + plane_width * bytes_per_texel(layout, plane);
            let bytes = picture
                .data
                .get(start..end)
                .ok_or_else(|| Error::from("a picture shorter than its planes"))?;
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: plane_width,
                    height: plane_height,
                    depth: 1,
                },
            };
            // SAFETY: `bytes` holds the region's rows `pitch` apart (checked above), and no drawing reads the
            // texture now (waited for above).
            unsafe {
                texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    region,
                    0,
                    NonNull::new_unchecked(bytes.as_ptr() as *mut c_void),
                    picture.pitch,
                );
            }
        }
        // The textures held while drawing (the drawing needs the presenter itself).
        let held: Vec<Retained<Texture>> = self.slots[index].planes.clone();
        let planes: Vec<&Texture> = held.iter().map(|t| &**t).collect();
        let scale = match layout {
            Layout::P010 | Layout::Yuv444P16 => 65535.0 / 256.0,
            _ => 255.0,
        };
        let buffer = self.draw(&planes, scale, size, area)?;
        self.slots[index].in_use = buffer;
        Ok(())
    }

    /// Draws a decoder's CVPixelBuffer (NV12 or P010, video or full range) without copying it.
    pub(super) fn show_pixel_buffer(
        &mut self,
        buffer: &CVPixelBuffer,
        size: (u32, u32),
        area: (u32, u32),
    ) -> Result<()> {
        let format = CVPixelBufferGetPixelFormatType(buffer);
        #[allow(non_upper_case_globals)]
        let (luma, chroma, scale) = match format {
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
            | kCVPixelFormatType_420YpCbCr8BiPlanarFullRange => {
                (MTLPixelFormat::R8Unorm, MTLPixelFormat::RG8Unorm, 255.0)
            }
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
            | kCVPixelFormatType_420YpCbCr10BiPlanarFullRange => (
                MTLPixelFormat::R16Unorm,
                MTLPixelFormat::RG16Unorm,
                65535.0 / 256.0,
            ),
            _ => return Err(Error::from("a pixel buffer that is not NV12 or P010")),
        };
        if CVPixelBufferGetPlaneCount(buffer) != 2 {
            return Err(Error::from("a pixel buffer without two planes"));
        }
        if self.cache.is_none() {
            let mut cache: *mut CVMetalTextureCache = std::ptr::null_mut();
            // SAFETY: a new cache for this device; `cache` receives it (owned: released with the CFRetained).
            let status = unsafe {
                CVMetalTextureCache::create(
                    None,
                    None,
                    &self.device,
                    None,
                    NonNull::from(&mut cache),
                )
            };
            let cache = NonNull::new(cache)
                .filter(|_| status == 0)
                .ok_or_else(|| Error::from(format!("no Metal texture cache ({status})")))?;
            // SAFETY: made above with a +1 retain count.
            self.cache = Some(unsafe { CFRetained::from_raw(cache) });
        }
        let cache = self.cache.clone().expect("made above");
        let plane = |index: usize, format: MTLPixelFormat| -> Result<CFRetained<CVMetalTexture>> {
            let width = CVPixelBufferGetWidthOfPlane(buffer, index);
            let height = CVPixelBufferGetHeightOfPlane(buffer, index);
            let mut texture: *mut CVMetalTexture = std::ptr::null_mut();
            // SAFETY: the plane exists (two planes checked); `texture` receives a +1 reference.
            let status = unsafe {
                CVMetalTextureCache::create_texture_from_image(
                    None,
                    &cache,
                    buffer,
                    None,
                    format,
                    width,
                    height,
                    index,
                    NonNull::from(&mut texture),
                )
            };
            let texture = NonNull::new(texture)
                .filter(|_| status == 0)
                .ok_or_else(|| Error::from(format!("plane {index} not mapped ({status})")))?;
            // SAFETY: made above with a +1 retain count.
            Ok(unsafe { CFRetained::from_raw(texture) })
        };
        let mapped = [plane(0, luma)?, plane(1, chroma)?];
        let textures: Vec<Retained<Texture>> = mapped
            .iter()
            .map(|texture| {
                CVMetalTextureGetTexture(texture)
                    .ok_or_else(|| Error::from("no texture of a plane"))
            })
            .collect::<Result<_>>()?;
        let planes: Vec<&Texture> = textures.iter().map(|t| &**t).collect();
        let drawn = self.draw(&planes, scale, size, area)?;
        // The buffer's textures held until the GPU has read them; earlier ones let go once done.
        self.held.retain(|(_, buffer)| {
            !matches!(
                buffer.status(),
                objc2_metal::MTLCommandBufferStatus::Completed
                    | objc2_metal::MTLCommandBufferStatus::Error
            )
        });
        if let Some(drawn) = drawn {
            for texture in mapped {
                self.held.push((texture, drawn.clone()));
            }
        }
        Ok(())
    }

    fn texture(
        &self,
        format: MTLPixelFormat,
        width: usize,
        height: usize,
    ) -> Result<Retained<Texture>> {
        // SAFETY: a plain 2D texture's description.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format,
                width.max(1),
                height.max(1),
                false,
            )
        };
        descriptor.setUsage(MTLTextureUsage::ShaderRead);
        descriptor.setStorageMode(self.storage);
        self.device
            .newTextureWithDescriptor(&descriptor)
            .ok_or_else(|| Error::from(format!("no {width}x{height} texture")))
    }

    /// Draws `planes` into the next drawable at the picture's place in `area`; the command buffer (None when the
    /// window has no drawable now: the picture is skipped).
    fn draw(
        &mut self,
        planes: &[&Texture],
        scale: f32,
        size: (u32, u32),
        area: (u32, u32),
    ) -> Result<Option<Retained<CommandBuffer>>> {
        let area = (area.0.max(1), area.1.max(1));
        let drawable_size = CGSize::new(f64::from(area.0), f64::from(area.1));
        if self.layer.drawableSize() != drawable_size {
            self.layer.setDrawableSize(drawable_size);
        }
        let Some(drawable) = self.layer.nextDrawable() else {
            return Ok(None);
        };
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: index 0 is the pass's first colour attachment, which always exists.
        let target = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        target.setTexture(Some(&drawable.texture()));
        target.setLoadAction(MTLLoadAction::Clear);
        target.setStoreAction(MTLStoreAction::Store);
        target.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        });
        let buffer = self
            .queue
            .commandBuffer()
            .ok_or_else(|| Error::from("no command buffer"))?;
        let encoder = buffer
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or_else(|| Error::from("no render encoder"))?;
        let place = crate::desktop::fit(size, area);
        encoder.setRenderPipelineState(&self.pipeline);
        encoder.setViewport(MTLViewport {
            originX: f64::from(place.left),
            originY: f64::from(place.top),
            width: f64::from(place.right - place.left),
            height: f64::from(place.bottom - place.top),
            znear: 0.0,
            zfar: 1.0,
        });
        let params = Params {
            scale,
            planes: if planes.len() == 2 { 2 } else { 3 },
        };
        // SAFETY: the textures and parameters match the shader's arguments; the third texture is the second again
        // for two planes (every argument bound).
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(planes[0]), 0);
            encoder.setFragmentTexture_atIndex(Some(planes[1]), 1);
            encoder.setFragmentTexture_atIndex(Some(planes[planes.len() - 1]), 2);
            encoder.setFragmentBytes_length_atIndex(
                NonNull::from(&params).cast(),
                std::mem::size_of::<Params>(),
                0,
            );
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        let drawable: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
        buffer.presentDrawable(drawable);
        buffer.commit();
        Ok(Some(buffer))
    }
}

/// The textures of a picture of `layout`: each plane's format and size.
fn plane_formats(
    layout: Layout,
    width: usize,
    height: usize,
) -> Option<Vec<(MTLPixelFormat, usize, usize)>> {
    let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
    Some(match layout {
        Layout::Nv12 => vec![
            (MTLPixelFormat::R8Unorm, width, height),
            (MTLPixelFormat::RG8Unorm, half_width, half_height),
        ],
        Layout::P010 => vec![
            (MTLPixelFormat::R16Unorm, width, height),
            (MTLPixelFormat::RG16Unorm, half_width, half_height),
        ],
        Layout::Yuv444 => vec![(MTLPixelFormat::R8Unorm, width, height); 3],
        Layout::Yuv444P16 => vec![(MTLPixelFormat::R16Unorm, width, height); 3],
        Layout::Ayuv | Layout::Y410 | Layout::Bgra => return None,
    })
}

/// The bytes of one texel of `plane` in `layout`.
fn bytes_per_texel(layout: Layout, plane: usize) -> usize {
    match (layout, plane) {
        (Layout::Nv12, 0) | (Layout::Yuv444, _) => 1,
        (Layout::Nv12, _) | (Layout::P010, 0) | (Layout::Yuv444P16, _) => 2,
        (Layout::P010, _) => 4,
        _ => 4,
    }
}
