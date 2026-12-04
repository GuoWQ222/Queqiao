//! The session picture drawn by the GPU on X11 (present.rs falls back to the CPU without it): OpenGL 3.3 through EGL,
//! both loaded when a session starts (dlopen: nothing to link, and a PC without them keeps the CPU path). The
//! decoder's planes (NV12 and P010 4:2:0, 8- and 16-bit planar 4:4:4; BT.709 limited range, as the encoders make them)
//! go into textures, and a shader turns them into RGB, scaled to the drawing area with its aspect kept and black bars
//! around (the same coefficients and fit as yuv.rs and macOS' Metal shader). NVDEC's pictures, on the GPU, fill the
//! textures there (CUDA's OpenGL interop: queqiao_codec::GlTargets); the others, or where CUDA cannot (OpenGL on
//! another GPU), are uploaded from memory. 2026-12-03, RTX 5090, 2560x1440 4:4:4 from memory: 3.0 ms a picture, 5.1 ms
//! at 10 bits; the CPU path 7.6 and 9.6 ms.
//!
//! It draws into a child window of its own over the picture's part of the session window (below the title bar),
//! lowest of the window's children, so the bar, the resize borders and the overlays stay above it; it selects no
//! events, so the pointer, the buttons and the keys over it reach the session window as before. The swap does not
//! wait for the screen's refresh: a wait there held the session's loop (the GUI's vsync froze for seconds on GNOME
//! when a window was covered, 2026-12-03), and the compositor shows the newest picture at its next refresh anyway.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};

use queqiao_codec::{GlTargets, GpuPicture, Picture, PictureFormat};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::window::Window;
use super::{Result, x11_error};

