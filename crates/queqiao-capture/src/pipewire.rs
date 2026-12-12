//! A PipeWire video stream for screen capture on Wayland (docs/LINUX.md): libpipewire-0.3.so.0 is loaded at run time
//! (as CUDA and PulseAudio are), so Queqiao starts where it is missing and builds without its headers. Only the stable
//! C API is used: a thread loop, a context on the portal's connection (its file descriptor), one input stream on the
//! portal's node. The formats it may send (EnumFormat) and the one it chose (Format) are SPA pods, written and read
//! here by hand. Each frame is copied out in the stream's `process` callback (on PipeWire's thread) and handed over
//! under a lock; the buffer goes back to PipeWire at once. Where the portal gives the pointer apart (its metadata
//! mode), each buffer may carry its shape (spa_meta_cursor with a bitmap): taken here as well, and a buffer that
//! carries only the pointer (no picture data) is no frame. A stream may also be read for the pointer alone (GNOME's
//! own screen cast records it apart from the pictures, portal.rs): its pictures are never copied, and it asks for at
//! most POINTER_RATE buffers a second.
//!
//! Where the encoder is the GPU's (gpu.rs), the pictures are asked for as DMA-BUFs first: each format with the layouts
//! (modifiers) the GPU imports, the screen's side choosing one; in memory where it offers none. A DMA-BUF's buffer is
//! held, not copied: the newest until it is taken (`next`), the one taken until the next is, so the screen's side does
//! not draw into a picture still being imported; each one taken comes with descriptors of its own (dup'd).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::fd::BorrowedFd;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::gpu::{DmaBuf, DmaPlane};

#[path = "pipewire_hdr.rs"]
mod hdr;

// SPA's types (spa/utils/type.h), parameters, format keys and values (spa/param/*.h).
const TYPE_ID: u32 = 3;
const TYPE_INT: u32 = 4;
const TYPE_LONG: u32 = 5;
const TYPE_RECTANGLE: u32 = 10;
const TYPE_FRACTION: u32 = 11;
const TYPE_OBJECT: u32 = 15;
const TYPE_CHOICE: u32 = 19;
const TYPE_OBJECT_FORMAT: u32 = 0x40003;
const TYPE_OBJECT_PARAM_BUFFERS: u32 = 0x40004;
const TYPE_OBJECT_PARAM_META: u32 = 0x40005;
const PARAM_ENUM_FORMAT: u32 = 3;
const PARAM_FORMAT: u32 = 4;
const PARAM_BUFFERS: u32 = 5;
const PARAM_BUFFERS_DATA_TYPE: u32 = 6;
const PARAM_META: u32 = 6;
const PARAM_META_TYPE: u32 = 1;
const PARAM_META_SIZE: u32 = 2;
const META_CURSOR: u32 = 5;
/// spa_chunk flags: the data is not to be used.
const CHUNK_FLAG_CORRUPTED: i32 = 1;
/// spa_meta_cursor (id, flags, position, hotspot, bitmap offset) and spa_meta_bitmap (format, size, stride, offset).
const CURSOR_META: usize = 28;
const BITMAP_META: usize = 20;
const FORMAT_MEDIA_TYPE: u32 = 1;
const FORMAT_MEDIA_SUBTYPE: u32 = 2;
const FORMAT_VIDEO_FORMAT: u32 = 0x20001;
const FORMAT_VIDEO_MODIFIER: u32 = 0x20002;
const FORMAT_VIDEO_SIZE: u32 = 0x20003;
const FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;
const FORMAT_VIDEO_MAX_FRAMERATE: u32 = 0x20005;
// SPA format.h and video/color.h. Missing or unknown metadata is common on older portals.
const FORMAT_VIDEO_TRANSFER: u32 = 0x2000e;
const FORMAT_VIDEO_PRIMARIES: u32 = 0x2000f;
const TRANSFER_SRGB: u32 = 7;
const TRANSFER_BT709: u32 = 5;
const PRIMARIES_BT709: u32 = 1;
const FORMAT_VIDEO_RANGE: u32 = 0x2000c;
const RANGE_FULL: u32 = 1;
const TRANSFER_PQ: u32 = 14;
const TRANSFER_HLG: u32 = 15;
const PRIMARIES_BT2020: u32 = 7;
const VIDEO_FORMAT_XRGB210: u32 = 80;
const VIDEO_FORMAT_XBGR210: u32 = 81;
const VIDEO_FORMAT_ARGB210: u32 = 84;
const VIDEO_FORMAT_ABGR210: u32 = 85;
const MEDIA_TYPE_VIDEO: u32 = 2;
const MEDIA_SUBTYPE_RAW: u32 = 1;
const CHOICE_RANGE: u32 = 1;
const CHOICE_ENUM: u32 = 3;
const CHOICE_FLAGS: u32 = 4;
/// A property the other side must take (the modifier: a DMA-BUF's layout), and one it must not fixate (the side that
/// allocates the buffers chooses among the layouts).
const PROP_FLAG_MANDATORY: u32 = 1 << 3;
const PROP_FLAG_DONT_FIXATE: u32 = 1 << 4;
/// spa_data_type: a DMA-BUF.
const DATA_MEM_PTR: u32 = 1;
const DATA_MEM_FD: u32 = 2;
const DATA_DMA_BUF: u32 = 3;
/// The 32-bit formats taken (spa_video_format): the B G R order first, which the encoders take as it is.
pub const VIDEO_FORMAT_RGBX: u32 = 7;
pub const VIDEO_FORMAT_BGRX: u32 = 8;
pub const VIDEO_FORMAT_RGBA: u32 = 11;
pub const VIDEO_FORMAT_BGRA: u32 = 12;
const VIDEO_FORMAT_ARGB: u32 = 13;
const VIDEO_FORMAT_ABGR: u32 = 14;
/// The largest pointer shape taken (as the protocol's MAX_POINTER).
const POINTER_MAX: u32 = 256;
/// The most buffers a second a stream read for the pointer alone asks for: the screen's side records a whole picture
/// into it too whenever the screen changes, up to this often (as into the pictures' own stream), and a new shape
/// waits at most this long.
const POINTER_RATE: u32 = 20;
const STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
const STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;
const DIRECTION_INPUT: u32 = 0;
const STREAM_STATE_ERROR: c_int = -1;

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct SpaData {
    type_: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut c_void,
    datas: *mut SpaData,
}

#[repr(C)]
struct SpaMeta {
    type_: u32,
    size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
}

#[repr(C)]
struct SpaPod {
    size: u32,
    type_: u32,
}

/// pw_stream_events, version 0 (the fields every PipeWire 0.3 has).
#[repr(C)]
struct StreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const SpaPod)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// struct spa_hook: storage PipeWire fills (a list link, callbacks, a destructor, private data); kept larger than it.
#[repr(C)]
struct SpaHook([usize; 8]);

type Opaque = *mut c_void;

struct Api {
    library: Opaque,
    init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char),
    thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> Opaque,
    thread_loop_get_loop: unsafe extern "C" fn(Opaque) -> Opaque,
    thread_loop_start: unsafe extern "C" fn(Opaque) -> c_int,
    thread_loop_stop: unsafe extern "C" fn(Opaque),
    thread_loop_lock: unsafe extern "C" fn(Opaque),
    thread_loop_unlock: unsafe extern "C" fn(Opaque),
    thread_loop_destroy: unsafe extern "C" fn(Opaque),
    context_new: unsafe extern "C" fn(Opaque, Opaque, usize) -> Opaque,
    context_connect_fd: unsafe extern "C" fn(Opaque, c_int, Opaque, usize) -> Opaque,
    context_destroy: unsafe extern "C" fn(Opaque),
    core_disconnect: unsafe extern "C" fn(Opaque) -> c_int,
    properties_new_string: unsafe extern "C" fn(*const c_char) -> Opaque,
    stream_new: unsafe extern "C" fn(Opaque, *const c_char, Opaque) -> Opaque,
    stream_add_listener:
        unsafe extern "C" fn(Opaque, *mut SpaHook, *const StreamEvents, *mut c_void),
    stream_connect: unsafe extern "C" fn(Opaque, u32, u32, u32, *mut *const SpaPod, u32) -> c_int,
    stream_disconnect: unsafe extern "C" fn(Opaque) -> c_int,
    stream_destroy: unsafe extern "C" fn(Opaque),
    stream_dequeue_buffer: unsafe extern "C" fn(Opaque) -> *mut PwBuffer,
    stream_queue_buffer: unsafe extern "C" fn(Opaque, *mut PwBuffer) -> c_int,
    stream_update_params: unsafe extern "C" fn(Opaque, *mut *const SpaPod, u32) -> c_int,
}

