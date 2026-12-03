//! Pictures on the GPU (docs/LINUX.md), for the capture on Wayland where the encoder is NVIDIA's (NVENC on CUDA): the
//! desktop hands each picture over as a DMA-BUF (pipewire.rs), which is imported through EGL and drawn into a texture
//! of the capture's own ([`GpuImage`], the frame kept for the encoder), as Windows copies a duplicated frame into a
//! texture of its own. For the encoder it is drawn again, into the encoder's input ([`GpuPlanes`]): NV12 at the encode
//! size (BT.709 limited range, scaled bilinear: what cpu_convert.rs computes on the CPU, same taps and coefficients),
//! or the screen's pixels as they are (4:4:4); for 10-bit encoding P010 (NV12 in 10 bits) or the pixels widened to
//! R10G10B10A2 words, drawn as integers with cpu_convert.rs's formulas. CUDA copies those to NVENC; the pictures never
//! pass through memory. Where an encoder on the CPU needs the pixels, and for snapshots, they are read back.
//!
//! The GPU is NVIDIA's EGL device that names its CUDA device (EGL_NV_device_cuda): the encoder opens CUDA on that one,
//! so the copies stay on one GPU. One context serves the process (an EGL display is one per device, and terminating it
//! would end every context on it); it is current only while in use ([`Gpu::with_current`]), so any thread may use it,
//! one at a time. Textures here hold B, G, R, A: red holds the blue, as the bytes lie in memory (BgraImage) and as
//! NVENC takes the screen's pixels.

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::BgraImage;
use crate::kms_egl::{
    EGL_CONTEXT_CLIENT_VERSION, EGL_DRM_DEVICE_FILE_EXT, EGL_EXTENSIONS, EGL_HEIGHT,
    EGL_LINUX_DMA_BUF_EXT, EGL_LINUX_DRM_FOURCC_EXT, EGL_NONE, EGL_OPENGL_ES_API,
    EGL_PLATFORM_DEVICE_EXT, EGL_WIDTH, FRAGMENT_BODY, GL_CLAMP_TO_EDGE, GL_COLOR_ATTACHMENT0,
    GL_COMPILE_STATUS, GL_FLOAT, GL_FRAGMENT_SHADER, GL_FRAMEBUFFER, GL_FRAMEBUFFER_COMPLETE,
    GL_LINK_STATUS, GL_NEAREST, GL_PACK_ALIGNMENT, GL_RGBA, GL_TEXTURE_2D, GL_TEXTURE_EXTERNAL_OES,
    GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T,
    GL_TEXTURE0, GL_TRIANGLE_STRIP, GL_UNSIGNED_BYTE, GL_VERTEX_SHADER, PLANE_ATTRIBUTES, VERTEX,
    functions, open, symbol,
};

type Display = *mut c_void;
type Context = *mut c_void;
type Image = *mut c_void;
type Device = *mut c_void;

const EGL_CUDA_DEVICE_NV: i32 = 0x323A;
const GL_LINEAR: i32 = 0x2601;
const GL_RGBA8: i32 = 0x8058;
const GL_R8: i32 = 0x8229;
const GL_RED: u32 = 0x1903;
const GL_RG8: i32 = 0x822B;
const GL_RG: u32 = 0x8227;
/// Textures of unsigned integers (10-bit input): one 16-bit value, two, one 32-bit word a pixel.
const GL_R16UI: i32 = 0x8234;
const GL_RG16UI: i32 = 0x823A;
const GL_R32UI: i32 = 0x8236;
const GL_RED_INTEGER: u32 = 0x8D94;
const GL_RG_INTEGER: u32 = 0x8228;
const GL_UNSIGNED_SHORT: u32 = 0x1403;
const GL_UNSIGNED_INT: u32 = 0x1405;

const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

/// DRM's names of the pictures' formats (drm_fourcc.h), by their bytes in memory: B, G, R, X / B, G, R, A / R, G, B, X /
/// R, G, B, A.
pub(crate) const DRM_FORMAT_XRGB8888: u32 = fourcc(b"XR24");
pub(crate) const DRM_FORMAT_ARGB8888: u32 = fourcc(b"AR24");
pub(crate) const DRM_FORMAT_XBGR8888: u32 = fourcc(b"XB24");
pub(crate) const DRM_FORMAT_ABGR8888: u32 = fourcc(b"AB24");

functions!(Egl {
    eglGetProcAddress: fn(*const c_char) -> *mut c_void;
    eglInitialize: fn(Display, *mut i32, *mut i32) -> u32;
    eglTerminate: fn(Display) -> u32;
    eglBindAPI: fn(u32) -> u32;
    eglCreateContext: fn(Display, *mut c_void, Context, *const i32) -> Context;
    eglDestroyContext: fn(Display, Context) -> u32;
    eglMakeCurrent: fn(Display, *mut c_void, *mut c_void, Context) -> u32;
    eglGetError: fn() -> i32;
    eglQueryString: fn(Display, i32) -> *const c_char;
});

functions!(EglExtensions {
    eglGetPlatformDisplayEXT: fn(u32, *mut c_void, *const i32) -> Display;
    eglCreateImageKHR: fn(Display, Context, u32, *mut c_void, *const i32) -> Image;
    eglDestroyImageKHR: fn(Display, Image) -> u32;
    glEGLImageTargetTexture2DOES: fn(u32, Image);
    eglQueryDevicesEXT: fn(i32, *mut Device, *mut i32) -> u32;
    eglQueryDeviceStringEXT: fn(Device, i32) -> *const c_char;
    eglQueryDeviceAttribEXT: fn(Device, i32, *mut isize) -> u32;
    eglQueryDmaBufModifiersEXT: fn(Display, i32, i32, *mut u64, *mut u32, *mut i32) -> u32;
});