/// A shared library opened for the rest of the process (graphics drivers are not unloaded: some do not take it).
struct Library(*mut c_void, &'static CStr);

impl Library {
    fn open(names: &[&'static CStr]) -> Result<Library> {
        for name in names {
            let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if !handle.is_null() {
                return Ok(Library(handle, name));
            }
        }
        Err(format!("no {}", names[0].to_string_lossy()).into())
    }

    fn symbol(&self, name: &CStr) -> *mut c_void {
        unsafe { libc::dlsym(self.0, name.as_ptr()) }
    }

    /// A function by name, as `T` (an `extern "C" fn` type).
    fn function<T: Copy>(&self, name: &CStr) -> Result<T> {
        let symbol = self.symbol(name);
        if symbol.is_null() {
            return Err(format!(
                "{} has no {}",
                self.1.to_string_lossy(),
                name.to_string_lossy()
            )
            .into());
        }
        Ok(unsafe { std::mem::transmute_copy(&symbol) })
    }
}

type EglDisplay = *mut c_void;
type EglConfig = *mut c_void;
type EglContext = *mut c_void;
type EglSurface = *mut c_void;
type EglInt = i32;
type EglBoolean = c_uint;

const EGL_NONE: EglInt = 0x3038;
const EGL_RED_SIZE: EglInt = 0x3024;
const EGL_GREEN_SIZE: EglInt = 0x3023;
const EGL_BLUE_SIZE: EglInt = 0x3022;
const EGL_SURFACE_TYPE: EglInt = 0x3033;
const EGL_WINDOW_BIT: EglInt = 0x0004;
const EGL_RENDERABLE_TYPE: EglInt = 0x3040;
const EGL_OPENGL_BIT: EglInt = 0x0008;
const EGL_NATIVE_VISUAL_ID: EglInt = 0x302E;
const EGL_OPENGL_API: c_uint = 0x30A2;
const EGL_CONTEXT_MAJOR_VERSION: EglInt = 0x3098;
const EGL_CONTEXT_MINOR_VERSION: EglInt = 0x30FB;
const EGL_CONTEXT_OPENGL_PROFILE_MASK: EglInt = 0x30FD;
const EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT: EglInt = 0x0001;
const EGL_PLATFORM_X11_KHR: c_uint = 0x31D5;

/// EGL's functions this presenter uses.
#[derive(Clone, Copy)]
struct Egl {
    get_proc_address: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    get_display: unsafe extern "C" fn(*mut c_void) -> EglDisplay,
    get_platform_display:
        Option<unsafe extern "C" fn(c_uint, *mut c_void, *const isize) -> EglDisplay>,
    initialize: unsafe extern "C" fn(EglDisplay, *mut EglInt, *mut EglInt) -> EglBoolean,
    terminate: unsafe extern "C" fn(EglDisplay) -> EglBoolean,
    bind_api: unsafe extern "C" fn(c_uint) -> EglBoolean,
    choose_config: unsafe extern "C" fn(
        EglDisplay,
        *const EglInt,
        *mut EglConfig,
        EglInt,
        *mut EglInt,
    ) -> EglBoolean,
    get_config_attrib:
        unsafe extern "C" fn(EglDisplay, EglConfig, EglInt, *mut EglInt) -> EglBoolean,
    create_context:
        unsafe extern "C" fn(EglDisplay, EglConfig, EglContext, *const EglInt) -> EglContext,
    destroy_context: unsafe extern "C" fn(EglDisplay, EglContext) -> EglBoolean,
    create_window_surface:
        unsafe extern "C" fn(EglDisplay, EglConfig, c_ulong, *const EglInt) -> EglSurface,
    destroy_surface: unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean,
    make_current:
        unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> EglBoolean,
    get_current_context: unsafe extern "C" fn() -> EglContext,
    swap_buffers: unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean,
    swap_interval: unsafe extern "C" fn(EglDisplay, EglInt) -> EglBoolean,
    get_error: unsafe extern "C" fn() -> EglInt,
}

impl Egl {
    fn load(library: &Library) -> Result<Egl> {
        let get_proc_address: unsafe extern "C" fn(*const c_char) -> *mut c_void =
            library.function(c"eglGetProcAddress")?;
        // EGL 1.5's eglGetPlatformDisplay, else the extension's; eglGetDisplay where neither is.
        let platform = [c"eglGetPlatformDisplay", c"eglGetPlatformDisplayEXT"]
            .iter()
            .map(|name| unsafe { get_proc_address(name.as_ptr()) })
            .find(|pointer| !pointer.is_null())
            .map(|pointer| unsafe { std::mem::transmute_copy(&pointer) });
        Ok(Egl {
            get_proc_address,
            get_display: library.function(c"eglGetDisplay")?,
            get_platform_display: platform,
            initialize: library.function(c"eglInitialize")?,
            terminate: library.function(c"eglTerminate")?,
            bind_api: library.function(c"eglBindAPI")?,
            choose_config: library.function(c"eglChooseConfig")?,
            get_config_attrib: library.function(c"eglGetConfigAttrib")?,
            create_context: library.function(c"eglCreateContext")?,
            destroy_context: library.function(c"eglDestroyContext")?,
            create_window_surface: library.function(c"eglCreateWindowSurface")?,
            destroy_surface: library.function(c"eglDestroySurface")?,
            make_current: library.function(c"eglMakeCurrent")?,
            get_current_context: library.function(c"eglGetCurrentContext")?,
            swap_buffers: library.function(c"eglSwapBuffers")?,
            swap_interval: library.function(c"eglSwapInterval")?,
            get_error: library.function(c"eglGetError")?,
        })
    }

    fn error(&self, what: &str) -> super::Error {
        format!("{what}: EGL error 0x{:04x}", unsafe { (self.get_error)() }).into()
    }
}

type GlEnum = c_uint;
type GlUint = c_uint;
type GlInt = c_int;
type GlSizei = c_int;

const GL_TEXTURE_2D: GlEnum = 0x0DE1;
const GL_TEXTURE_MIN_FILTER: GlEnum = 0x2801;
const GL_TEXTURE_MAG_FILTER: GlEnum = 0x2800;
const GL_TEXTURE_WRAP_S: GlEnum = 0x2802;
const GL_TEXTURE_WRAP_T: GlEnum = 0x2803;
const GL_LINEAR: GlInt = 0x2601;
const GL_CLAMP_TO_EDGE: GlInt = 0x812F;
const GL_R8: GlInt = 0x8229;
const GL_RG8: GlInt = 0x822B;
const GL_R16: GlInt = 0x822A;
const GL_RG16: GlInt = 0x822C;
const GL_RED: GlEnum = 0x1903;
const GL_RG: GlEnum = 0x8227;
const GL_UNSIGNED_BYTE: GlEnum = 0x1401;
const GL_UNSIGNED_SHORT: GlEnum = 0x1403;
const GL_UNPACK_ROW_LENGTH: GlEnum = 0x0CF2;
const GL_UNPACK_ALIGNMENT: GlEnum = 0x0CF5;
const GL_TEXTURE0: GlEnum = 0x84C0;
const GL_VERTEX_SHADER: GlEnum = 0x8B31;
const GL_FRAGMENT_SHADER: GlEnum = 0x8B30;
const GL_COMPILE_STATUS: GlEnum = 0x8B81;
const GL_LINK_STATUS: GlEnum = 0x8B82;
const GL_TRIANGLES: GlEnum = 0x0004;
const GL_COLOR_BUFFER_BIT: c_uint = 0x4000;
const GL_RENDERER: GlEnum = 0x1F01;
const GL_VERSION: GlEnum = 0x1F02;

/// OpenGL's functions this presenter uses (from EGL's eglGetProcAddress, which gives the core ones too on the drivers
/// that matter, else from libOpenGL / libGL).
struct Gl {
    get_string: unsafe extern "C" fn(GlEnum) -> *const c_char,
    get_error: unsafe extern "C" fn() -> GlEnum,
    viewport: unsafe extern "C" fn(GlInt, GlInt, GlSizei, GlSizei),
    clear_color: unsafe extern "C" fn(f32, f32, f32, f32),
    clear: unsafe extern "C" fn(c_uint),
    gen_textures: unsafe extern "C" fn(GlSizei, *mut GlUint),
    delete_textures: unsafe extern "C" fn(GlSizei, *const GlUint),
    bind_texture: unsafe extern "C" fn(GlEnum, GlUint),
    active_texture: unsafe extern "C" fn(GlEnum),
    tex_parameter_i: unsafe extern "C" fn(GlEnum, GlEnum, GlInt),
    tex_image_2d: unsafe extern "C" fn(
        GlEnum,
        GlInt,
        GlInt,
        GlSizei,
        GlSizei,
        GlInt,
        GlEnum,
        GlEnum,
        *const c_void,
    ),
    tex_sub_image_2d: unsafe extern "C" fn(
        GlEnum,
        GlInt,
        GlInt,
        GlInt,
        GlSizei,
        GlSizei,
        GlEnum,
        GlEnum,
        *const c_void,
    ),
    pixel_store_i: unsafe extern "C" fn(GlEnum, GlInt),
    create_shader: unsafe extern "C" fn(GlEnum) -> GlUint,
    shader_source: unsafe extern "C" fn(GlUint, GlSizei, *const *const c_char, *const GlInt),
    compile_shader: unsafe extern "C" fn(GlUint),
    get_shader_iv: unsafe extern "C" fn(GlUint, GlEnum, *mut GlInt),
    get_shader_info_log: unsafe extern "C" fn(GlUint, GlSizei, *mut GlSizei, *mut c_char),
    delete_shader: unsafe extern "C" fn(GlUint),
    create_program: unsafe extern "C" fn() -> GlUint,
    attach_shader: unsafe extern "C" fn(GlUint, GlUint),
    link_program: unsafe extern "C" fn(GlUint),
    get_program_iv: unsafe extern "C" fn(GlUint, GlEnum, *mut GlInt),
    get_program_info_log: unsafe extern "C" fn(GlUint, GlSizei, *mut GlSizei, *mut c_char),
    delete_program: unsafe extern "C" fn(GlUint),
    use_program: unsafe extern "C" fn(GlUint),
    get_uniform_location: unsafe extern "C" fn(GlUint, *const c_char) -> GlInt,
    uniform_1i: unsafe extern "C" fn(GlInt, GlInt),
    uniform_1f: unsafe extern "C" fn(GlInt, f32),
    uniform_4f: unsafe extern "C" fn(GlInt, f32, f32, f32, f32),
    gen_vertex_arrays: unsafe extern "C" fn(GlSizei, *mut GlUint),
    delete_vertex_arrays: unsafe extern "C" fn(GlSizei, *const GlUint),
    bind_vertex_array: unsafe extern "C" fn(GlUint),
    draw_arrays: unsafe extern "C" fn(GlEnum, GlInt, GlSizei),
}

impl Gl {
    fn load(egl: &Egl) -> Result<Gl> {
        // libOpenGL (GLVND) or libGL as the second source; not needed where EGL gives every function.
        let fallback = Library::open(&[c"libOpenGL.so.0", c"libGL.so.1"]).ok();
        let find = |name: &CStr| -> Result<*mut c_void> {
            let mut pointer = unsafe { (egl.get_proc_address)(name.as_ptr()) };
            if pointer.is_null()
                && let Some(library) = &fallback
            {
                pointer = library.symbol(name);
            }
            if pointer.is_null() {
                Err(format!("OpenGL has no {}", name.to_string_lossy()).into())
            } else {
                Ok(pointer)
            }
        };
        macro_rules! load {
            ($($field:ident = $name:literal),* $(,)?) => {
                Gl { $($field: unsafe { std::mem::transmute_copy(&find($name)?) }),* }
            };
        }
        Ok(load!(
            get_string = c"glGetString",
            get_error = c"glGetError",
            viewport = c"glViewport",
            clear_color = c"glClearColor",
            clear = c"glClear",
            gen_textures = c"glGenTextures",
            delete_textures = c"glDeleteTextures",
            bind_texture = c"glBindTexture",
            active_texture = c"glActiveTexture",
            tex_parameter_i = c"glTexParameteri",
            tex_image_2d = c"glTexImage2D",
            tex_sub_image_2d = c"glTexSubImage2D",
            pixel_store_i = c"glPixelStorei",
            create_shader = c"glCreateShader",
            shader_source = c"glShaderSource",
            compile_shader = c"glCompileShader",
            get_shader_iv = c"glGetShaderiv",
            get_shader_info_log = c"glGetShaderInfoLog",
            delete_shader = c"glDeleteShader",
            create_program = c"glCreateProgram",
            attach_shader = c"glAttachShader",
            link_program = c"glLinkProgram",
            get_program_iv = c"glGetProgramiv",
            get_program_info_log = c"glGetProgramInfoLog",
            delete_program = c"glDeleteProgram",
            use_program = c"glUseProgram",
            get_uniform_location = c"glGetUniformLocation",
            uniform_1i = c"glUniform1i",
            uniform_1f = c"glUniform1f",
            uniform_4f = c"glUniform4f",
            gen_vertex_arrays = c"glGenVertexArrays",
            delete_vertex_arrays = c"glDeleteVertexArrays",
            bind_vertex_array = c"glBindVertexArray",
            draw_arrays = c"glDrawArrays",
        ))
    }

    fn string(&self, name: GlEnum) -> String {
        let text = unsafe { (self.get_string)(name) };
        if text.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

/// A triangle over the whole viewport (the picture's place in the drawing area); `uv` (0, 0) is the picture's top
/// left, as its first row is the textures' first. `crop`: the part of the picture shown (left, top, width, height as
/// fractions of it; the whole of it but at its own size: crate::view).
const VERTEX: &str = r#"#version 330 core
out vec2 uv;
uniform vec4 crop;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    uv = crop.xy + p * crop.zw;
    gl_Position = vec4(p * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0);
}
"#;

/// The planes to RGB: BT.709, limited range (as yuv.rs and metal.rs).
const FRAGMENT: &str = r#"#version 330 core
in vec2 uv;
out vec4 colour;
uniform sampler2D luma;
uniform sampler2D first;
uniform sampler2D second;
// What a sample's normalised value is multiplied by to give 8-bit code values (255 for 8 bits; 16-bit samples with
// 10 bits in their high bits: 65535 / 256).
uniform float scale;
// 2: luma and one plane of U V pairs; 3: luma, U and V planes.
uniform int planes;
void main() {
    float y = texture(luma, uv).r * scale;
    vec2 c = planes == 2
        ? texture(first, uv).rg * scale
        : vec2(texture(first, uv).r, texture(second, uv).r) * scale;
    float l = (y - 16.0) / 219.0;
    float u = (c.x - 128.0) / 224.0;
    float v = (c.y - 128.0) / 224.0;
    vec3 rgb = vec3(l + 1.5748 * v, l - 0.1873 * u - 0.4681 * v, l + 1.8556 * u);
    colour = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

/// One plane's texture: its size, OpenGL formats, and where it lies in the picture's bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Plane {
    width: usize,
    height: usize,
    internal: GlInt,
    format: GlEnum,
    kind: GlEnum,
    /// Bytes a texel takes.
    texel: usize,
    offset: usize,
}

/// The planes of a picture of `format`, `size` shown (its planes `rows` rows high, `pitch` bytes apart).
fn planes(
    format: PictureFormat,
    (width, height): (usize, usize),
    pitch: usize,
    rows: usize,
) -> Vec<Plane> {
    let plane = |width, height, internal, format, kind, texel, offset| Plane {
        width,
        height,
        internal,
        format,
        kind,
        texel,
        offset,
    };
    let chroma = (width.div_ceil(2), height.div_ceil(2).min(rows / 2));
    match format {
        PictureFormat::Nv12 => vec![
            plane(width, height, GL_R8, GL_RED, GL_UNSIGNED_BYTE, 1, 0),
            plane(
                chroma.0,
                chroma.1,
                GL_RG8,
                GL_RG,
                GL_UNSIGNED_BYTE,
                2,
                pitch * rows,
            ),
        ],
        PictureFormat::P016 => vec![
            plane(width, height, GL_R16, GL_RED, GL_UNSIGNED_SHORT, 2, 0),
            plane(
                chroma.0,
                chroma.1,
                GL_RG16,
                GL_RG,
                GL_UNSIGNED_SHORT,
                4,
                pitch * rows,
            ),
        ],
        PictureFormat::Yuv444 => (0..3)
            .map(|index| {
                plane(
                    width,
                    height,
                    GL_R8,
                    GL_RED,
                    GL_UNSIGNED_BYTE,
                    1,
                    index * pitch * rows,
                )
            })
            .collect(),
        PictureFormat::Yuv444P16 => (0..3)
            .map(|index| {
                plane(
                    width,
                    height,
                    GL_R16,
                    GL_RED,
                    GL_UNSIGNED_SHORT,
                    2,
                    index * pitch * rows,
                )
            })
            .collect(),
    }
}

/// Xlib, only to give EGL the display it draws on (the windows themselves are x11rb's).
struct Xlib {
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    display: *mut c_void,
}

impl Drop for Xlib {
    fn drop(&mut self) {
        unsafe { (self.close_display)(self.display) };
    }
}

pub(super) struct GlPresenter {
    egl: Egl,
    gl: Gl,
    display: EglDisplay,
    context: EglContext,
    surface: EglSurface,
    program: GlUint,
    vertex_array: GlUint,
    textures: [GlUint; 3],
    /// The planes the textures were made for.
    made_for: Vec<Plane>,
    /// The uniforms "scale", "planes" and "crop".
    uniforms: (GlInt, GlInt, GlInt),
    connection: RustConnection,
    child: u32,
    /// The child window's colour map where EGL's visual is not the screen's; 0 without one.
    colormap: u32,
    /// The child window's place: its top in the session window, its width and height.
    placed: (i16, u32, u32),
    name: String,
    /// The textures registered with the CUDA context of the pictures last filled on the GPU.
    targets: Option<GlTargets>,
    /// Why CUDA cannot fill the textures, once it failed: pictures go through memory from then on.
    interop: Option<String>,
    /// Pictures filled on the GPU, and from memory.
    counts: (u64, u64),
    /// A picture on the GPU copied into memory (when CUDA cannot fill the textures).
    scratch: Vec<u8>,
    // Last: closed after EGL let go of it.
    _xlib: Xlib,
}

impl GlPresenter {
    /// OpenGL 3.3 (core) through EGL on the X display, drawing into a child window over `window`'s picture area. An
    /// error where there is no EGL or OpenGL 3.3, or the shaders do not build, or OpenGL is a software renderer (it
    /// draws on the CPU too, slower than yuv.rs, unless `forced`): present.rs then draws on the CPU.
    pub(super) fn new(window: &Window, forced: bool) -> Result<GlPresenter> {
        let x11 = Library::open(&[c"libX11.so.6"])?;
        let init_threads: unsafe extern "C" fn() -> c_int = x11.function(c"XInitThreads")?;
        let open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void =
            x11.function(c"XOpenDisplay")?;
        let close_display = x11.function(c"XCloseDisplay")?;
        // EGL's driver may use the display from threads of its own.
        unsafe { init_threads() };
        let display = unsafe { open_display(null()) };
        if display.is_null() {
            return Err("XOpenDisplay failed".into());
        }
        let xlib = Xlib {
            close_display,
            display,
        };
        let egl = Egl::load(&Library::open(&[c"libEGL.so.1", c"libEGL.so"])?)?;
        let egl_display = match egl.get_platform_display {
            Some(platform) => unsafe { platform(EGL_PLATFORM_X11_KHR, xlib.display, null()) },
            None => unsafe { (egl.get_display)(xlib.display) },
        };
        if egl_display.is_null() {
            return Err(egl.error("no EGL display"));
        }
        let (mut major, mut minor) = (0, 0);
        if unsafe { (egl.initialize)(egl_display, &mut major, &mut minor) } == 0 {
            return Err(egl.error("eglInitialize"));
        }
        // From here on the display is given back on every way out.
        let terminate = |error: super::Error| -> super::Error {
            unsafe { (egl.terminate)(egl_display) };
            error
        };
        if unsafe { (egl.bind_api)(EGL_OPENGL_API) } == 0 {
            return Err(terminate(egl.error("no desktop OpenGL in EGL")));
        }
        let (connection, screen_index) = x11rb::connect(None).map_err(x11_error)?;
        let screen = connection.setup().roots[screen_index].clone();
        // A configuration with 8-bit red, green and blue for windows, the screen's own visual first.
        let attributes = [
            EGL_RED_SIZE,
            8,
            EGL_GREEN_SIZE,
            8,
            EGL_BLUE_SIZE,
            8,
            EGL_SURFACE_TYPE,
            EGL_WINDOW_BIT,
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_BIT,
            EGL_NONE,
        ];
        let mut configs = [null_mut(); 64];
        let mut count = 0;
        if unsafe {
            (egl.choose_config)(
                egl_display,
                attributes.as_ptr(),
                configs.as_mut_ptr(),
                64,
                &mut count,
            )
        } == 0
            || count == 0
        {
            return Err(terminate(
                egl.error("no EGL configuration for an OpenGL window"),
            ));
        }
        let visual_of = |config: EglConfig| {
            let mut visual = 0;
            unsafe {
                (egl.get_config_attrib)(egl_display, config, EGL_NATIVE_VISUAL_ID, &mut visual)
            };
            visual as u32
        };
        let configs = &configs[..count as usize];
        let config = configs
            .iter()
            .copied()
            .find(|&config| visual_of(config) == screen.root_visual)
            .unwrap_or(configs[0]);
        let visual = visual_of(config);
        let depth = screen
            .allowed_depths
            .iter()
            .find(|depth| depth.visuals.iter().any(|v| v.visual_id == visual))
            .map(|depth| depth.depth);
        let Some(depth) = depth else {
            return Err(terminate(
                format!("EGL's visual 0x{visual:x} is not the screen's").into(),
            ));
        };
        let context_attributes = [
            EGL_CONTEXT_MAJOR_VERSION,
            3,
            EGL_CONTEXT_MINOR_VERSION,
            3,
            EGL_CONTEXT_OPENGL_PROFILE_MASK,
            EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
            EGL_NONE,
        ];
        let context = unsafe {
            (egl.create_context)(egl_display, config, null_mut(), context_attributes.as_ptr())
        };
        if context.is_null() {
            return Err(terminate(egl.error("no OpenGL 3.3 context")));
        }
        // The child window, in EGL's visual (with a colour map of its own where that is not the screen's).
        let child = connection.generate_id().map_err(x11_error)?;
        let mut aux = CreateWindowAux::new()
            .background_pixmap(x11rb::NONE)
            .border_pixel(0);
        let mut colormap = 0;
        if visual != screen.root_visual {
            colormap = connection.generate_id().map_err(x11_error)?;
            connection
                .create_colormap(ColormapAlloc::NONE, colormap, screen.root, visual)
                .map_err(x11_error)?;
            aux = aux.colormap(colormap);
        }
        let (width, height) = window.client_size();
        let top = window.picture_top();
        connection
            .create_window(
                depth,
                child,
                window.window,
                0,
                top,
                width as u16,
                height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                visual,
                &aux,
            )
            .map_err(x11_error)?;
        // Lowest of the session window's children: its bar, borders and overlays stay above.
        connection
            .configure_window(
                child,
                &ConfigureWindowAux::new().stack_mode(StackMode::BELOW),
            )
            .map_err(x11_error)?;
        connection.map_window(child).map_err(x11_error)?;
        // Its exposures reach the session window's loop, which then shows the last picture again.
        window.watch_exposure(child);
        // The server knows the window before EGL, on its own connection, uses it.
        connection.sync().map_err(x11_error)?;
        let surface = unsafe {
            (egl.create_window_surface)(egl_display, config, child as c_ulong, [EGL_NONE].as_ptr())
        };
        if surface.is_null() {
            unsafe { (egl.destroy_context)(egl_display, context) };
            return Err(terminate(egl.error("eglCreateWindowSurface")));
        }
        if unsafe { (egl.make_current)(egl_display, surface, surface, context) } == 0 {
            unsafe {
                (egl.destroy_surface)(egl_display, surface);
                (egl.destroy_context)(egl_display, context);
            }
            return Err(terminate(egl.error("eglMakeCurrent")));
        }
        unsafe { (egl.swap_interval)(egl_display, 0) };
        let mut presenter = GlPresenter {
            egl,
            gl: match Gl::load(&egl) {
                Ok(gl) => gl,
                Err(error) => {
                    unsafe {
                        (egl.make_current)(egl_display, null_mut(), null_mut(), null_mut());
                        (egl.destroy_surface)(egl_display, surface);
                        (egl.destroy_context)(egl_display, context);
                    }
                    return Err(terminate(error));
                }
            },
            display: egl_display,
            context,
            surface,
            program: 0,
            vertex_array: 0,
            textures: [0; 3],
            made_for: Vec::new(),
            uniforms: (-1, -1, -1),
            connection,
            child,
            colormap,
            placed: (top, width, height),
            name: String::new(),
            targets: None,
            interop: None,
            counts: (0, 0),
            scratch: Vec::new(),
            _xlib: xlib,
        };
        // Drop cleans up from here on.
        let renderer = presenter.gl.string(GL_RENDERER);
        let software = ["llvmpipe", "softpipe", "swrast", "Software"];
        if !forced && software.iter().any(|name| renderer.contains(name)) {
            return Err(format!("{renderer} is a software renderer").into());
        }
        presenter.build()?;
        // Black until the first picture.
        unsafe {
            (presenter.gl.viewport)(0, 0, width as GlSizei, height as GlSizei);
            (presenter.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (presenter.gl.clear)(GL_COLOR_BUFFER_BIT);
            (presenter.egl.swap_buffers)(presenter.display, presenter.surface);
        }
        let version = presenter.gl.string(GL_VERSION);
        presenter.name = format!(
            "GPU (OpenGL {} through EGL {major}.{minor} on {renderer}; BT.709, bilinear, aspect kept)",
            version.split_whitespace().next().unwrap_or("?")
        );
        Ok(presenter)
    }

    /// The shaders, the textures' names and the (empty) vertex array OpenGL's core profile needs to draw.
    fn build(&mut self) -> Result<()> {
        let gl = &self.gl;
        let compile = |kind: GlEnum, source: &str| -> Result<GlUint> {
            let shader = unsafe { (gl.create_shader)(kind) };
            let text = CString::new(source).map_err(|e| e.to_string())?;
            unsafe {
                (gl.shader_source)(shader, 1, &text.as_ptr(), null());
                (gl.compile_shader)(shader);
            }
            let mut ok = 0;
            unsafe { (gl.get_shader_iv)(shader, GL_COMPILE_STATUS, &mut ok) };
            if ok == 0 {
                let mut log = vec![0u8; 2048];
                let mut length = 0;
                unsafe {
                    (gl.get_shader_info_log)(
                        shader,
                        log.len() as GlSizei,
                        &mut length,
                        log.as_mut_ptr().cast(),
                    );
                    (gl.delete_shader)(shader);
                }
                log.truncate(length.max(0) as usize);
                return Err(format!("a shader: {}", String::from_utf8_lossy(&log).trim()).into());
            }
            Ok(shader)
        };
        let vertex = compile(GL_VERTEX_SHADER, VERTEX)?;
        let fragment = match compile(GL_FRAGMENT_SHADER, FRAGMENT) {
            Ok(fragment) => fragment,
            Err(error) => {
                unsafe { (gl.delete_shader)(vertex) };
                return Err(error);
            }
        };
        let program = unsafe { (gl.create_program)() };
        unsafe {
            (gl.attach_shader)(program, vertex);
            (gl.attach_shader)(program, fragment);
            (gl.link_program)(program);
            (gl.delete_shader)(vertex);
            (gl.delete_shader)(fragment);
        }
        self.program = program;
        let mut ok = 0;
        unsafe { (gl.get_program_iv)(program, GL_LINK_STATUS, &mut ok) };
        if ok == 0 {
            let mut log = vec![0u8; 2048];
            let mut length = 0;
            unsafe {
                (gl.get_program_info_log)(
                    program,
                    log.len() as GlSizei,
                    &mut length,
                    log.as_mut_ptr().cast(),
                )
            };
            log.truncate(length.max(0) as usize);
            return Err(format!(
                "the shaders' program: {}",
                String::from_utf8_lossy(&log).trim()
            )
            .into());
        }
        unsafe {
            (gl.use_program)(program);
            for (unit, name) in [c"luma", c"first", c"second"].iter().enumerate() {
                (gl.uniform_1i)(
                    (gl.get_uniform_location)(program, name.as_ptr()),
                    unit as GlInt,
                );
            }
            self.uniforms = (
                (gl.get_uniform_location)(program, c"scale".as_ptr()),
                (gl.get_uniform_location)(program, c"planes".as_ptr()),
                (gl.get_uniform_location)(program, c"crop".as_ptr()),
            );
            (gl.gen_vertex_arrays)(1, &mut self.vertex_array);
            (gl.gen_textures)(3, self.textures.as_mut_ptr());
            for &texture in &self.textures {
                (gl.bind_texture)(GL_TEXTURE_2D, texture);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
            (gl.pixel_store_i)(GL_UNPACK_ALIGNMENT, 1);
        }
        match unsafe { (gl.get_error)() } {
            0 => Ok(()),
            error => Err(format!("OpenGL error 0x{error:04x} while setting up").into()),
        }
    }

    pub(super) fn description(&self) -> String {
        let (on_gpu, from_memory) = self.counts;
        let why = match &self.interop {
            Some(why) => format!(" (CUDA cannot fill the textures: {why})"),
            None => String::new(),
        };
        format!(
            "{}; pictures filled on the GPU: {on_gpu}, from memory: {from_memory}{why}",
            self.name
        )
    }

    /// Shows a decoded picture of `size` in the window's picture area, where the window places it
    /// (`Window::placement`: fitted, or a part at its own size beside the scroll bars).
    pub(super) fn show(
        &mut self,
        picture: &Picture,
        size: (u32, u32),
        window: &Window,
    ) -> Result<()> {
        let placement = window.placement(size);
        let (width, height) = placement.area;
        let top = window.picture_top();
        // The child window follows the picture area (a change of size, of full screen, of the bar).
        if self.placed != (top, width, height) {
            self.connection
                .configure_window(
                    self.child,
                    &ConfigureWindowAux::new()
                        .y(i32::from(top))
                        .width(width)
                        .height(height),
                )
                .map_err(x11_error)?;
            self.connection.flush().map_err(x11_error)?;
            self.placed = (top, width, height);
        }
        let shown = (size.0 as usize, size.1 as usize);
        let planes = planes(picture.format, shown, picture.pitch, picture.rows);
        if planes.iter().any(|plane| {
            plane.width == 0 || plane.height == 0 || plane.width * plane.texel > picture.pitch
        }) {
            return Err(format!(
                "a picture of {}x{} (pitch {}, {} rows)",
                size.0, size.1, picture.pitch, picture.rows
            )
            .into());
        }
        unsafe {
            // Made current again where another thread's or another presenter's context was.
            if (self.egl.get_current_context)() != self.context
                && (self.egl.make_current)(self.display, self.surface, self.surface, self.context)
                    == 0
            {
                return Err(self.egl.error("eglMakeCurrent"));
            }
        }
        if self.made_for != planes {
            // CUDA lets go of the textures before they are made anew.
            self.targets = None;
            for (index, plane) in planes.iter().enumerate() {
                unsafe {
                    (self.gl.bind_texture)(GL_TEXTURE_2D, self.textures[index]);
                    (self.gl.tex_image_2d)(
                        GL_TEXTURE_2D,
                        0,
                        plane.internal,
                        plane.width as GlSizei,
                        plane.height as GlSizei,
                        0,
                        plane.format,
                        plane.kind,
                        null(),
                    );
                }
            }
            self.made_for = planes.clone();
        }
        // On the GPU where the picture is there (NVDEC's) and CUDA writes the textures, else from memory.
        let filled = match &picture.gpu {
            Some(gpu) if self.interop.is_none() => self.fill_on_gpu(gpu, &planes),
            _ => false,
        };
        if filled {
            self.counts.0 += 1;
        } else {
            let mut scratch = std::mem::take(&mut self.scratch);
            let uploaded = self.upload(picture, &planes, &mut scratch);
            self.scratch = scratch;
            uploaded?;
            self.counts.1 += 1;
        }
        let (egl, gl) = (&self.egl, &self.gl);
        unsafe {
            for (index, &texture) in self.textures.iter().take(planes.len()).enumerate() {
                (gl.active_texture)(GL_TEXTURE0 + index as GlEnum);
                (gl.bind_texture)(GL_TEXTURE_2D, texture);
            }
            let sixteen = matches!(
                picture.format,
                PictureFormat::P016 | PictureFormat::Yuv444P16
            );
            (gl.uniform_1f)(
                self.uniforms.0,
                if sixteen { 65535.0 / 256.0 } else { 255.0 },
            );
            (gl.uniform_1i)(self.uniforms.1, planes.len() as GlInt);
            // The part of the picture shown, as fractions of it.
            let (source, whole) = (
                placement.source,
                (size.0.max(1) as f32, size.1.max(1) as f32),
            );
            (gl.uniform_4f)(
                self.uniforms.2,
                source.left as f32 / whole.0,
                source.top as f32 / whole.1,
                source.width as f32 / whole.0,
                source.height as f32 / whole.1,
            );
            // Black around the picture, then the picture in its place (OpenGL counts rows from the bottom).
            (gl.viewport)(0, 0, width as GlSizei, height as GlSizei);
            (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (gl.clear)(GL_COLOR_BUFFER_BIT);
            let dest = placement.dest;
            (gl.viewport)(
                dest.left as GlInt,
                height.saturating_sub(dest.bottom()) as GlInt,
                dest.width as GlSizei,
                dest.height as GlSizei,
            );
            (gl.bind_vertex_array)(self.vertex_array);
            (gl.draw_arrays)(GL_TRIANGLES, 0, 3);
            if (egl.swap_buffers)(self.display, self.surface) == 0 {
                return Err(egl.error("eglSwapBuffers"));
            }
            match (gl.get_error)() {
                0 => Ok(()),
                error => Err(format!("OpenGL error 0x{error:04x}").into()),
            }
        }
    }
}

impl GlPresenter {
    /// The textures filled with `gpu`'s planes by CUDA, on the GPU: false where they cannot be (then for the rest of
    /// the session where CUDA cannot write them at all: OpenGL on another GPU, no interop).
    fn fill_on_gpu(&mut self, gpu: &GpuPicture, planes: &[Plane]) -> bool {
        let sizes: Vec<(usize, usize)> = planes
            .iter()
            .map(|plane| (plane.width * plane.texel, plane.height))
            .collect();
        if gpu.planes() != sizes {
            return false;
        }
        // A new decoder has a CUDA context of its own: the textures registered anew with it.
        if self
            .targets
            .as_ref()
            .is_some_and(|targets| !targets.takes(gpu))
        {
            self.targets = None;
        }
        if self.targets.is_none() {
            match GlTargets::new(gpu, &self.textures[..planes.len()]) {
                Ok(targets) => self.targets = Some(targets),
                Err(why) => {
                    eprintln!(
                        "Queqiao: OpenGL: CUDA cannot fill the textures ({why}); pictures go through memory"
                    );
                    self.interop = Some(why);
                    return false;
                }
            }
        }
        let filled = self.targets.as_ref().map(|targets| targets.fill(gpu));
        match filled {
            Some(Ok(())) => true,
            Some(Err(why)) => {
                eprintln!(
                    "Queqiao: OpenGL: CUDA did not fill the textures ({why}); pictures go through memory"
                );
                self.interop = Some(why);
                self.targets = None;
                false
            }
            None => false,
        }
    }

    /// The textures filled from the picture in memory (copied out of the GPU first where it is there).
    fn upload(&self, picture: &Picture, planes: &[Plane], scratch: &mut Vec<u8>) -> Result<()> {
        let data = picture.bytes(scratch)?;
        for plane in planes {
            let last =
                plane.offset + picture.pitch * (plane.height - 1) + plane.width * plane.texel;
            if last > data.len() {
                return Err(format!(
                    "a picture of {} bytes for {} rows of {} bytes",
                    data.len(),
                    picture.rows,
                    picture.pitch
                )
                .into());
            }
        }
        let gl = &self.gl;
        unsafe {
            for (index, plane) in planes.iter().enumerate() {
                (gl.bind_texture)(GL_TEXTURE_2D, self.textures[index]);
                (gl.pixel_store_i)(GL_UNPACK_ROW_LENGTH, (picture.pitch / plane.texel) as GlInt);
                (gl.tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    plane.width as GlSizei,
                    plane.height as GlSizei,
                    plane.format,
                    plane.kind,
                    data.as_ptr().add(plane.offset).cast(),
                );
            }
            (gl.pixel_store_i)(GL_UNPACK_ROW_LENGTH, 0);
        }
        Ok(())
    }
}

impl Drop for GlPresenter {
    fn drop(&mut self) {
        unsafe {
            let (egl, gl) = (&self.egl, &self.gl);
            if (egl.make_current)(self.display, self.surface, self.surface, self.context) != 0 {
                // CUDA lets go of the textures first.
                self.targets = None;
                (gl.delete_textures)(3, self.textures.as_ptr());
                (gl.delete_vertex_arrays)(1, &self.vertex_array);
                if self.program != 0 {
                    (gl.delete_program)(self.program);
                }
            }
            (egl.make_current)(self.display, null_mut(), null_mut(), null_mut());
            (egl.destroy_surface)(self.display, self.surface);
            (egl.destroy_context)(self.display, self.context);
            (egl.terminate)(self.display);
        }
        let _ = self.connection.destroy_window(self.child);
        if self.colormap != 0 {
            let _ = self.connection.free_colormap(self.colormap);
        }
        let _ = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_as_the_cpu_path() {
        let fit = |picture, area| {
            let span = crate::view::fit_span(picture, area);
            (span.left, span.top, span.width, span.height)
        };
        // 2560x1440 in 1280x1000: 1280x720, 140 rows above and below.
        assert_eq!(fit((2560, 1440), (1280, 1000)), (0, 140, 1280, 720));
        // 1920x1080 in 1000x1000: 1000x563 (562.5 rounded), centred.
        assert_eq!(fit((1920, 1080), (1000, 1000)), (0, 218, 1000, 563));
        // Taller than wide: bars left and right.
        assert_eq!(fit((1080, 1920), (1000, 1000)), (218, 0, 563, 1000));
    }

    #[test]
    fn planes_lie_where_the_decoder_puts_them() {
        let nv12 = planes(PictureFormat::Nv12, (1920, 1080), 2048, 1088);
        assert_eq!(nv12.len(), 2);
        assert_eq!(
            (nv12[1].width, nv12[1].height, nv12[1].offset),
            (960, 540, 2048 * 1088)
        );
        let odd = planes(PictureFormat::Nv12, (1921, 1081), 2048, 1081);
        // An odd size: the chroma rounds up, but never past the rows the picture has.
        assert_eq!((odd[1].width, odd[1].height), (961, 540));
        let p16 = planes(PictureFormat::Yuv444P16, (2560, 1440), 5120, 1440);
        assert_eq!(
            p16.iter().map(|p| p.offset).collect::<Vec<_>>(),
            [0, 5120 * 1440, 2 * 5120 * 1440]
        );
        assert_eq!(p16[2].texel, 2);
    }
}