/// A function's address from dlsym as the function pointer type `T` (pointer-sized).
fn function_pointer<T: Copy>(address: *mut c_void) -> T {
    assert_eq!(size_of::<T>(), size_of::<*mut c_void>());
    unsafe { std::mem::transmute_copy::<*mut c_void, T>(&address) }
}

impl Api {
    fn open() -> Result<Api, String> {
        let library = unsafe {
            libc::dlopen(
                c"libpipewire-0.3.so.0".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            )
        };
        if library.is_null() {
            return Err("PipeWire (libpipewire-0.3.so.0) is not installed".into());
        }
        let get = |name: &CStr| -> Result<*mut c_void, String> {
            let address = unsafe { libc::dlsym(library, name.as_ptr()) };
            if address.is_null() {
                Err(format!("PipeWire: no {}", name.to_string_lossy()))
            } else {
                Ok(address)
            }
        };
        macro_rules! function {
            ($name:literal) => {
                function_pointer(get($name)?)
            };
        }
        Ok(Api {
            library,
            init: function!(c"pw_init"),
            thread_loop_new: function!(c"pw_thread_loop_new"),
            thread_loop_get_loop: function!(c"pw_thread_loop_get_loop"),
            thread_loop_start: function!(c"pw_thread_loop_start"),
            thread_loop_stop: function!(c"pw_thread_loop_stop"),
            thread_loop_lock: function!(c"pw_thread_loop_lock"),
            thread_loop_unlock: function!(c"pw_thread_loop_unlock"),
            thread_loop_destroy: function!(c"pw_thread_loop_destroy"),
            context_new: function!(c"pw_context_new"),
            context_connect_fd: function!(c"pw_context_connect_fd"),
            context_destroy: function!(c"pw_context_destroy"),
            core_disconnect: function!(c"pw_core_disconnect"),
            properties_new_string: function!(c"pw_properties_new_string"),
            stream_new: function!(c"pw_stream_new"),
            stream_add_listener: function!(c"pw_stream_add_listener"),
            stream_connect: function!(c"pw_stream_connect"),
            stream_disconnect: function!(c"pw_stream_disconnect"),
            stream_destroy: function!(c"pw_stream_destroy"),
            stream_dequeue_buffer: function!(c"pw_stream_dequeue_buffer"),
            stream_queue_buffer: function!(c"pw_stream_queue_buffer"),
            stream_update_params: function!(c"pw_stream_update_params"),
        })
    }
}

impl Drop for Api {
    fn drop(&mut self) {
        // Not closed: PipeWire's own threads may still run its code while the process lives.
        let _ = self.library;
    }
}

// SPA pods, written by hand: [size u32][type u32][body], each padded to 8 bytes.
fn pod(type_: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len() + 7);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&type_.to_le_bytes());
    out.extend_from_slice(body);
    while out.len() % 8 != 0 {
        out.push(0);
    }
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// A choice of `kind` among values of `child_type`, each `values_per` words.
fn choice(kind: u32, child_type: u32, child_words: u32, values: &[u32]) -> Vec<u8> {
    let mut body = words(&[kind, 0, child_words * 4, child_type]);
    body.extend(words(values));
    pod(TYPE_CHOICE, &body)
}

fn property(key: u32, value: Vec<u8>) -> Vec<u8> {
    property_flagged(key, 0, value)
}

fn property_flagged(key: u32, flags: u32, value: Vec<u8>) -> Vec<u8> {
    let mut out = words(&[key, flags]);
    out.extend(value);
    out
}

/// 64-bit values as words (low first), for `choice` of TYPE_LONG.
fn longs(values: &[u64]) -> Vec<u32> {
    values
        .iter()
        .flat_map(|&value| [value as u32, (value >> 32) as u32])
        .collect()
}

/// The size a stream asks the screen's side for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// A monitor's stream: this size first (the screen's own), any other the screen's side has taken as well.
    Default(u32, u32),
    /// A virtual monitor's (Super Screen): exactly this size and refresh rate. mutter makes the virtual monitor at the
    /// size the stream agrees on, so a choice here would let it pick its own default (1280 x 720) instead.
    Exact {
        width: u32,
        height: u32,
        refresh: u32,
    },
}

/// What a stream is read for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The pictures alone (the pointer drawn into them, or not in them).
    Pictures,
    /// The pictures, and the pointer apart from them (its metadata, in the same buffers).
    PicturesAndPointer,
    /// The pointer alone: a stream of its own beside the pictures' (GNOME's own screen cast), whose pictures are not
    /// read.
    Pointer,
}

impl Reading {
    fn pointer(self) -> bool {
        self != Reading::Pictures
    }
}

/// The EnumFormat pod: raw video, these 32-bit formats, any size up to 8192 (or exactly the one asked for), up to 240
/// frames a second (a stream read for the pointer alone: at most POINTER_RATE).
fn enum_format(asked: Asked, reading: Reading) -> Vec<u8> {
    memory_format(asked, reading, false)
}

const SDR_TRANSFERS: &[u32] = &[TRANSFER_SRGB, TRANSFER_SRGB, TRANSFER_BT709, 0];
const SDR_PRIMARIES: &[u32] = &[PRIMARIES_BT709, PRIMARIES_BT709, 0];

fn request_color(body: &mut Vec<u8>, flags: u32, transfers: &[u32], primaries: &[u32]) {
    for (key, ids) in [
        (FORMAT_VIDEO_TRANSFER, transfers),
        (FORMAT_VIDEO_PRIMARIES, primaries),
    ] {
        let value = if ids.len() == 1 {
            pod(TYPE_ID, &words(ids))
        } else {
            choice(CHOICE_ENUM, TYPE_ID, 1, ids)
        };
        body.extend(property_flagged(key, flags, value));
    }
    body.extend(property(
        FORMAT_VIDEO_RANGE,
        choice(CHOICE_ENUM, TYPE_ID, 1, &[RANGE_FULL, RANGE_FULL, 0]),
    ));
}

// Only use local HDR conversion when the producer explicitly offers its transfer and primaries.
fn memory_format(asked: Asked, reading: Reading, hdr: bool) -> Vec<u8> {
    let mut body = raw_video();
    let (flags, transfers, primaries, layouts): (u32, &[u32], &[u32], &[u32]) = if hdr {
        (
            PROP_FLAG_MANDATORY,
            &[TRANSFER_PQ, TRANSFER_PQ, TRANSFER_HLG],
            &[PRIMARIES_BT2020],
            &[
                VIDEO_FORMAT_XRGB210,
                VIDEO_FORMAT_XRGB210,
                VIDEO_FORMAT_XBGR210,
                VIDEO_FORMAT_ARGB210,
                VIDEO_FORMAT_ABGR210,
                VIDEO_FORMAT_BGRX,
                VIDEO_FORMAT_BGRA,
                VIDEO_FORMAT_RGBX,
                VIDEO_FORMAT_RGBA,
            ],
        )
    } else {
        (
            0,
            SDR_TRANSFERS,
            SDR_PRIMARIES,
            &[
                VIDEO_FORMAT_BGRX,
                VIDEO_FORMAT_BGRX,
                VIDEO_FORMAT_BGRA,
                VIDEO_FORMAT_RGBX,
                VIDEO_FORMAT_RGBA,
            ],
        )
    };
    request_color(&mut body, flags, transfers, primaries);
    body.extend(property(
        FORMAT_VIDEO_FORMAT,
        choice(CHOICE_ENUM, TYPE_ID, 1, layouts),
    ));
    body.extend(size_and_rate(asked, reading));
    pod(TYPE_OBJECT, &body)
}