functions!(Gl {
    glGetError: fn() -> u32;
    glGenTextures: fn(i32, *mut u32);
    glDeleteTextures: fn(i32, *const u32);
    glBindTexture: fn(u32, u32);
    glTexParameteri: fn(u32, u32, i32);
    glTexImage2D: fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    glActiveTexture: fn(u32);
    glGenFramebuffers: fn(i32, *mut u32);
    glBindFramebuffer: fn(u32, u32);
    glFramebufferTexture2D: fn(u32, u32, u32, u32, i32);
    glCheckFramebufferStatus: fn(u32) -> u32;
    glViewport: fn(i32, i32, i32, i32);
    glCreateShader: fn(u32) -> u32;
    glShaderSource: fn(u32, i32, *const *const c_char, *const i32);
    glCompileShader: fn(u32);
    glGetShaderiv: fn(u32, u32, *mut i32);
    glDeleteShader: fn(u32);
    glCreateProgram: fn() -> u32;
    glAttachShader: fn(u32, u32);
    glBindAttribLocation: fn(u32, u32, *const c_char);
    glLinkProgram: fn(u32);
    glGetProgramiv: fn(u32, u32, *mut i32);
    glUseProgram: fn(u32);
    glGetUniformLocation: fn(u32, *const c_char) -> i32;
    glUniform1i: fn(i32, i32);
    glUniform2f: fn(i32, f32, f32);
    glVertexAttribPointer: fn(u32, i32, u32, u8, i32, *const c_void);
    glEnableVertexAttribArray: fn(u32);
    glDrawArrays: fn(u32, i32, i32);
    glReadPixels: fn(i32, i32, i32, i32, u32, u32, *mut c_void);
    glPixelStorei: fn(u32, i32);
    glFinish: fn();
});

/// The shaders' precision: high, which OpenGL ES 3 always has in fragment shaders. Not kms_egl.rs's choice by
/// GL_FRAGMENT_PRECISION_HIGH: NVIDIA's driver leaves that undefined for these GLSL ES 1.00 shaders, and at medium
/// precision (16 bits) the chroma's sample places, worked out in the shader, were up to a texel off at 1920 pixels
/// wide: its U and V came out blurred (an RTX 5090, 2026-12-03).
const HIGH: &str = "precision highp float;\n";
/// A picture's texture drawn as it is (ours: already B, G, R, A).
const COPY: &str = "varying vec2 uv;\nuniform sampler2D picture;\nvoid main() {\n    gl_FragColor = texture2D(picture, uv);\n}\n";
/// BT.709 luma in limited range from our B, G, R texture, as cpu_convert.rs's to_luma: 16 + (47 R + 157 G + 16 B) / 256.
const LUMA: &str = "varying vec2 uv;\nuniform sampler2D picture;\nvoid main() {\n    vec3 bgr = texture2D(picture, uv).rgb;\n    gl_FragColor = vec4(dot(bgr, vec3(16.0, 157.0, 47.0) / 256.0) + 16.0 / 255.0, 0.0, 0.0, 1.0);\n}\n";
/// BT.709 chroma in limited range of the four luma samples a chroma sample covers (half a luma pixel of the encoded
/// picture away each way), averaged, as cpu_convert.rs's to_chroma: U, V around 128.
const CHROMA: &str = "varying vec2 uv;\nuniform sampler2D picture;\nuniform vec2 half_pixel;\nvoid main() {\n    vec3 bgr = (texture2D(picture, uv - half_pixel).rgb + texture2D(picture, uv + vec2(half_pixel.x, -half_pixel.y)).rgb\n        + texture2D(picture, uv + vec2(-half_pixel.x, half_pixel.y)).rgb + texture2D(picture, uv + half_pixel).rgb) * 0.25;\n    float u = dot(bgr, vec3(112.0, -86.0, -26.0) / 256.0) + 128.0 / 255.0;\n    float v = dot(bgr, vec3(-10.0, -102.0, 112.0) / 256.0) + 128.0 / 255.0;\n    gl_FragColor = vec4(u, v, 0.0, 1.0);\n}\n";

/// The 10-bit input is drawn as integers, which takes GLSL ES 3.00 (a program's two shaders are of one version): this
/// vertex shader is kms_egl.rs's VERTEX in it.
const VERTEX_300: &str = "#version 300 es\nin vec2 position;\nout vec2 uv;\nvoid main() {\n    uv = position * 0.5 + 0.5;\n    gl_Position = vec4(position, 0.0, 1.0);\n}\n";
/// The start of the 10-bit fragment shaders: `rgb(at)`, the picture's R, G, B there as 0 to 255 (bilinear between
/// pixels, rounded: cpu_convert.rs's samples are integers too; a high-precision sampler, so the rounding is exact).
const INTEGER_HEAD: &str = "#version 300 es\nprecision highp float;\nprecision highp int;\nin vec2 uv;\nuniform highp sampler2D picture;\nvec3 rgb(vec2 at) {\n    return floor(texture(picture, at).bgr * 255.0 + 0.5);\n}\n";
/// The pixels widened to 10 bits a colour as cpu_convert.rs's bgra_to_rgb10 (v << 2 | v >> 6), in one R10G10B10A2 word,
/// red in the lowest bits (NVENC's ABGR10).
const RGB10: &str = "layout(location = 0) out highp uint word;\nuint widen(float value) {\n    uint v = uint(value);\n    return v << 2u | v >> 6u;\n}\nvoid main() {\n    vec3 c = rgb(uv);\n    word = widen(c.r) | widen(c.g) << 10u | widen(c.b) << 20u | 3u << 30u;\n}\n";
/// BT.709 luma in limited range in 10 bits as cpu_convert.rs's to_luma10, in the top 10 bits of 16 (P010).
const LUMA10: &str = "layout(location = 0) out highp uint luma;\nvoid main() {\n    vec3 c = rgb(uv);\n    luma = uint(floor((187.0 * c.r + 629.0 * c.g + 63.0 * c.b + 128.0) / 256.0) + 64.0) << 6u;\n}\n";
/// BT.709 chroma in limited range in 10 bits of the four luma samples a chroma sample covers, averaged, as
/// cpu_convert.rs's to_chroma10, in the top 10 bits of 16 (P010's U, V).
const CHROMA10: &str = "uniform vec2 half_pixel;\nlayout(location = 0) out highp uvec2 chroma;\nvoid main() {\n    vec3 sum = rgb(uv - half_pixel) + rgb(uv + vec2(half_pixel.x, -half_pixel.y)) + rgb(uv + vec2(-half_pixel.x, half_pixel.y))\n        + rgb(uv + half_pixel);\n    vec3 c = floor((sum + 2.0) / 4.0);\n    float u = clamp(floor((-103.0 * c.r - 347.0 * c.g + 450.0 * c.b + 128.0) / 256.0) + 512.0, 64.0, 960.0);\n    float v = clamp(floor((450.0 * c.r - 409.0 * c.g - 41.0 * c.b + 128.0) / 256.0) + 512.0, 64.0, 960.0);\n    chroma = uvec2(uint(u) << 6u, uint(v) << 6u);\n}\n";

/// A picture as DMA-BUFs: its planes (descriptors of its own), size, DRM format and layout (modifier).
pub(crate) struct DmaBuf {
    pub planes: Vec<DmaPlane>,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
}

pub(crate) struct DmaPlane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

impl DmaBuf {
    /// The same planes on descriptors of the copy's own.
    pub(crate) fn try_clone(&self) -> Result<DmaBuf, String> {
        let planes = self
            .planes
            .iter()
            .map(|plane| {
                Ok(DmaPlane {
                    fd: plane
                        .fd
                        .try_clone()
                        .map_err(|error| format!("a DMA-BUF descriptor: {error}"))?,
                    offset: plane.offset,
                    stride: plane.stride,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(DmaBuf {
            planes,
            width: self.width,
            height: self.height,
            fourcc: self.fourcc,
            modifier: self.modifier,
        })
    }
}

/// A frame whose picture is a DMA-BUF (the capture's [`crate::Frame`]), with the GPU that imports it and the
/// stream's flag to set when that fails (the capture then goes back to memory).
pub(crate) struct GpuFrame {
    pub gpu: Arc<Gpu>,
    pub picture: DmaBuf,
    pub failed: Arc<AtomicBool>,
}

/// The picture to encode next (the agent's latest): in memory, or on the GPU.
pub enum Picture {
    Memory(BgraImage),
    Gpu(GpuImage),
}

/// A picture to encode, borrowed: `ScreenEncoder::encode` takes a `&BgraImage` or a `&Picture`.
pub enum PictureRef<'a> {
    Memory(&'a BgraImage),
    Gpu(&'a GpuImage),
}

impl<'a> From<&'a BgraImage> for PictureRef<'a> {
    fn from(image: &'a BgraImage) -> Self {
        PictureRef::Memory(image)
    }
}

impl<'a> From<&'a Picture> for PictureRef<'a> {
    fn from(picture: &'a Picture) -> Self {
        match picture {
            Picture::Memory(image) => PictureRef::Memory(image),
            Picture::Gpu(image) => PictureRef::Gpu(image),
        }
    }
}

/// A picture kept on the GPU: a texture of `Gpu`'s, B, G, R, A.
pub struct GpuImage {
    gpu: Arc<Gpu>,
    texture: u32,
    width: u32,
    height: u32,
}

impl GpuImage {
    pub fn gpu(&self) -> &Arc<Gpu> {
        &self.gpu
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Its pixels in memory.
    pub fn read(&self) -> Result<BgraImage, String> {
        self.gpu.read(self)
    }
}

impl Drop for GpuImage {
    fn drop(&mut self) {
        self.gpu.discard(&[self.texture]);
    }
}

/// The layouts of an encoder's input drawn on the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneLayout {
    /// Y (one byte a pixel), then U and V interleaved at half the size each way (two bytes).
    Nv12,
    /// The picture as it is: B, G, R, A (four bytes).
    Bgra,
    /// As NV12 in 16-bit samples, the 10 bits at the top (two bytes; U and V: four).
    P010,
    /// The picture widened to 10 bits a colour: R10G10B10A2 words, red in the lowest bits (four bytes).
    Rgb10,
}

/// One plane of an encoder's input: a texture of `width` x `height` pixels of `bytes_per_pixel` bytes.
#[derive(Clone, Copy, Debug)]
pub struct GpuPlane {
    pub texture: u32,
    pub width: u32,
    pub height: u32,
    pub bytes_per_pixel: usize,
}

/// An encoder's input on the GPU: its planes' textures (the encoder registers them with CUDA).
pub struct GpuPlanes {
    gpu: Arc<Gpu>,
    layout: PlaneLayout,
    planes: Vec<GpuPlane>,
}

impl GpuPlanes {
    pub fn planes(&self) -> &[GpuPlane] {
        &self.planes
    }

    pub fn gpu(&self) -> &Arc<Gpu> {
        &self.gpu
    }

    /// Whether these are textures of `gpu`.
    pub fn is_on(&self, gpu: &Arc<Gpu>) -> bool {
        Arc::ptr_eq(&self.gpu, gpu)
    }
}

impl Drop for GpuPlanes {
    fn drop(&mut self) {
        let textures: Vec<u32> = self.planes.iter().map(|plane| plane.texture).collect();
        self.gpu.discard(&textures);
    }
}

/// The GPU's context (see the module's text). Used only under its lock, current only while in use.
pub struct Gpu {
    state: Mutex<State>,
    /// Textures let go of while the context was not current: deleted at its next use.
    discarded: Mutex<Vec<u32>>,
    cuda_device: i32,
    description: String,
    /// Tests (`capture:dmabuf-fails`): every picture fails, as where the GPU cannot import the desktop's.
    fails: bool,
}

struct State {
    egl: Egl,
    extensions: EglExtensions,
    gl: Gl,
    display: Display,
    context: Context,
    /// The DMA-BUF drawn as it is (B, G, R, A), from a plain texture and from an external one (0: none).
    import: [u32; 2],
    copy: u32,
    luma: u32,
    chroma: u32,
    /// The 10-bit input's programs (0: they did not compile; that input is then made on the CPU).
    rgb10: u32,
    luma10: u32,
    chroma10: u32,
    framebuffer: u32,
}

// EGL and GL are used only under the lock, with the context made current on the calling thread and let go after.
unsafe impl Send for State {}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            (self.egl.eglMakeCurrent)(
                self.display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            (self.egl.eglDestroyContext)(self.display, self.context);
            (self.egl.eglTerminate)(self.display);
        }
    }
}

impl std::fmt::Debug for Gpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gpu({})", self.description)
    }
}