/// An EnumFormat pod for pictures as DMA-BUFs: `format` in one of `modifiers` (the layouts the GPU imports; the screen's
/// side chooses), size and frame rate as `enum_format`'s.
fn enum_format_dmabuf(asked: Asked, reading: Reading, format: u32, modifiers: &[u64]) -> Vec<u8> {
    let mut body = raw_video();
    request_color(&mut body, 0, SDR_TRANSFERS, SDR_PRIMARIES);
    body.extend(property(
        FORMAT_VIDEO_FORMAT,
        pod(TYPE_ID, &words(&[format])),
    ));
    // An enumeration's first value is its default.
    let mut values = vec![modifiers.first().copied().unwrap_or_default()];
    values.extend_from_slice(modifiers);
    body.extend(property_flagged(
        FORMAT_VIDEO_MODIFIER,
        PROP_FLAG_MANDATORY | PROP_FLAG_DONT_FIXATE,
        choice(CHOICE_ENUM, TYPE_LONG, 2, &longs(&values)),
    ));
    body.extend(size_and_rate(asked, reading));
    pod(TYPE_OBJECT, &body)
}

/// The start of an EnumFormat object's body: raw video.
fn raw_video() -> Vec<u8> {
    let mut body = words(&[TYPE_OBJECT_FORMAT, PARAM_ENUM_FORMAT]);
    body.extend(property(
        FORMAT_MEDIA_TYPE,
        pod(TYPE_ID, &words(&[MEDIA_TYPE_VIDEO])),
    ));
    body.extend(property(
        FORMAT_MEDIA_SUBTYPE,
        pod(TYPE_ID, &words(&[MEDIA_SUBTYPE_RAW])),
    ));
    body
}

/// The size and frame rate properties of an EnumFormat (see `enum_format`).
fn size_and_rate(asked: Asked, reading: Reading) -> Vec<u8> {
    let mut body = Vec::new();
    match asked {
        Asked::Default(width, height) => body.extend(property(
            FORMAT_VIDEO_SIZE,
            choice(
                CHOICE_RANGE,
                TYPE_RECTANGLE,
                2,
                &[width.max(1), height.max(1), 1, 1, 8192, 8192],
            ),
        )),
        Asked::Exact { width, height, .. } => body.extend(property(
            FORMAT_VIDEO_SIZE,
            pod(TYPE_RECTANGLE, &words(&[width.max(1), height.max(1)])),
        )),
    }
    // Negotiate the capture ceiling once. A compositor that accepts our default
    // must be able to deliver a later high-FPS request on this same stream.
    let preferred = match (asked, reading) {
        (_, Reading::Pointer) => POINTER_RATE,
        (Asked::Exact { refresh, .. }, _) => refresh.clamp(1, 240),
        (Asked::Default(..), _) => 240,
    };
    body.extend(property(
        FORMAT_VIDEO_FRAMERATE,
        choice(CHOICE_RANGE, TYPE_FRACTION, 2, &[preferred, 1, 0, 1, 240, 1]),
    ));
    // mutter gives a virtual monitor the refresh rate of the stream's highest frame rate.
    if let Asked::Exact { refresh, .. } = asked {
        body.extend(property(
            FORMAT_VIDEO_MAX_FRAMERATE,
            pod(TYPE_FRACTION, &words(&[refresh.clamp(1, 240), 1])),
        ));
    } else if reading == Reading::Pointer {
        body.extend(property(
            FORMAT_VIDEO_MAX_FRAMERATE,
            choice(
                CHOICE_RANGE,
                TYPE_FRACTION,
                2,
                &[POINTER_RATE, 1, 1, 1, POINTER_RATE, 1],
            ),
        ));
    }
    body
}

/// The Buffers pod for pictures as DMA-BUFs (the screen's side gives memory otherwise).
fn dmabuf_buffers_param() -> Vec<u8> {
    buffers_param(1 << DATA_DMA_BUF)
}

/// The Buffers pod asking for buffers in memory again (shared or mapped), after DMA-BUFs: PipeWire keeps a param kind
/// until it is given anew, and buffers of DMA-BUFs asked for a format in memory fail to be made.
fn memory_buffers_param() -> Vec<u8> {
    buffers_param(1 << DATA_MEM_PTR | 1 << DATA_MEM_FD)
}

fn buffers_param(data_types: u32) -> Vec<u8> {
    let mut body = words(&[TYPE_OBJECT_PARAM_BUFFERS, PARAM_BUFFERS]);
    body.extend(property(
        PARAM_BUFFERS_DATA_TYPE,
        choice(CHOICE_FLAGS, TYPE_INT, 1, &[data_types]),
    ));
    pod(TYPE_OBJECT, &body)
}

/// The Meta pod asking for the pointer's metadata: room for a bitmap of 64 x 64 by default, up to 1024 x 1024. The
/// screen's side offers one size (mutter: room for 384 x 384), which must fall in this range or no pointer meta comes;
/// shapes larger than POINTER_MAX are passed over when read.
fn cursor_meta_param() -> Vec<u8> {
    let size = |side: u32| (CURSOR_META + BITMAP_META) as u32 + side * side * 4;
    let mut body = words(&[TYPE_OBJECT_PARAM_META, PARAM_META]);
    body.extend(property(
        PARAM_META_TYPE,
        pod(TYPE_ID, &words(&[META_CURSOR])),
    ));
    body.extend(property(
        PARAM_META_SIZE,
        choice(CHOICE_RANGE, TYPE_INT, 1, &[size(64), size(1), size(1024)]),
    ));
    pod(TYPE_OBJECT, &body)
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The first value of a pod (a choice's default) as words: (its type, its body).
fn first_value(value_type: u32, body: &[u8]) -> Option<(u32, &[u8])> {
    if value_type == TYPE_CHOICE {
        let child_size = word(body, 8)? as usize;
        let child_type = word(body, 12)?;
        Some((child_type, body.get(16..16 + child_size)?))
    } else {
        Some((value_type, body))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VideoFormat {
    layout: u32,
    width: u32,
    height: u32,
    hdr: Option<hdr::Transfer>,
    rate: Option<(u32, u32)>,
}

/// The video format and size of a Format pod (`pod`: its header and body).
fn parse_format(pod: &[u8]) -> Option<VideoFormat> {
    let size = word(pod, 0)? as usize;
    if word(pod, 4)? != TYPE_OBJECT || pod.len() < 8 + size {
        return None;
    }
    let body = &pod[8..8 + size];
    let (mut format, mut extent) = (None, None);
    let (mut fixed_rate, mut max_rate) = (None, None);
    let (mut transfer, mut primaries, mut range) = (0, 0, 0);
    let mut at = 8;
    while at + 16 <= body.len() {
        let key = word(body, at)?;
        let value_size = word(body, at + 8)? as usize;
        let value_type = word(body, at + 12)?;
        let value = body.get(at + 16..at + 16 + value_size)?;
        match (key, first_value(value_type, value)) {
            (FORMAT_VIDEO_FRAMERATE | FORMAT_VIDEO_MAX_FRAMERATE, Some((TYPE_FRACTION, fraction)))
                if value_type != TYPE_CHOICE || word(value, 0) == Some(0) =>
            {
                let pair = (word(fraction, 0)?, word(fraction, 4)?);
                if pair.0 != 0 && pair.1 != 0 {
                    if key == FORMAT_VIDEO_FRAMERATE { fixed_rate = Some(pair); } else { max_rate = Some(pair); }
                }
            }
            (FORMAT_VIDEO_FORMAT, Some((TYPE_ID, value))) => format = word(value, 0),
            (FORMAT_VIDEO_TRANSFER, Some((TYPE_ID, value))) => transfer = word(value, 0)?,
            (FORMAT_VIDEO_PRIMARIES, Some((TYPE_ID, value))) => primaries = word(value, 0)?,
            (FORMAT_VIDEO_RANGE, Some((TYPE_ID, value))) => range = word(value, 0)?,
            (FORMAT_VIDEO_TRANSFER | FORMAT_VIDEO_PRIMARIES | FORMAT_VIDEO_RANGE, _) => {
                return None;
            }
            (FORMAT_VIDEO_SIZE, Some((TYPE_RECTANGLE, value))) => {
                extent = Some((word(value, 0)?, word(value, 4)?))
            }
            _ => {}
        }
        at += 16 + value_size.div_ceil(8) * 8;
    }
    let (width, height) = extent?;
    let layout = format?;
    let rgb8 = matches!(
        layout,
        VIDEO_FORMAT_BGRX | VIDEO_FORMAT_BGRA | VIDEO_FORMAT_RGBX | VIDEO_FORMAT_RGBA
    );
    let rgb10 = matches!(
        layout,
        VIDEO_FORMAT_XRGB210 | VIDEO_FORMAT_XBGR210 | VIDEO_FORMAT_ARGB210 | VIDEO_FORMAT_ABGR210
    );
    if !matches!(range, 0 | RANGE_FULL) {
        return None;
    }
    let hdr = match (transfer, primaries) {
        (0 | TRANSFER_SRGB | TRANSFER_BT709, 0 | PRIMARIES_BT709) if rgb8 => None,
        (TRANSFER_PQ, PRIMARIES_BT2020) if rgb8 || rgb10 => Some(hdr::Transfer::Pq),
        (TRANSFER_HLG, PRIMARIES_BT2020) if rgb8 || rgb10 => Some(hdr::Transfer::Hlg),
        _ => return None,
    };
    Some(VideoFormat {
        layout,
        width,
        height,
        hdr,
        rate: fixed_rate.or(max_rate),
    })
}

/// The modifier of a Format pod (a DMA-BUF's layout; its choice's default where not fixated yet): None for pictures in
/// memory.
fn parse_modifier(pod: &[u8]) -> Option<u64> {
    let size = word(pod, 0)? as usize;
    if word(pod, 4)? != TYPE_OBJECT || pod.len() < 8 + size {
        return None;
    }
    let body = &pod[8..8 + size];
    let mut at = 8;
    while at + 16 <= body.len() {
        let key = word(body, at)?;
        let value_size = word(body, at + 8)? as usize;
        let value_type = word(body, at + 12)?;
        let value = body.get(at + 16..at + 16 + value_size)?;
        if key == FORMAT_VIDEO_MODIFIER
            && let Some((TYPE_LONG, value)) = first_value(value_type, value)
        {
            return Some(u64::from(word(value, 0)?) | u64::from(word(value, 4)?) << 32);
        }
        at += 16 + value_size.div_ceil(8) * 8;
    }
    None
}

/// The latest frame, copied out of PipeWire's buffer (a DMA-BUF: its planes, on descriptors of the frame's own).
#[derive(Default)]
pub struct Frame {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    /// spa_video_format: BGRx, BGRA, RGBx or RGBA.
    pub format: u32,
    hdr: Option<hdr::Transfer>,
    /// Counts the frames that came.
    pub sequence: u64,
    /// When it came (`qpc_now`).
    pub arrived_qpc: i64,
    /// A DMA-BUF picture instead of pixels (none then), until a `next` takes it.
    pub dmabuf: Option<DmaBuf>,
}

impl Frame {
    // Convert only the newest requested frame, once for both snapshots and the encoder.
    fn normalize_hdr(&mut self) {
        if let Some(transfer) = self.hdr.take() {
            for row in self
                .pixels
                .chunks_mut(self.stride.max(1))
                .take(self.height as usize)
            {
                let len = row.len().min(self.width as usize * 4);
                transfer.convert(&mut row[..len], self.format);
            }
            self.format = VIDEO_FORMAT_BGRX;
        }
    }
}

/// The frame, and the DMA-BUF buffers held from PipeWire: the newest (its picture not taken yet), the one taken last,
/// and those to go back (queued by `next` under the thread loop's lock).
#[derive(Default)]
struct Latest {
    frame: Frame,
    newest: Option<NonNull<PwBuffer>>,
    taken: Option<NonNull<PwBuffer>>,
    giving_back: Vec<NonNull<PwBuffer>>,
}

/// The pointer's shape from the metadata: B, G, R, A rows (premultiplied, as the compositors give it).
#[derive(Clone, PartialEq, Eq)]
pub struct PointerImage {
    pub width: u32,
    pub height: u32,
    pub hot_x: i32,
    pub hot_y: i32,
    pub bgra: Vec<u8>,
}

/// What the metadata told of the pointer since it was last taken.
#[derive(Default)]
struct Pointer {
    shape: Option<PointerImage>,
    shape_new: bool,
    visible: Option<bool>,
    visible_new: bool,
}

/// What the stream's callbacks (on PipeWire's thread) share with the capture's thread.
struct Shared {
    api: *const Api,
    stream: Opaque,
    /// With the pointer: its meta asked for and read. The pointer alone: the pictures not read.
    reading: Reading,
    pointer: Mutex<Pointer>,
    /// The format PipeWire chose, including the source colour description.
    format: Mutex<Option<VideoFormat>>,
    /// Its modifier where the pictures come as DMA-BUFs.
    modifier: Mutex<Option<u64>>,
    /// Buffers of DMA-BUFs were asked for on this stream (a format in memory then asks for buffers in memory).
    dmabuf_asked: AtomicBool,
    state: AtomicI32,
    error: Mutex<Option<String>>,
    frame: Mutex<Latest>,
    arrived: Condvar,
}

unsafe extern "C" fn on_state(data: *mut c_void, _old: c_int, state: c_int, error: *const c_char) {
    let shared = unsafe { &*data.cast::<Shared>() };
    shared.state.store(state, Ordering::Relaxed);
    if state == STREAM_STATE_ERROR {
        let text = if error.is_null() {
            "the stream failed".into()
        } else {
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        };
        if let Ok(mut error) = shared.error.lock() {
            *error = Some(text);
        }
        // Under the frame's lock, so a waiter cannot miss it.
        let _frame = shared.frame.lock();
        shared.arrived.notify_all();
    }
}

unsafe extern "C" fn on_param(data: *mut c_void, id: u32, param: *const SpaPod) {
    let shared = unsafe { &*data.cast::<Shared>() };
    if id != PARAM_FORMAT || param.is_null() {
        return;
    }
    let size = unsafe { (*param).size } as usize;
    let bytes = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), 8 + size) };
    let modifier = parse_modifier(bytes);
    let agreed = parse_format(bytes).filter(|format| format.hdr.is_none() || modifier.is_none());
    if let Ok(mut format) = shared.format.lock() {
        *format = agreed;
    }
    const UNSUPPORTED: &str = "unsupported screen pixel format or colour description";
    if let Ok(mut error) = shared.error.lock() {
        if agreed.is_none() && error.is_none() {
            *error = Some(UNSUPPORTED.into());
        } else if agreed.is_some() && error.as_deref() == Some(UNSUPPORTED) {
            *error = None;
        }
    }
    if let Ok(mut agreed) = shared.modifier.lock() {
        *agreed = modifier;
    }
    // With the format agreed: buffers of DMA-BUFs for a format with a modifier (in memory again for one without, once
    // DMA-BUFs were asked for), and the pointer's metadata (as PipeWire's own examples ask for them).
    let mut asked = Vec::new();
    if modifier.is_some() {
        asked.push(dmabuf_buffers_param());
        shared.dmabuf_asked.store(true, Ordering::Relaxed);
    } else if agreed.is_some_and(|format| format.hdr.is_some())
        || shared.dmabuf_asked.load(Ordering::Relaxed)
    {
        asked.push(memory_buffers_param());
    }
    if shared.reading.pointer() {
        asked.push(cursor_meta_param());
    }
    if !asked.is_empty() {
        let api = unsafe { &*shared.api };
        let mut params: Vec<*const SpaPod> =
            asked.iter().map(|param| param.as_ptr().cast()).collect();
        unsafe {
            (api.stream_update_params)(shared.stream, params.as_mut_ptr(), params.len() as u32)
        };
    }
    // Under the frame's lock, so a waiter for the size cannot miss it.
    let _frame = shared.frame.lock();
    shared.arrived.notify_all();
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    let shared = unsafe { &*data.cast::<Shared>() };
    let api = unsafe { &*shared.api };
    let buffer = unsafe { (api.stream_dequeue_buffer)(shared.stream) };
    if buffer.is_null() {
        return;
    }
    let spa = unsafe { &*(*buffer).buffer };
    if shared.reading.pointer() {
        read_pointer(shared, spa);
    }
    let format = shared.format.lock().ok().and_then(|format| *format);
    if shared.reading != Reading::Pointer
        && spa.n_datas > 0
        && let Some(VideoFormat {
            layout: format,
            width,
            height,
            hdr,
            ..
        }) = format
    {
        let data = unsafe { &*spa.datas };
        let chunk = unsafe { &*data.chunk };
        // A DMA-BUF's buffer is held (the newest); one without memory here, an empty one (nothing changed, or only
        // the pointer moved) or one marked not to be used is passed over.
        if data.type_ == DATA_DMA_BUF {
            if chunk.size > 0
                && chunk.flags & CHUNK_FLAG_CORRUPTED == 0
                && hold(shared, buffer, spa, (format, width, height))
            {
                return;
            }
        } else if !data.data.is_null() && chunk.size > 0 && chunk.flags & CHUNK_FLAG_CORRUPTED == 0
        {
            let stride = if chunk.stride > 0 {
                chunk.stride as usize
            } else {
                width as usize * 4
            };
            let start = chunk.offset as usize % data.maxsize.max(1) as usize;
            let length = (chunk.size as usize).min(data.maxsize as usize - start);
            let bytes =
                unsafe { std::slice::from_raw_parts(data.data.cast::<u8>().add(start), length) };
            if let Ok(mut latest) = shared.frame.lock() {
                let frame = &mut latest.frame;
                frame.pixels.clear();
                frame.pixels.extend_from_slice(bytes);
                frame.width = width;
                frame.height = height;
                frame.stride = stride;
                frame.format = format;
                frame.hdr = hdr;
                frame.dmabuf = None;
                frame.sequence += 1;
                frame.arrived_qpc = crate::qpc_now();
                shared.arrived.notify_all();
            }
        }
    }
    unsafe { (api.stream_queue_buffer)(shared.stream, buffer) };
}

/// DRM's format of a spa_video_format's pictures (gpu.rs).
fn drm_format(format: u32) -> Option<u32> {
    match format {
        VIDEO_FORMAT_BGRX => Some(crate::gpu::DRM_FORMAT_XRGB8888),
        VIDEO_FORMAT_BGRA => Some(crate::gpu::DRM_FORMAT_ARGB8888),
        VIDEO_FORMAT_RGBX => Some(crate::gpu::DRM_FORMAT_XBGR8888),
        VIDEO_FORMAT_RGBA => Some(crate::gpu::DRM_FORMAT_ABGR8888),
        _ => None,
    }
}

/// Holds a DMA-BUF picture's buffer as the newest (the newest before it goes back), its planes on descriptors of the
/// frame's own. False where its planes cannot be taken (then it goes back).
fn hold(
    shared: &Shared,
    buffer: *mut PwBuffer,
    spa: &SpaBuffer,
    (format, width, height): (u32, u32, u32),
) -> bool {
    let (Some(buffer), Some(fourcc), Some(modifier)) = (
        NonNull::new(buffer),
        drm_format(format),
        shared.modifier.lock().ok().and_then(|agreed| *agreed),
    ) else {
        return false;
    };
    let datas = unsafe { std::slice::from_raw_parts(spa.datas, spa.n_datas.min(4) as usize) };
    let mut planes = Vec::with_capacity(datas.len());
    for data in datas {
        if data.type_ != DATA_DMA_BUF || data.fd < 0 || data.chunk.is_null() {
            return false;
        }
        let chunk = unsafe { &*data.chunk };
        // PipeWire's descriptor stays PipeWire's: the frame's is a copy, open as long as the frame needs it.
        let Ok(fd) = unsafe { BorrowedFd::borrow_raw(data.fd as c_int) }.try_clone_to_owned()
        else {
            return false;
        };
        planes.push(DmaPlane {
            fd,
            offset: chunk.offset,
            stride: if chunk.stride > 0 {
                chunk.stride as u32
            } else {
                width * 4
            },
        });
    }
    let Ok(mut latest) = shared.frame.lock() else {
        return false;
    };
    let before = latest.newest.replace(buffer);
    let frame = &mut latest.frame;
    frame.pixels.clear();
    frame.width = width;
    frame.height = height;
    frame.stride = planes.first().map_or(0, |plane| plane.stride as usize);
    frame.format = format;
    frame.hdr = None;
    frame.dmabuf = Some(DmaBuf {
        planes,
        width,
        height,
        fourcc,
        modifier,
    });
    frame.sequence += 1;
    frame.arrived_qpc = crate::qpc_now();
    shared.arrived.notify_all();
    drop(latest);
    // On PipeWire's thread, under its lock: the one held before (never taken) goes back at once.
    if let Some(before) = before {
        let api = unsafe { &*shared.api };
        unsafe { (api.stream_queue_buffer)(shared.stream, before.as_ptr()) };
    }
    true
}

/// A buffer PipeWire takes away (the format changed, the stream ends): no longer held.
unsafe extern "C" fn on_remove_buffer(data: *mut c_void, buffer: *mut PwBuffer) {
    let shared = unsafe { &*data.cast::<Shared>() };
    let gone = NonNull::new(buffer);
    if let Ok(mut latest) = shared.frame.lock() {
        if latest.newest == gone {
            latest.newest = None;
        }
        if latest.taken == gone {
            latest.taken = None;
        }
        latest.giving_back.retain(|&held| Some(held) != gone);
    }
}

/// The pointer's metadata in a buffer: a new shape (its bitmap), or hidden (a bitmap of no size). A cursor id of 0, or
/// no bitmap, tells nothing new of the shape.
fn read_pointer(shared: &Shared, spa: &SpaBuffer) {
    if spa.metas.is_null() {
        return;
    }
    let metas =
        unsafe { std::slice::from_raw_parts(spa.metas.cast::<SpaMeta>(), spa.n_metas as usize) };
    for meta in metas {
        if meta.type_ != META_CURSOR || meta.data.is_null() || (meta.size as usize) < CURSOR_META {
            continue;
        }
        let bytes =
            unsafe { std::slice::from_raw_parts(meta.data.cast::<u8>(), meta.size as usize) };
        let int = |at: usize| word(bytes, at).map(|value| value as i32);
        let (Some(id), Some(hot_x), Some(hot_y), Some(bitmap)) =
            (word(bytes, 0), int(16), int(20), word(bytes, 24))
        else {
            continue;
        };
        let bitmap = bitmap as usize;
        if id == 0 || bitmap < CURSOR_META || bitmap + BITMAP_META > bytes.len() {
            continue;
        }
        let (Some(format), Some(width), Some(height), Some(stride), Some(offset)) = (
            word(bytes, bitmap),
            word(bytes, bitmap + 4),
            word(bytes, bitmap + 8),
            int(bitmap + 12),
            word(bytes, bitmap + 16),
        ) else {
            continue;
        };
        let Ok(mut pointer) = shared.pointer.lock() else {
            return;
        };
        if width == 0 || height == 0 {
            if pointer.visible != Some(false) {
                pointer.visible = Some(false);
                pointer.visible_new = true;
            }
            continue;
        }
        let stride = if stride > 0 {
            stride as usize
        } else {
            width as usize * 4
        };
        let start = bitmap + offset as usize;
        let end = start + stride * (height as usize - 1) + width as usize * 4;
        let order = match format {
            VIDEO_FORMAT_RGBA => [2, 1, 0, 3],
            VIDEO_FORMAT_BGRA => [0, 1, 2, 3],
            VIDEO_FORMAT_ARGB => [3, 2, 1, 0],
            VIDEO_FORMAT_ABGR => [1, 2, 3, 0],
            _ => continue,
        };
        if width > POINTER_MAX || height > POINTER_MAX || end > bytes.len() {
            continue;
        }
        let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
        for row in 0..height as usize {
            let line = &bytes[start + row * stride..start + row * stride + width as usize * 4];
            for pixel in line.as_chunks::<4>().0 {
                bgra.extend(order.map(|index| pixel[index]));
            }
        }
        let image = PointerImage {
            width,
            height,
            hot_x,
            hot_y,
            bgra,
        };
        if pointer.shape.as_ref() != Some(&image) {
            pointer.shape = Some(image);
            pointer.shape_new = true;
        }
        if pointer.visible != Some(true) {
            pointer.visible = Some(true);
            pointer.visible_new = true;
        }
    }
}

static EVENTS: StreamEvents = StreamEvents {
    version: 0,
    destroy: None,
    state_changed: Some(on_state),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param),
    add_buffer: None,
    remove_buffer: Some(on_remove_buffer),
    process: Some(on_process),
    drained: None,
};