/// The process's one context, while something uses it.
static SHARED: Mutex<Weak<Gpu>> = Mutex::new(Weak::new());

/// Set once taking pictures on the GPU failed in this process: later captures take them in memory.
static FAILED: AtomicBool = AtomicBool::new(false);
/// Why it failed first.
static FAILURE: Mutex<Option<String>> = Mutex::new(None);

/// Whether taking pictures on the GPU failed in this process (see [`fail`]).
pub(crate) fn failed() -> bool {
    FAILED.load(Ordering::Relaxed)
}

/// Taking pictures on the GPU failed (`why`, kept where it is the first): none of this process's captures takes them
/// there again.
pub(crate) fn fail(why: &str) {
    if let Ok(mut failure) = FAILURE.lock() {
        failure.get_or_insert_with(|| why.to_string());
    }
    FAILED.store(true, Ordering::Relaxed);
}

/// Why taking pictures on the GPU failed in this process, where it did (the pictures come in memory since).
pub fn gpu_failure() -> Option<String> {
    FAILURE.lock().ok().and_then(|failure| failure.clone())
}

impl Gpu {
    /// The process's context on NVIDIA's GPU, opened if none is.
    pub(crate) fn shared() -> Result<Arc<Gpu>, String> {
        let mut shared = SHARED
            .lock()
            .map_err(|_| "the GPU's lock is poisoned".to_string())?;
        if let Some(gpu) = shared.upgrade() {
            return Ok(gpu);
        }
        let gpu = Arc::new(Gpu::open()?);
        *shared = Arc::downgrade(&gpu);
        Ok(gpu)
    }