/// A running stream of the portal's node.
pub struct Stream {
    api: Box<Api>,
    thread_loop: Opaque,
    context: Opaque,
    core: Opaque,
    shared: Box<Shared>,
    _hook: Box<SpaHook>,
    /// What it asked for (to ask again in memory, `memory_only`).
    asked: Asked,
    reading: Reading,
}

// The raw pointers are PipeWire's, used under its thread loop's lock.
unsafe impl Send for Stream {}

impl Stream {
    /// Connects to the portal's PipeWire (`fd`, from OpenPipeWireRemote) and streams `node` at the size `asked`, read
    /// for `reading`: with the pointer, the screen's side gives it as metadata (its shape is read; the pictures have
    /// none). `dmabuf`: the formats to ask for first as DMA-BUFs, each with the layouts (modifiers) the GPU imports
    /// (none: pictures in memory only).
    pub fn open(
        fd: std::os::fd::OwnedFd,
        node: u32,
        asked: Asked,
        reading: Reading,
        dmabuf: &[(u32, Vec<u64>)],
    ) -> Result<Stream, String> {
        use std::os::fd::IntoRawFd;
        let api = Box::new(Api::open()?);
        unsafe { (api.init)(std::ptr::null_mut(), std::ptr::null_mut()) };
        let thread_loop =
            unsafe { (api.thread_loop_new)(c"queqiao-pipewire".as_ptr(), std::ptr::null()) };
        if thread_loop.is_null() {
            return Err("PipeWire: no thread loop".into());
        }
        let context = unsafe {
            (api.context_new)(
                (api.thread_loop_get_loop)(thread_loop),
                std::ptr::null_mut(),
                0,
            )
        };
        if context.is_null() {
            unsafe { (api.thread_loop_destroy)(thread_loop) };
            return Err("PipeWire: no context".into());
        }
        let mut shared = Box::new(Shared {
            api: &*api,
            stream: std::ptr::null_mut(),
            reading,
            pointer: Mutex::new(Pointer::default()),
            format: Mutex::new(None),
            modifier: Mutex::new(None),
            dmabuf_asked: AtomicBool::new(false),
            state: AtomicI32::new(0),
            error: Mutex::new(None),
            frame: Mutex::new(Latest::default()),
            arrived: Condvar::new(),
        });
        let mut hook = Box::new(SpaHook([0; 8]));
        let made = (|| {
            if unsafe { (api.thread_loop_start)(thread_loop) } < 0 {
                return Err("PipeWire: the thread loop did not start".to_string());
            }
            unsafe { (api.thread_loop_lock)(thread_loop) };
            let result = (|| {
                // The portal's connection: PipeWire takes the descriptor over.
                let core = unsafe {
                    (api.context_connect_fd)(context, fd.into_raw_fd(), std::ptr::null_mut(), 0)
                };
                if core.is_null() {
                    return Err("PipeWire: the portal's connection was refused".to_string());
                }
                let properties =
                    CString::new("media.type=Video media.category=Capture media.role=Screen")
                        .unwrap();
                let name = if reading == Reading::Pointer {
                    c"queqiao-pointer"
                } else {
                    c"queqiao-screen"
                };
                let stream = unsafe {
                    (api.stream_new)(
                        core,
                        name.as_ptr(),
                        (api.properties_new_string)(properties.as_ptr()),
                    )
                };
                if stream.is_null() {
                    return Err("PipeWire: no stream".to_string());
                }
                shared.stream = stream;
                unsafe {
                    (api.stream_add_listener)(
                        stream,
                        &mut *hook,
                        &EVENTS,
                        (&mut *shared as *mut Shared).cast(),
                    )
                };
                // DMA-BUFs first (in the order given), then memory.
                let mut formats: Vec<Vec<u8>> = dmabuf
                    .iter()
                    .filter(|(_, modifiers)| !modifiers.is_empty())
                    .map(|(format, modifiers)| {
                        enum_format_dmabuf(asked, reading, *format, modifiers)
                    })
                    .collect();
                formats.push(enum_format(asked, reading));
                formats.push(memory_format(asked, reading, true));
                let mut params: Vec<*const SpaPod> = formats
                    .iter()
                    .map(|format| format.as_ptr().cast())
                    .collect();
                let connected = unsafe {
                    (api.stream_connect)(
                        stream,
                        DIRECTION_INPUT,
                        node,
                        STREAM_FLAG_AUTOCONNECT | STREAM_FLAG_MAP_BUFFERS,
                        params.as_mut_ptr(),
                        params.len() as u32,
                    )
                };
                if connected < 0 {
                    return Err(format!(
                        "PipeWire: connecting the stream failed ({connected})"
                    ));
                }
                Ok(core)
            })();
            unsafe { (api.thread_loop_unlock)(thread_loop) };
            result
        })();
        match made {
            Ok(core) => Ok(Stream {
                api,
                thread_loop,
                context,
                core,
                shared,
                _hook: hook,
                asked,
                reading,
            }),
            Err(error) => {
                unsafe {
                    (api.thread_loop_stop)(thread_loop);
                    (api.context_destroy)(context);
                    (api.thread_loop_destroy)(thread_loop);
                }
                Err(error)
            }
        }
    }

    /// Waits up to `wait` for the format PipeWire and the screen's side agree on: the size of the pictures to come
    /// (none may come for a while: a still screen sends none on some desktops).
    pub fn size(&self, wait: Duration) -> Result<Option<(u32, u32)>, String> {
        let until = Instant::now() + wait;
        let mut frame = self
            .shared
            .frame
            .lock()
            .map_err(|_| "PipeWire: poisoned".to_string())?;
        loop {
            if let Some(error) = self
                .shared
                .error
                .lock()
                .ok()
                .and_then(|error| error.clone())
            {
                return Err(format!("PipeWire: {error}"));
            }
            if let Some(VideoFormat { width, height, .. }) =
                self.shared.format.lock().ok().and_then(|format| *format)
            {
                return Ok(Some((width, height)));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            frame = self
                .shared
                .arrived
                .wait_timeout(frame, left)
                .map_err(|_| "PipeWire: poisoned".to_string())?
                .0;
        }
    }

    /// Asks for the pictures in memory from now on (the GPU could not take the DMA-BUFs): the screen's side agrees on a
    /// format again; DMA-BUFs on their way still come first.
    pub fn memory_only(&self) -> Result<(), String> {
        let formats = [
            enum_format(self.asked, self.reading),
            memory_format(self.asked, self.reading, true),
        ];
        let mut params = formats.each_ref().map(|p| p.as_ptr().cast::<SpaPod>());
        let api = &self.api;
        unsafe { (api.thread_loop_lock)(self.thread_loop) };
        let code = unsafe {
            (api.stream_update_params)(self.shared.stream, params.as_mut_ptr(), params.len() as u32)
        };
        unsafe { (api.thread_loop_unlock)(self.thread_loop) };
        if code < 0 {
            return Err(format!(
                "PipeWire: asking for pictures in memory failed ({code})"
            ));
        }
        Ok(())
    }

    /// The layout (modifier) of the pictures where they come as DMA-BUFs; None: in memory.
    pub fn modifier(&self) -> Option<u64> {
        self.shared.modifier.lock().ok().and_then(|agreed| *agreed)
    }

    pub fn frame_rate(&self) -> Option<f64> {
        let (n, d) = self.shared.format.lock().ok()?.as_ref()?.rate?;
        Some(f64::from(n) / f64::from(d))
    }

    /// A new pointer shape from the metadata since it was last taken.
    pub fn take_pointer_shape(&self) -> Option<PointerImage> {
        let mut pointer = self.shared.pointer.lock().ok()?;
        if !pointer.shape_new {
            return None;
        }
        pointer.shape_new = false;
        pointer.shape.clone()
    }

    /// The pointer's visibility from the metadata, when it changed since it was last taken.
    pub fn take_pointer_visible(&self) -> Option<bool> {
        let mut pointer = self.shared.pointer.lock().ok()?;
        if !pointer.visible_new {
            return None;
        }
        pointer.visible_new = false;
        pointer.visible
    }

    /// Waits up to `wait` for a frame newer than `after` (a sequence number) and hands it to `take`. A DMA-BUF picture
    /// `take` takes out of the frame keeps its buffer held until the next one is taken.
    pub fn next<T>(
        &self,
        after: u64,
        wait: Duration,
        take: impl FnOnce(&mut Frame) -> T,
    ) -> Result<Option<T>, String> {
        let until = Instant::now() + wait;
        let mut latest = self
            .shared
            .frame
            .lock()
            .map_err(|_| "PipeWire: poisoned".to_string())?;
        let taken = loop {
            if let Some(error) = self
                .shared
                .error
                .lock()
                .ok()
                .and_then(|error| error.clone())
            {
                return Err(format!("PipeWire: {error}"));
            }
            if latest.frame.sequence > after {
                latest.frame.normalize_hdr();
                let taken = take(&mut latest.frame);
                if latest.frame.dmabuf.is_none()
                    && let Some(newest) = latest.newest.take()
                    && let Some(before) = latest.taken.replace(newest)
                {
                    latest.giving_back.push(before);
                }
                break Some(taken);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break None;
            }
            latest = self
                .shared
                .arrived
                .wait_timeout(latest, left)
                .map_err(|_| "PipeWire: poisoned".to_string())?
                .0;
        };
        let giving_back = !latest.giving_back.is_empty();
        drop(latest);
        if giving_back {
            self.give_back();
        }
        Ok(taken)
    }

    /// Queues the buffers no longer held back to PipeWire, under its thread loop's lock (then the frame's, as on
    /// PipeWire's thread: a buffer it took away meanwhile is not among them).
    fn give_back(&self) {
        let api = &self.api;
        unsafe { (api.thread_loop_lock)(self.thread_loop) };
        if let Ok(mut latest) = self.shared.frame.lock() {
            for buffer in latest.giving_back.drain(..) {
                unsafe { (api.stream_queue_buffer)(self.shared.stream, buffer.as_ptr()) };
            }
        }
        unsafe { (api.thread_loop_unlock)(self.thread_loop) };
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let api = &self.api;
        unsafe {
            (api.thread_loop_lock)(self.thread_loop);
            if !self.shared.stream.is_null() {
                (api.stream_disconnect)(self.shared.stream);
                (api.stream_destroy)(self.shared.stream);
            }
            (api.core_disconnect)(self.core);
            (api.thread_loop_unlock)(self.thread_loop);
            (api.thread_loop_stop)(self.thread_loop);
            (api.context_destroy)(self.context);
            (api.thread_loop_destroy)(self.thread_loop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_hdr_is_mapped_before_a_snapshot_or_encoder_reads_it() {
        // Independent BT.2100 vectors for sRGB (170, 60, 200) at 203 nits reference white.
        for (transfer, rgb) in [
            (hdr::Transfer::Pq, [467u32, 343, 527]),
            (hdr::Transfer::Hlg, [568, 293, 699]),
        ] {
            for format in [VIDEO_FORMAT_XRGB210, VIDEO_FORMAT_XBGR210] {
                let [r, g, b] = rgb;
                let word = if format == VIDEO_FORMAT_XRGB210 {
                    r << 20 | g << 10 | b
                } else {
                    b << 20 | g << 10 | r
                };
                let mut frame = Frame {
                    width: 1,
                    height: 2,
                    stride: 8,
                    format,
                    hdr: Some(transfer),
                    ..Default::default()
                };
                for _ in 0..2 {
                    frame.pixels.extend_from_slice(&word.to_le_bytes());
                    frame.pixels.extend_from_slice(&[9; 4]);
                }
                frame.normalize_hdr();
                for row in frame.pixels.chunks_exact(8) {
                    assert!(
                        row[..3]
                            .iter()
                            .zip([200u8, 60, 170])
                            .all(|(v, e)| v.abs_diff(e) <= 2),
                        "{row:?}"
                    );
                    assert_eq!(&row[3..], &[255, 9, 9, 9, 9]);
                }
                let first = frame.pixels.clone();
                frame.normalize_hdr();
                assert_eq!(frame.format, VIDEO_FORMAT_BGRX);
                assert_eq!(frame.pixels, first);
            }
        }
    }

    #[test]
    fn explicit_colour_tags_determine_the_transfer() {
        let fixed = |layout, transfer, primaries| {
            let mut body = words(&[TYPE_OBJECT_FORMAT, PARAM_FORMAT]);
            body.extend(property(
                FORMAT_VIDEO_SIZE,
                pod(TYPE_RECTANGLE, &words(&[2, 1])),
            ));
            for (id, v) in [
                (FORMAT_VIDEO_FORMAT, layout),
                (FORMAT_VIDEO_TRANSFER, transfer),
                (FORMAT_VIDEO_PRIMARIES, primaries),
            ] {
                body.extend(property(id, pod(TYPE_ID, &words(&[v]))));
            }
            parse_format(&pod(TYPE_OBJECT, &body))
        };
        assert!(fixed(VIDEO_FORMAT_XRGB210, 0, 0).is_none());
        assert!(fixed(VIDEO_FORMAT_BGRA, TRANSFER_PQ, PRIMARIES_BT709).is_none());
        assert!(fixed(VIDEO_FORMAT_BGRA, TRANSFER_SRGB, PRIMARIES_BT2020).is_none());
        assert_eq!(
            fixed(VIDEO_FORMAT_BGRA, TRANSFER_PQ, PRIMARIES_BT2020)
                .unwrap()
                .hdr,
            Some(hdr::Transfer::Pq)
        );
        assert_eq!(
            fixed(VIDEO_FORMAT_XRGB210, TRANSFER_HLG, PRIMARIES_BT2020)
                .unwrap()
                .hdr,
            Some(hdr::Transfer::Hlg)
        );
    }

    #[test]
    fn the_format_pod_reads_back() {
        // A Format as PipeWire fixes it: BGRx, 1920x1080 (plain values), and the framerate as a choice.
        let mut body = words(&[TYPE_OBJECT_FORMAT, PARAM_FORMAT]);
        body.extend(property(
            FORMAT_MEDIA_TYPE,
            pod(TYPE_ID, &words(&[MEDIA_TYPE_VIDEO])),
        ));
        body.extend(property(
            FORMAT_VIDEO_FORMAT,
            pod(TYPE_ID, &words(&[VIDEO_FORMAT_BGRX])),
        ));
        body.extend(property(
            FORMAT_VIDEO_SIZE,
            pod(TYPE_RECTANGLE, &words(&[1920, 1080])),
        ));
        body.extend(property(
            FORMAT_VIDEO_FRAMERATE,
            choice(CHOICE_RANGE, TYPE_FRACTION, 2, &[60, 1, 0, 1, 240, 1]),
        ));
        assert_eq!(
            parse_format(&pod(TYPE_OBJECT, &body)),
            Some(VideoFormat {
                layout: VIDEO_FORMAT_BGRX,
                width: 1920,
                height: 1080,
                hdr: None,
                rate: None,
            })
        );
        // A negotiated variable-rate stream can advertise its maximum separately.
        body.extend(property(FORMAT_VIDEO_MAX_FRAMERATE, pod(TYPE_FRACTION, &words(&[144_000, 1001]))));
        assert_eq!(parse_format(&pod(TYPE_OBJECT, &body)).unwrap().rate, Some((144_000, 1001)));
        // Our EnumFormat reads back with the defaults first.
        assert_eq!(
            parse_format(&enum_format(Asked::Default(1280, 720), Reading::Pictures)),
            Some(VideoFormat {
                layout: VIDEO_FORMAT_BGRX,
                width: 1280,
                height: 720,
                hdr: None,
                rate: None,
            })
        );
    }

    /// The properties of an object pod: (key, value type, value body).
    fn properties(pod: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
        let size = word(pod, 0).unwrap() as usize;
        let body = &pod[8..8 + size];
        let mut found = Vec::new();
        let mut at = 8;
        while at + 16 <= body.len() {
            let key = word(body, at).unwrap();
            let value_size = word(body, at + 8).unwrap() as usize;
            let value_type = word(body, at + 12).unwrap();
            found.push((
                key,
                value_type,
                body[at + 16..at + 16 + value_size].to_vec(),
            ));
            at += 16 + value_size.div_ceil(8) * 8;
        }
        found
    }

    #[test]
    fn a_virtual_monitor_is_asked_for_at_exactly_its_size() {
        let format = enum_format(
            Asked::Exact {
                width: 2560,
                height: 1440,
                refresh: 60,
            },
            Reading::PicturesAndPointer,
        );
        assert_eq!(
            parse_format(&format),
            Some(VideoFormat {
                layout: VIDEO_FORMAT_BGRX,
                width: 2560,
                height: 1440,
                hdr: None,
                rate: Some((60, 1)),
            })
        );
        let properties = properties(&format);
        // The size a plain rectangle (no choice for the screen's side to fixate otherwise), the highest frame rate
        // the refresh rate.
        let size = properties
            .iter()
            .find(|(key, _, _)| *key == FORMAT_VIDEO_SIZE)
            .unwrap();
        assert_eq!(
            (size.1, size.2.clone()),
            (TYPE_RECTANGLE, words(&[2560, 1440]))
        );
        let max = properties
            .iter()
            .find(|(key, _, _)| *key == FORMAT_VIDEO_MAX_FRAMERATE)
            .unwrap();
        assert_eq!((max.1, max.2.clone()), (TYPE_FRACTION, words(&[60, 1])));
        // A monitor's stream offers a range and says nothing of the highest frame rate.
        let monitor = properties_of_default();
        assert!(
            monitor
                .iter()
                .any(|(key, kind, _)| *key == FORMAT_VIDEO_SIZE && *kind == TYPE_CHOICE)
        );
        assert!(
            monitor
                .iter()
                .all(|(key, _, _)| *key != FORMAT_VIDEO_MAX_FRAMERATE)
        );
    }

    fn properties_of_default() -> Vec<(u32, u32, Vec<u8>)> {
        properties(&enum_format(
            Asked::Default(1920, 1080),
            Reading::PicturesAndPointer,
        ))
    }

    #[test]
    fn both_buffer_paths_prefer_srgb_and_accept_untagged_desktops() {
        let size = Asked::Default(1920, 1080);
        for format in [
            enum_format(size, Reading::Pictures),
            enum_format_dmabuf(size, Reading::Pictures, VIDEO_FORMAT_BGRX, &[0]),
        ] {
            for (key, values) in [
                (FORMAT_VIDEO_TRANSFER, &[7, 7, 5, 0][..]),
                (FORMAT_VIDEO_PRIMARIES, &[1, 1, 0][..]),
            ] {
                let (_, kind, body) = properties(&format)
                    .into_iter()
                    .find(|p| p.0 == key)
                    .unwrap();
                assert_eq!(kind, TYPE_CHOICE);
                assert_eq!(&body[16..], words(values));
            }
        }
    }

    #[test]
    fn dmabufs_are_asked_for_in_the_gpus_layouts() {
        // NVIDIA's block-linear layouts, LINEAR last: the first is the default, then each one.
        let modifiers = [0x0300_0000_0060_6010, 0x0300_0000_0060_6015, 0];
        let format = enum_format_dmabuf(
            Asked::Default(1920, 1080),
            Reading::Pictures,
            VIDEO_FORMAT_BGRX,
            &modifiers,
        );
        assert_eq!(
            parse_format(&format),
            Some(VideoFormat {
                layout: VIDEO_FORMAT_BGRX,
                width: 1920,
                height: 1080,
                hdr: None,
                rate: None,
            })
        );
        assert_eq!(parse_modifier(&format), Some(0x0300_0000_0060_6010));
        // The modifier: mandatory, left to the screen's side to choose, an enumeration of 64-bit values.
        let size = word(&format, 0).unwrap() as usize;
        let body = &format[8..8 + size];
        let mut at = 8;
        let mut found = None;
        while at + 16 <= body.len() {
            let value_size = word(body, at + 8).unwrap() as usize;
            if word(body, at).unwrap() == FORMAT_VIDEO_MODIFIER {
                found = Some((
                    word(body, at + 4).unwrap(),
                    body[at + 16..at + 16 + value_size].to_vec(),
                ));
            }
            at += 16 + value_size.div_ceil(8) * 8;
        }
        let (flags, value) = found.unwrap();
        assert_eq!(flags, PROP_FLAG_MANDATORY | PROP_FLAG_DONT_FIXATE);
        assert_eq!(
            value,
            [
                words(&[CHOICE_ENUM, 0, 8, TYPE_LONG]),
                words(&longs(&[0x0300_0000_0060_6010])),
                words(&longs(&modifiers)),
            ]
            .concat()
        );
        // Pictures in memory name no layout; DMA-BUF buffers are asked for by their data type, and memory's again after.
        assert_eq!(
            parse_modifier(&enum_format(Asked::Default(1920, 1080), Reading::Pictures)),
            None
        );
        assert_eq!(
            memory_buffers_param(),
            pod(
                TYPE_OBJECT,
                &[
                    words(&[
                        TYPE_OBJECT_PARAM_BUFFERS,
                        PARAM_BUFFERS,
                        PARAM_BUFFERS_DATA_TYPE,
                        0
                    ]),
                    choice(CHOICE_FLAGS, TYPE_INT, 1, &[0b110]),
                ]
                .concat()
            )
        );
        assert_eq!(
            dmabuf_buffers_param(),
            pod(
                TYPE_OBJECT,
                &[
                    words(&[
                        TYPE_OBJECT_PARAM_BUFFERS,
                        PARAM_BUFFERS,
                        PARAM_BUFFERS_DATA_TYPE,
                        0
                    ]),
                    choice(CHOICE_FLAGS, TYPE_INT, 1, &[1 << DATA_DMA_BUF]),
                ]
                .concat()
            )
        );
    }

    #[test]
    fn a_fixed_modifier_reads_back() {
        // A Format as the screen's side fixes it: the modifier a plain long.
        let mut body = words(&[TYPE_OBJECT_FORMAT, PARAM_FORMAT]);
        body.extend(property(
            FORMAT_VIDEO_FORMAT,
            pod(TYPE_ID, &words(&[VIDEO_FORMAT_BGRA])),
        ));
        body.extend(property_flagged(
            FORMAT_VIDEO_MODIFIER,
            PROP_FLAG_MANDATORY,
            pod(TYPE_LONG, &words(&longs(&[0x0300_0000_0060_6015]))),
        ));
        body.extend(property(
            FORMAT_VIDEO_SIZE,
            pod(TYPE_RECTANGLE, &words(&[2560, 1440])),
        ));
        let format = pod(TYPE_OBJECT, &body);
        assert_eq!(
            parse_format(&format),
            Some(VideoFormat {
                layout: VIDEO_FORMAT_BGRA,
                width: 2560,
                height: 1440,
                hdr: None,
                rate: None,
            })
        );
        assert_eq!(parse_modifier(&format), Some(0x0300_0000_0060_6015));
        assert_eq!(
            drm_format(VIDEO_FORMAT_BGRA),
            Some(crate::gpu::DRM_FORMAT_ARGB8888)
        );
        assert_eq!(crate::gpu::DRM_FORMAT_XRGB8888, 0x3432_5258);
    }

    #[test]
    fn a_stream_for_the_pointer_alone_asks_for_few_buffers_a_second() {
        let format = enum_format(Asked::Default(1920, 1080), Reading::Pointer);
        assert_eq!(
            parse_format(&format),
            Some(VideoFormat {
                layout: VIDEO_FORMAT_BGRX,
                width: 1920,
                height: 1080,
                hdr: None,
                rate: None,
            })
        );
        let max = properties(&format)
            .into_iter()
            .find(|(key, _, _)| *key == FORMAT_VIDEO_MAX_FRAMERATE)
            .unwrap();
        // A range (the screen's side offers one from 1 to its refresh rate): POINTER_RATE first and at most.
        assert_eq!(max.1, TYPE_CHOICE);
        assert_eq!(
            max.2,
            [
                words(&[CHOICE_RANGE, 0, 8, TYPE_FRACTION]),
                words(&[POINTER_RATE, 1, 1, 1, POINTER_RATE, 1]),
            ]
            .concat()
        );
    }
}