    /// The CUDA device of this GPU (its ordinal), for the encoder.
    pub fn cuda_device(&self) -> i32 {
        self.cuda_device
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    fn open() -> Result<Gpu, String> {
        let egl_library = open(c"libEGL.so.1")?;
        let gl_library = open(c"libGLESv2.so.2")?;
        let egl = Egl::load(&|name| symbol(egl_library, name))?;
        let proc_address = |name: &str| {
            let Ok(c_name) = CString::new(name) else {
                return std::ptr::null_mut();
            };
            unsafe { (egl.eglGetProcAddress)(c_name.as_ptr()) }
        };
        let extensions = EglExtensions::load(&proc_address)?;
        let (device, cuda_device, card) = nvidia_device(&extensions)?;
        let display = unsafe {
            (extensions.eglGetPlatformDisplayEXT)(
                EGL_PLATFORM_DEVICE_EXT,
                device,
                [EGL_NONE].as_ptr(),
            )
        };
        if display.is_null() {
            return Err(format!("no EGL display for {card}"));
        }
        let (mut major, mut minor) = (0, 0);
        if unsafe { (egl.eglInitialize)(display, &mut major, &mut minor) } == 0 {
            return Err(format!("eglInitialize on {card}: {:#x}", unsafe {
                (egl.eglGetError)()
            }));
        }
        let names =
            text(unsafe { (egl.eglQueryString)(display, EGL_EXTENSIONS) }).unwrap_or_default();
        for needed in [
            "EGL_EXT_image_dma_buf_import",
            "EGL_EXT_image_dma_buf_import_modifiers",
            "EGL_KHR_surfaceless_context",
        ] {
            if !names.split(' ').any(|name| name == needed) {
                unsafe { (egl.eglTerminate)(display) };
                return Err(format!("{card}: no {needed}"));
            }
        }
        unsafe { (egl.eglBindAPI)(EGL_OPENGL_ES_API) };
        // OpenGL ES 3: textures of one and two bytes a pixel (NV12's planes) can be drawn into.
        let attributes = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
        let context = unsafe {
            (egl.eglCreateContext)(
                display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                attributes.as_ptr(),
            )
        };
        if context.is_null() {
            let error = unsafe { (egl.eglGetError)() };
            unsafe { (egl.eglTerminate)(display) };
            return Err(format!("{card}: no OpenGL ES 3 context ({error:#x})"));
        }
        if unsafe {
            (egl.eglMakeCurrent)(display, std::ptr::null_mut(), std::ptr::null_mut(), context)
        } == 0
        {
            let error = unsafe { (egl.eglGetError)() };
            unsafe {
                (egl.eglDestroyContext)(display, context);
                (egl.eglTerminate)(display);
            }
            return Err(format!(
                "{card}: the context cannot be made current ({error:#x})"
            ));
        }
        let gl = match Gl::load(&|name| {
            let found = symbol(gl_library, name);
            if found.is_null() {
                proc_address(name)
            } else {
                found
            }
        }) {
            Ok(gl) => gl,
            Err(error) => {
                unsafe {
                    (egl.eglMakeCurrent)(
                        display,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    (egl.eglDestroyContext)(display, context);
                    (egl.eglTerminate)(display);
                }
                return Err(error);
            }
        };
        // From here the state lets go of the context (and the display) when dropped, failed or not.
        let mut state = State {
            egl,
            extensions,
            gl,
            display,
            context,
            import: [0; 2],
            copy: 0,
            luma: 0,
            chroma: 0,
            rgb10: 0,
            luma10: 0,
            chroma10: 0,
            framebuffer: 0,
        };
        state.import[0] = state.program(&format!(
            "{HIGH}uniform sampler2D picture;\n{FRAGMENT_BODY}"
        ))?;
        // External textures need an extension; without it only the layouts a plain texture takes are offered.
        state.import[1] = state
            .program(&format!(
                "#extension GL_OES_EGL_image_external : require\n{HIGH}uniform samplerExternalOES picture;\n{FRAGMENT_BODY}"
            ))
            .unwrap_or(0);
        state.copy = state.program(&format!("{HIGH}{COPY}"))?;
        state.luma = state.program(&format!("{HIGH}{LUMA}"))?;
        state.chroma = state.program(&format!("{HIGH}{CHROMA}"))?;
        let integer = |body: &str| {
            state
                .link(VERTEX_300, &format!("{INTEGER_HEAD}{body}"))
                .unwrap_or(0)
        };
        let (rgb10, luma10, chroma10) = (integer(RGB10), integer(LUMA10), integer(CHROMA10));
        (state.rgb10, state.luma10, state.chroma10) = (rgb10, luma10, chroma10);
        unsafe { (state.gl.glGenFramebuffers)(1, &mut state.framebuffer) };
        unsafe {
            (state.egl.eglMakeCurrent)(
                display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        Ok(Gpu {
            state: Mutex::new(state),
            discarded: Mutex::new(Vec::new()),
            cuda_device,
            description: format!("{card} (CUDA {cuda_device}, EGL {major}.{minor})"),
            fails: queqiao_core::forced("capture").as_deref() == Some("dmabuf-fails"),
        })
    }

    /// Runs `work` with the context current on this thread (under the lock), as CUDA needs it to register or map the
    /// textures of [`GpuPlanes`].
    pub fn with_current<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.current(|_| work())
    }

    fn current<T>(&self, work: impl FnOnce(&mut State) -> Result<T, String>) -> Result<T, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "the GPU's lock is poisoned".to_string())?;
        let made = unsafe {
            (state.egl.eglMakeCurrent)(
                state.display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                state.context,
            )
        };
        if made == 0 {
            return Err(format!(
                "the GPU's context cannot be made current ({:#x})",
                unsafe { (state.egl.eglGetError)() }
            ));
        }
        let discarded = self
            .discarded
            .lock()
            .map(|mut list| std::mem::take(&mut *list))
            .unwrap_or_default();
        if !discarded.is_empty() {
            unsafe { (state.gl.glDeleteTextures)(discarded.len() as i32, discarded.as_ptr()) };
        }
        let result = work(&mut state);
        unsafe {
            (state.egl.eglMakeCurrent)(
                state.display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        result
    }

    /// Textures no longer used: deleted when the context is next current (a drop may come while it is not, or while
    /// this thread holds the lock).
    fn discard(&self, textures: &[u32]) {
        if let Ok(mut list) = self.discarded.lock() {
            list.extend(textures.iter().filter(|&&texture| texture != 0));
        }
    }

    /// The layouts (modifiers) this GPU imports pictures of DRM format `fourcc` in.
    pub(crate) fn modifiers(&self, fourcc: u32) -> Vec<u64> {
        self.current(|state| {
            let query = state.extensions.eglQueryDmaBufModifiersEXT;
            let mut count = 0;
            if unsafe {
                query(
                    state.display,
                    fourcc as i32,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut count,
                )
            } == 0
                || count <= 0
            {
                return Ok(Vec::new());
            }
            let mut modifiers = vec![0u64; count as usize];
            let mut external = vec![0u32; count as usize];
            if unsafe {
                query(
                    state.display,
                    fourcc as i32,
                    count,
                    modifiers.as_mut_ptr(),
                    external.as_mut_ptr(),
                    &mut count,
                )
            } == 0
            {
                return Ok(Vec::new());
            }
            let external_ok = state.import[1] != 0;
            Ok(modifiers
                .into_iter()
                .zip(external)
                .take(count.max(0) as usize)
                .filter(|&(_, external)| external == 0 || external_ok)
                .map(|(modifier, _)| modifier)
                .collect())
        })
        .unwrap_or_default()
    }

    /// Draws `picture` into `into`'s texture (made, or made anew at the picture's size, where it is not one of this
    /// GPU's of that size). Done on the GPU before this returns, so the desktop may draw into the buffer again.
    pub(crate) fn keep(
        self: &Arc<Self>,
        picture: &DmaBuf,
        into: &mut Picture,
    ) -> Result<(), String> {
        if self.fails {
            return Err("the GPU's pictures fail here (capture:dmabuf-fails)".into());
        }
        let reuse = match into {
            Picture::Gpu(image) => {
                Arc::ptr_eq(&image.gpu, self)
                    && (image.width, image.height) == (picture.width, picture.height)
            }
            Picture::Memory(_) => false,
        };
        if !reuse {
            let image = self
                .current(|state| state.texture(GL_RGBA8, GL_RGBA, picture.width, picture.height))?;
            // The one replaced is let go of after the lock (its texture deleted at the next use).
            *into = Picture::Gpu(GpuImage {
                gpu: self.clone(),
                texture: image,
                width: picture.width,
                height: picture.height,
            });
        }
        let Picture::Gpu(image) = into else {
            return Err("no picture to keep the frame in".into());
        };
        self.current(|state| state.import(picture, image.texture))
    }

    /// The pixels of `image` in memory.
    fn read(&self, image: &GpuImage) -> Result<BgraImage, String> {
        self.current(|state| state.read(image.texture, image.width, image.height))
    }

    /// The pixels of a DMA-BUF picture in memory (snapshots).
    pub(crate) fn read_dmabuf(self: &Arc<Self>, picture: &DmaBuf) -> Result<BgraImage, String> {
        let mut kept = Picture::Memory(BgraImage {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        });
        self.keep(picture, &mut kept)?;
        match &kept {
            Picture::Gpu(image) => self.read(image),
            Picture::Memory(_) => Err("the picture was not kept on the GPU".into()),
        }
    }

    /// An encoder's input of `width` x `height` pixels in `layout` (NV12: even sizes).
    pub fn planes(
        self: &Arc<Self>,
        layout: PlaneLayout,
        width: u32,
        height: u32,
    ) -> Result<GpuPlanes, String> {
        let shapes: &[(i32, u32, u32, u32, usize)] = match layout {
            PlaneLayout::Nv12 => &[
                (GL_R8, GL_RED, width, height, 1),
                (GL_RG8, GL_RG, width / 2, height / 2, 2),
            ],
            PlaneLayout::Bgra => &[(GL_RGBA8, GL_RGBA, width, height, 4)],
            PlaneLayout::P010 => &[
                (GL_R16UI, GL_RED_INTEGER, width, height, 2),
                (GL_RG16UI, GL_RG_INTEGER, width / 2, height / 2, 4),
            ],
            PlaneLayout::Rgb10 => &[(GL_R32UI, GL_RED_INTEGER, width, height, 4)],
        };
        let mut planes = GpuPlanes {
            gpu: self.clone(),
            layout,
            planes: Vec::new(),
        };
        self.current(|state| {
            let drawn = match layout {
                PlaneLayout::Nv12 | PlaneLayout::Bgra => true,
                PlaneLayout::P010 => state.luma10 != 0 && state.chroma10 != 0,
                PlaneLayout::Rgb10 => state.rgb10 != 0,
            };
            if !drawn {
                return Err(format!(
                    "the GPU cannot draw {layout:?} (its shaders did not compile)"
                ));
            }
            for &(internal, format, width, height, bytes_per_pixel) in shapes {
                let texture = state.texture(internal, format, width, height)?;
                planes.planes.push(GpuPlane {
                    texture,
                    width,
                    height,
                    bytes_per_pixel,
                });
            }
            Ok(())
        })?;
        Ok(planes)
    }

    /// Draws `from` into the encoder's input `into` (scaled to its size), then runs `then` with the context still
    /// current (CUDA maps the input's textures and copies them; that waits for the drawing).
    pub fn draw<T>(
        &self,
        from: &GpuImage,
        into: &GpuPlanes,
        then: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.current(|state| {
            match (into.layout, into.planes.as_slice()) {
                (PlaneLayout::Nv12, [y, uv]) => {
                    state.draw(state.luma, GL_TEXTURE_2D, from.texture, y, None)?;
                    let half = (0.5 / y.width.max(1) as f32, 0.5 / y.height.max(1) as f32);
                    state.draw(state.chroma, GL_TEXTURE_2D, from.texture, uv, Some(half))?;
                }
                (PlaneLayout::Bgra, [picture]) => {
                    state.draw(state.copy, GL_TEXTURE_2D, from.texture, picture, None)?;
                }
                (PlaneLayout::P010, [y, uv]) => {
                    state.draw(state.luma10, GL_TEXTURE_2D, from.texture, y, None)?;
                    let half = (0.5 / y.width.max(1) as f32, 0.5 / y.height.max(1) as f32);
                    state.draw(state.chroma10, GL_TEXTURE_2D, from.texture, uv, Some(half))?;
                }
                (PlaneLayout::Rgb10, [picture]) => {
                    state.draw(state.rgb10, GL_TEXTURE_2D, from.texture, picture, None)?;
                }
                _ => return Err("the encoder's input has no planes".into()),
            }
            then()
        })
    }
}

/// A C string as text (None: a null pointer).
fn text(pointer: *const c_char) -> Option<String> {
    (!pointer.is_null()).then(|| {
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    })
}

/// NVIDIA's EGL device with a DRM card and a CUDA device: (device, CUDA ordinal, card).
fn nvidia_device(extensions: &EglExtensions) -> Result<(Device, i32, String), String> {
    let mut list = [std::ptr::null_mut(); 16];
    let mut count = 0;
    if unsafe { (extensions.eglQueryDevicesEXT)(list.len() as i32, list.as_mut_ptr(), &mut count) }
        == 0
    {
        return Err("EGL lists no GPUs".into());
    }
    for &device in &list[..count.clamp(0, 16) as usize] {
        let names = text(unsafe { (extensions.eglQueryDeviceStringEXT)(device, EGL_EXTENSIONS) })
            .unwrap_or_default();
        if !names.split(' ').any(|name| name == "EGL_NV_device_cuda") {
            continue;
        }
        // A GPU this system shows (its DRM card), as the desktop's pictures are drawn on one.
        let Some(card) = names
            .split(' ')
            .any(|name| name == "EGL_EXT_device_drm")
            .then(|| {
                text(unsafe {
                    (extensions.eglQueryDeviceStringEXT)(device, EGL_DRM_DEVICE_FILE_EXT)
                })
            })
            .flatten()
        else {
            continue;
        };
        let mut cuda = 0isize;
        if unsafe { (extensions.eglQueryDeviceAttribEXT)(device, EGL_CUDA_DEVICE_NV, &mut cuda) }
            == 0
        {
            continue;
        }
        return Ok((device, cuda as i32, card));
    }
    Err("no NVIDIA GPU with EGL and CUDA".into())
}

impl State {
    fn program(&self, fragment: &str) -> Result<u32, String> {
        self.link(VERTEX, fragment)
    }

    /// A program of `vertex` and `fragment` (shaders of one GLSL version).
    fn link(&self, vertex: &str, fragment: &str) -> Result<u32, String> {
        let gl = &self.gl;
        let shader = |kind: u32, source: &str| -> Result<u32, String> {
            let source = CString::new(source).map_err(|_| "shader text")?;
            unsafe {
                let shader = (gl.glCreateShader)(kind);
                let pointer = source.as_ptr();
                (gl.glShaderSource)(shader, 1, &pointer, std::ptr::null());
                (gl.glCompileShader)(shader);
                let mut compiled = 0;
                (gl.glGetShaderiv)(shader, GL_COMPILE_STATUS, &mut compiled);
                if compiled == 0 {
                    (gl.glDeleteShader)(shader);
                    return Err("a shader did not compile".into());
                }
                Ok(shader)
            }
        };
        let vertex = shader(GL_VERTEX_SHADER, vertex)?;
        let fragment = shader(GL_FRAGMENT_SHADER, fragment)?;
        unsafe {
            let program = (gl.glCreateProgram)();
            (gl.glAttachShader)(program, vertex);
            (gl.glAttachShader)(program, fragment);
            (gl.glBindAttribLocation)(program, 0, c"position".as_ptr());
            (gl.glLinkProgram)(program);
            (gl.glDeleteShader)(vertex);
            (gl.glDeleteShader)(fragment);
            let mut linked = 0;
            (gl.glGetProgramiv)(program, GL_LINK_STATUS, &mut linked);
            if linked == 0 {
                return Err("a program did not link".into());
            }
            Ok(program)
        }
    }

    /// A texture of `width` x `height` (`internal` and `format`: its pixels' kind), sampled bilinear at the edges' pixels
    /// (integers: nearest, as they must be).
    fn texture(&self, internal: i32, format: u32, width: u32, height: u32) -> Result<u32, String> {
        let gl = &self.gl;
        let (kind, filter) = match internal {
            GL_R16UI | GL_RG16UI => (GL_UNSIGNED_SHORT, GL_NEAREST),
            GL_R32UI => (GL_UNSIGNED_INT, GL_NEAREST),
            _ => (GL_UNSIGNED_BYTE, GL_LINEAR),
        };
        unsafe {
            while (gl.glGetError)() != 0 {}
            let mut texture = 0;
            (gl.glGenTextures)(1, &mut texture);
            (gl.glBindTexture)(GL_TEXTURE_2D, texture);
            (gl.glTexImage2D)(
                GL_TEXTURE_2D,
                0,
                internal,
                width as i32,
                height as i32,
                0,
                format,
                kind,
                std::ptr::null(),
            );
            for (name, value) in [
                (GL_TEXTURE_MIN_FILTER, filter),
                (GL_TEXTURE_MAG_FILTER, filter),
                (GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE),
                (GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE),
            ] {
                (gl.glTexParameteri)(GL_TEXTURE_2D, name, value);
            }
            match (gl.glGetError)() {
                0 => Ok(texture),
                error => {
                    (gl.glDeleteTextures)(1, &texture);
                    Err(format!(
                        "a texture of {width}x{height}: GL error {error:#x}"
                    ))
                }
            }
        }
    }

    /// Draws `source` (a texture of `target`) with `program` into `into`, all of it; `half_pixel`: the chroma
    /// program's.
    fn draw(
        &self,
        program: u32,
        target: u32,
        source: u32,
        into: &GpuPlane,
        half_pixel: Option<(f32, f32)>,
    ) -> Result<(), String> {
        let gl = &self.gl;
        unsafe {
            (gl.glBindFramebuffer)(GL_FRAMEBUFFER, self.framebuffer);
            (gl.glFramebufferTexture2D)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                into.texture,
                0,
            );
            if (gl.glCheckFramebufferStatus)(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!(
                    "the GPU cannot draw into a texture of {}x{}",
                    into.width, into.height
                ));
            }
            (gl.glViewport)(0, 0, into.width as i32, into.height as i32);
            (gl.glUseProgram)(program);
            (gl.glActiveTexture)(GL_TEXTURE0);
            (gl.glBindTexture)(target, source);
            (gl.glUniform1i)((gl.glGetUniformLocation)(program, c"picture".as_ptr()), 0);
            if let Some((x, y)) = half_pixel {
                (gl.glUniform2f)(
                    (gl.glGetUniformLocation)(program, c"half_pixel".as_ptr()),
                    x,
                    y,
                );
            }
            let corners: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
            (gl.glVertexAttribPointer)(0, 2, GL_FLOAT, 0, 0, corners.as_ptr().cast());
            (gl.glEnableVertexAttribArray)(0);
            (gl.glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
            match (gl.glGetError)() {
                0 => Ok(()),
                error => Err(format!("drawing on the GPU: GL error {error:#x}")),
            }
        }
    }

    /// Imports `picture` (an EGL image of its DMA-BUFs) and draws it into `texture` (as large as the picture).
    fn import(&self, picture: &DmaBuf, texture: u32) -> Result<(), String> {
        let gl = &self.gl;
        let mut attributes = vec![
            EGL_WIDTH,
            picture.width as i32,
            EGL_HEIGHT,
            picture.height as i32,
            EGL_LINUX_DRM_FOURCC_EXT,
            picture.fourcc as i32,
        ];
        for (plane, names) in picture.planes.iter().zip(PLANE_ATTRIBUTES) {
            attributes.extend([
                names[0],
                plane.fd.as_raw_fd(),
                names[1],
                plane.offset as i32,
                names[2],
                plane.stride as i32,
                names[3],
                picture.modifier as u32 as i32,
                names[4],
                (picture.modifier >> 32) as u32 as i32,
            ]);
        }
        attributes.push(EGL_NONE);
        let image = unsafe {
            (self.extensions.eglCreateImageKHR)(
                self.display,
                std::ptr::null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                std::ptr::null_mut(),
                attributes.as_ptr(),
            )
        };
        if image.is_null() {
            return Err(format!(
                "the GPU did not take the picture ({:#x}; modifier {:#x})",
                unsafe { (self.egl.eglGetError)() },
                picture.modifier
            ));
        }
        let result = unsafe {
            while (gl.glGetError)() != 0 {}
            // A plain texture where the layout allows, else an external one.
            let mut source = 0;
            (gl.glGenTextures)(1, &mut source);
            let mut target = GL_TEXTURE_2D;
            (gl.glActiveTexture)(GL_TEXTURE0);
            (gl.glBindTexture)(target, source);
            (self.extensions.glEGLImageTargetTexture2DOES)(target, image);
            if (gl.glGetError)() != 0 && self.import[1] != 0 {
                (gl.glDeleteTextures)(1, &source);
                (gl.glGenTextures)(1, &mut source);
                target = GL_TEXTURE_EXTERNAL_OES;
                (gl.glBindTexture)(target, source);
                (self.extensions.glEGLImageTargetTexture2DOES)(target, image);
            }
            let result = if (gl.glGetError)() != 0 {
                Err("the GPU could not make a texture of the picture".to_string())
            } else {
                for (name, value) in [
                    (GL_TEXTURE_MIN_FILTER, GL_NEAREST),
                    (GL_TEXTURE_MAG_FILTER, GL_NEAREST),
                    (GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE),
                    (GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE),
                ] {
                    (gl.glTexParameteri)(target, name, value);
                }
                let into = GpuPlane {
                    texture,
                    width: picture.width,
                    height: picture.height,
                    bytes_per_pixel: 4,
                };
                let program = self.import[usize::from(target == GL_TEXTURE_EXTERNAL_OES)];
                // Finished before the buffer goes back to the desktop, which draws the next picture into it.
                self.draw(program, target, source, &into, None)
                    .inspect(|_| (gl.glFinish)())
            };
            (gl.glDeleteTextures)(1, &source);
            result
        };
        unsafe { (self.extensions.eglDestroyImageKHR)(self.display, image) };
        result
    }

    /// The pixels of `texture` (`width` x `height`, B, G, R, A) in memory, rows from the top.
    fn read(&self, texture: u32, width: u32, height: u32) -> Result<BgraImage, String> {
        let gl = &self.gl;
        unsafe {
            (gl.glBindFramebuffer)(GL_FRAMEBUFFER, self.framebuffer);
            (gl.glFramebufferTexture2D)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                texture,
                0,
            );
            if (gl.glCheckFramebufferStatus)(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                return Err("the picture on the GPU cannot be read".into());
            }
            // Row 0 of the texture is the picture's first: read first, the rows come from the top.
            let mut pixels = vec![0u8; width as usize * height as usize * 4];
            (gl.glPixelStorei)(GL_PACK_ALIGNMENT, 1);
            (gl.glReadPixels)(
                0,
                0,
                width as i32,
                height as i32,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                pixels.as_mut_ptr().cast(),
            );
            match (gl.glGetError)() {
                0 => Ok(BgraImage {
                    width,
                    height,
                    pixels,
                }),
                error => Err(format!("reading the picture back: GL error {error:#x}")),
            }
        }
    }
}

/// Keeps `frame` in `latest` for the encoder (the agent's keep_frame on Linux): a DMA-BUF picture drawn on the GPU
/// into `latest`'s texture, pixels copied into its memory. Where the GPU fails, the frame is passed over and its stream
/// told (the capture then restarts with pictures in memory).
pub fn keep_frame(latest: &mut Picture, frame: &crate::Frame) {
    if let Some(gpu_frame) = &frame.gpu {
        if let Err(error) = gpu_frame.gpu.keep(&gpu_frame.picture, latest) {
            fail(&error);
            gpu_frame.failed.store(true, Ordering::Relaxed);
        }
        return;
    }
    let row = frame.width as usize * 4;
    if !matches!(latest, Picture::Memory(_)) {
        *latest = Picture::Memory(BgraImage {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        });
    }
    let Picture::Memory(image) = latest else {
        return;
    };
    image.width = frame.width;
    image.height = frame.height;
    image.pixels.resize(row * frame.height as usize, 0);
    for (target, source) in image
        .pixels
        .chunks_exact_mut(row)
        .zip(frame.pixels().chunks(frame.stride.max(1)))
    {
        target.copy_from_slice(&source[..row]);
    }
}
