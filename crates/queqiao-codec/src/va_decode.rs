//! The viewer's VA-API decoder on Linux (Intel's and AMD's GPUs): H.264 (va_h264.rs) and H.265 (va_hevc.rs) are read
//! here, the driver decodes each picture, and it is copied into memory as the presenter takes it: NV12, or P010 for
//! 10 bits (the layout of `PictureFormat::P016`). One picture comes out per frame, in the order they are decoded, as
//! live screens are sent.
//!
//! A picture goes: its parameter sets and slice headers read, the reference pictures it names found (the codec
//! modules keep them, each in one of the session's surfaces), the parameters and slices handed to the driver into a
//! free surface, then the surface copied out (vaGetImage into an image of ours, or the surface mapped where the driver
//! cannot copy). A new sequence of another size or depth makes a new session at its keyframe.

use std::ffi::{c_int, c_uint, c_void};
use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::OnceLock;

use crate::VideoCodec;
use crate::linux_decode::{DecodedFrame, Picture, PictureFormat};
use crate::va::{self, Va};
use crate::va_h264::H264;
use crate::va_hevc::Hevc;
use crate::va_parse::Result;
use crate::va_sys as sys;

const VLD: sys::VAEntrypoint = sys::VAEntrypoint_VAEntrypointVLD;
const H264_PROFILES: [sys::VAProfile; 3] = [
    sys::VAProfile_VAProfileH264ConstrainedBaseline,
    sys::VAProfile_VAProfileH264Main,
    sys::VAProfile_VAProfileH264High,
];
/// Surfaces beyond the stream's reference pictures: the picture being decoded, and one spare.
const SPARE_SURFACES: u32 = 2;

/// What a stream needs of the decoder at a picture.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shape {
    /// The VA-API profiles that decode it, best first: the first the driver has is used.
    pub(crate) profiles: Vec<sys::VAProfile>,
    pub(crate) ten_bit: bool,
    /// The decoded picture's size, and the part shown (left, top, width, height).
    pub(crate) coded: (u32, u32),
    pub(crate) visible: (u32, u32, u32, u32),
    /// The reference pictures the stream may hold at once.
    pub(crate) references: u32,
    /// Whether the picture starts decoding afresh, so the shape may change there.
    pub(crate) keyframe: bool,
}

/// What a buffer's contents are: a parameter structure, or the bytes of a slice.
enum Contents<'a> {
    Value(Box<dyn Parameters>),
    Bytes(&'a [u8]),
}

/// A parameter structure, as the driver reads it.
trait Parameters {
    fn raw(&self) -> (*const c_void, usize);
}

impl<T: Copy> Parameters for T {
    fn raw(&self) -> (*const c_void, usize) {
        ((self as *const T).cast(), size_of::<T>())
    }
}

/// A buffer for vaRenderPicture.
pub(crate) struct Buffer<'a> {
    kind: sys::VABufferType,
    contents: Contents<'a>,
}

impl<'a> Buffer<'a> {
    /// A parameter structure of `kind`.
    pub(crate) fn of<T: Copy + 'static>(kind: sys::VABufferType, value: T) -> Buffer<'a> {
        Buffer {
            kind,
            contents: Contents::Value(Box::new(value)),
        }
    }

    /// A slice's bytes (its NAL unit, header on, start code off).
    pub(crate) fn data(kind: sys::VABufferType, bytes: &'a [u8]) -> Buffer<'a> {
        Buffer {
            kind,
            contents: Contents::Bytes(bytes),
        }
    }

    fn raw(&self) -> (*const c_void, usize) {
        match &self.contents {
            Contents::Value(value) => value.raw(),
            Contents::Bytes(bytes) => (bytes.as_ptr().cast(), bytes.len()),
        }
    }
}

/// A codec's reading of the stream and its reference pictures (va_h264.rs, va_hevc.rs).
pub(crate) trait Codec {
    /// An access unit's picture, read and waiting to be decoded.
    type Pending<'a>;
    /// Reads an access unit: its parameter sets kept, its picture (if any) to decode.
    fn read<'a>(&mut self, data: &'a [u8]) -> Result<Option<Self::Pending<'a>>>;
    /// The stream's shape at the picture.
    fn shape(&self, pending: &Self::Pending<'_>) -> Result<Shape>;
    /// The surfaces the reference pictures are in (the picture goes into another).
    fn held(&self) -> Vec<sys::VASurfaceID>;
    /// The buffers that decode the picture into `surface`.
    fn buffers<'a>(
        &self,
        pending: &Self::Pending<'a>,
        surface: sys::VASurfaceID,
    ) -> Result<Vec<Buffer<'a>>>;
    /// After the picture is decoded into `surface`: the reference pictures marked. Whether it is shown.
    fn decoded(&mut self, pending: Self::Pending<'_>, surface: sys::VASurfaceID) -> bool;
    /// Forgets the reference pictures: decoding starts again at the next keyframe.
    fn reset(&mut self);
}

enum Stream {
    H264(H264),
    Hevc(Hevc),
}

/// The driver's objects for one shape of stream: the configuration, the surfaces pictures are decoded into, the
/// context, and the image pictures are copied out through.
struct Session {
    profile: sys::VAProfile,
    ten_bit: bool,
    coded: (u32, u32),
    config: sys::VAConfigID,
    context: sys::VAContextID,
    surfaces: Vec<sys::VASurfaceID>,
    /// Where vaGetImage copies pictures, while the driver can (else each surface is mapped).
    image: Option<sys::VAImage>,
}

impl Session {
    fn fits(&self, shape: &Shape) -> bool {
        self.coded == shape.coded
            && self.ten_bit == shape.ten_bit
            && self.surfaces.len() >= (shape.references + SPARE_SURFACES) as usize
            && shape.profiles.contains(&self.profile)
    }

    /// The session for `shape`: the one in `slot` if it fits, else a new one (at a keyframe only).
    fn fit<'s>(va: &Va, slot: &'s mut Option<Session>, shape: &Shape) -> Result<&'s mut Session> {
        if !slot.as_ref().is_some_and(|session| session.fits(shape)) {
            if !shape.keyframe {
                return Err(
                    "VA-API: the stream changed its size or depth between keyframes".into(),
                );
            }
            if let Some(old) = slot.take() {
                old.destroy(va);
            }
            *slot = Some(Session::new(va, shape)?);
        }
        slot.as_mut()
            .ok_or_else(|| "VA-API: no decoding session".into())
    }

    fn new(va: &Va, shape: &Shape) -> Result<Session> {
        let profile = *shape
            .profiles
            .iter()
            .find(|&&profile| va.entrypoints(profile).contains(&VLD))
            .ok_or("VA-API: this GPU does not decode the stream's profile")?;
        let (rt_format, fourcc) = if shape.ten_bit {
            (sys::VA_RT_FORMAT_YUV420_10, sys::VA_FOURCC_P010)
        } else {
            (sys::VA_RT_FORMAT_YUV420, sys::VA_FOURCC_NV12)
        };
        let (width, height) = shape.coded;
        let limits = va.attributes(
            profile,
            VLD,
            &[
                sys::VAConfigAttribType_VAConfigAttribRTFormat,
                sys::VAConfigAttribType_VAConfigAttribMaxPictureWidth,
                sys::VAConfigAttribType_VAConfigAttribMaxPictureHeight,
            ],
        )?;
        if limits[0] != sys::VA_ATTRIB_NOT_SUPPORTED && limits[0] & rt_format == 0 {
            return Err(format!(
                "VA-API: this GPU does not decode {}-bit 4:2:0",
                if shape.ten_bit { 10 } else { 8 }
            ));
        }
        let known = |limit: u32| limit != sys::VA_ATTRIB_NOT_SUPPORTED && limit != 0;
        if (known(limits[1]) && width > limits[1]) || (known(limits[2]) && height > limits[2]) {
            return Err(format!(
                "VA-API: {width}x{height} is larger than this GPU decodes ({}x{})",
                limits[1], limits[2]
            ));
        }
        let mut session = Session {
            profile,
            ten_bit: shape.ten_bit,
            coded: shape.coded,
            config: sys::VA_INVALID_ID,
            context: sys::VA_INVALID_ID,
            surfaces: Vec::new(),
            image: None,
        };
        // From here a failure lets go of what was made.
        match session.create(va, rt_format, fourcc, shape.references + SPARE_SURFACES) {
            Ok(()) => Ok(session),
            Err(error) => {
                session.destroy(va);
                Err(error)
            }
        }
    }

    fn create(&mut self, va: &Va, rt_format: u32, fourcc: u32, count: u32) -> Result<()> {
        let mut attribute = sys::VAConfigAttrib {
            type_: sys::VAConfigAttribType_VAConfigAttribRTFormat,
            value: rt_format,
        };
        va.check(
            unsafe {
                (va.api.create_config)(
                    va.display,
                    self.profile,
                    VLD,
                    &mut attribute,
                    1,
                    &mut self.config,
                )
            },
            "vaCreateConfig",
        )?;
        let mut pixel_format = sys::VASurfaceAttrib {
            type_: sys::VASurfaceAttribType_VASurfaceAttribPixelFormat,
            flags: sys::VA_SURFACE_ATTRIB_SETTABLE,
            value: sys::VAGenericValue {
                type_: sys::VAGenericValueType_VAGenericValueTypeInteger,
                value: sys::_VAGenericValue__bindgen_ty_1 { i: fourcc as i32 },
            },
        };
        let (width, height) = self.coded;
        let mut surfaces = vec![sys::VA_INVALID_SURFACE; count as usize];
        va.check(
            unsafe {
                (va.api.create_surfaces)(
                    va.display,
                    rt_format,
                    width,
                    height,
                    surfaces.as_mut_ptr(),
                    count,
                    &mut pixel_format,
                    1,
                )
            },
            "vaCreateSurfaces",
        )?;
        self.surfaces = surfaces;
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
        // An image of the picture's format to copy pictures into; without one, surfaces are mapped.
        let mut format = va.image_format(fourcc).unwrap_or(sys::VAImageFormat {
            fourcc,
            byte_order: sys::VA_LSB_FIRST,
            bits_per_pixel: if fourcc == sys::VA_FOURCC_P010 {
                24
            } else {
                12
            },
            ..Default::default()
        });
        let mut image: sys::VAImage = unsafe { zeroed() };
        let made = unsafe {
            (va.api.create_image)(
                va.display,
                &mut format,
                width as c_int,
                height as c_int,
                &mut image,
            )
        };
        if made == sys::VA_STATUS_SUCCESS as sys::VAStatus {
            self.image = Some(image);
        }
        Ok(())
    }

    /// Decodes `buffers` into `surface` and waits for the picture.
    fn decode(&self, va: &Va, surface: sys::VASurfaceID, buffers: &[Buffer]) -> Result<()> {
        let mut ids = Vec::with_capacity(buffers.len());
        let mut result = Ok(());
        for buffer in buffers {
            let (pointer, size) = buffer.raw();
            let mut id = sys::VA_INVALID_ID;
            result = va.check(
                unsafe {
                    (va.api.create_buffer)(
                        va.display,
                        self.context,
                        buffer.kind,
                        size as c_uint,
                        1,
                        pointer.cast_mut(),
                        &mut id,
                    )
                },
                "vaCreateBuffer",
            );
            if result.is_err() {
                break;
            }
            ids.push(id);
        }
        if result.is_ok() {
            result = va.check(
                unsafe { (va.api.begin_picture)(va.display, self.context, surface) },
                "vaBeginPicture",
            );
            if result.is_ok() {
                result = va.check(
                    unsafe {
                        (va.api.render_picture)(
                            va.display,
                            self.context,
                            ids.as_mut_ptr(),
                            ids.len() as c_int,
                        )
                    },
                    "vaRenderPicture",
                );
                let ended = va.check(
                    unsafe { (va.api.end_picture)(va.display, self.context) },
                    "vaEndPicture",
                );
                result = result.and(ended);
            }
        }
        for id in ids {
            va.destroy_buffer(id);
        }
        result?;
        va.check(
            unsafe { (va.api.sync_surface)(va.display, surface) },
            "vaSyncSurface",
        )
    }

    /// The picture in `surface`, its shown part copied into memory, with its width and height.
    fn read(
        &mut self,
        va: &Va,
        surface: sys::VASurfaceID,
        shape: &Shape,
    ) -> Result<(Picture, u32, u32)> {
        if let Some(image) = self.image {
            let (width, height) = self.coded;
            let got = unsafe {
                (va.api.get_image)(va.display, surface, 0, 0, width, height, image.image_id)
            };
            if got == sys::VA_STATUS_SUCCESS as sys::VAStatus {
                return copy(va, &image, shape);
            }
            // A driver that cannot copy into images: the surfaces are mapped from now on.
            unsafe { (va.api.destroy_image)(va.display, image.image_id) };
            self.image = None;
        }
        let mut image: sys::VAImage = unsafe { zeroed() };
        va.check(
            unsafe { (va.api.derive_image)(va.display, surface, &mut image) },
            "vaDeriveImage",
        )?;
        let copied = copy(va, &image, shape);
        unsafe { (va.api.destroy_image)(va.display, image.image_id) };
        copied
    }

    fn destroy(self, va: &Va) {
        unsafe {
            if let Some(image) = self.image {
                (va.api.destroy_image)(va.display, image.image_id);
            }
            if self.context != sys::VA_INVALID_ID {
                (va.api.destroy_context)(va.display, self.context);
            }
            let mut surfaces: Vec<sys::VASurfaceID> = self
                .surfaces
                .into_iter()
                .filter(|&surface| surface != sys::VA_INVALID_SURFACE)
                .collect();
            if !surfaces.is_empty() {
                (va.api.destroy_surfaces)(
                    va.display,
                    surfaces.as_mut_ptr(),
                    surfaces.len() as c_int,
                );
            }
            if self.config != sys::VA_INVALID_ID {
                (va.api.destroy_config)(va.display, self.config);
            }
        }
    }
}

/// The shown part of `image` (NV12 or P010), its planes one after the other with no gaps, as `Picture`s are.
fn copy(va: &Va, image: &sys::VAImage, shape: &Shape) -> Result<(Picture, u32, u32)> {
    let fourcc = if shape.ten_bit {
        sys::VA_FOURCC_P010
    } else {
        sys::VA_FOURCC_NV12
    };
    if image.format.fourcc != fourcc {
        let name = image.format.fourcc.to_le_bytes().map(char::from);
        return Err(format!(
            "VA-API gave the picture as {}",
            name.iter().collect::<String>()
        ));
    }
    let (left, top, width, height) = shape.visible;
    // 4:2:0's chroma is 2x2: the picture keeps even sizes.
    let (width, height) = ((width & !1) as usize, (height & !1) as usize);
    let sample = if shape.ten_bit { 2 } else { 1 };
    let row = width * sample;
    let mut pointer: *mut c_void = null_mut();
    va.check(
        unsafe { (va.api.map_buffer)(va.display, image.buf, &mut pointer) },
        "vaMapBuffer",
    )?;
    let source =
        unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), image.data_size as usize) };
    let mut data = Vec::with_capacity(row * height * 3 / 2);
    let mut whole = true;
    // Luma rows from `top`, then the interleaved chroma rows from `top / 2`; `left` samples in, both (a chroma pair
    // is as wide as two luma samples).
    for (plane, rows, first) in [(0, height, top as usize), (1, height / 2, top as usize / 2)] {
        let pitch = image.pitches[plane] as usize;
        let start = image.offsets[plane] as usize + first * pitch + left as usize * sample;
        for index in 0..rows {
            let at = start + index * pitch;
            match source.get(at..at + row) {
                Some(bytes) => data.extend_from_slice(bytes),
                None => whole = false,
            }
        }
    }
    unsafe { (va.api.unmap_buffer)(va.display, image.buf) };
    if !whole {
        return Err("VA-API's picture is smaller than its size says".into());
    }
    let format = if shape.ten_bit {
        PictureFormat::P016
    } else {
        PictureFormat::Nv12
    };
    Ok((
        Picture {
            data,
            pitch: row,
            rows: height,
            format,
            gpu: None,
        },
        width as u32,
        height as u32,
    ))
}

/// Decodes one access unit of `codec`'s stream; its picture, if one is shown.
fn run<C: Codec>(
    codec: &mut C,
    va: &Va,
    slot: &mut Option<Session>,
    data: &[u8],
) -> Result<Option<(Picture, u32, u32, bool)>> {
    let Some(pending) = codec.read(data)? else {
        return Ok(None);
    };
    let shape = codec.shape(&pending)?;
    let session = Session::fit(va, slot, &shape)?;
    let held = codec.held();
    let surface = *session
        .surfaces
        .iter()
        .find(|surface| !held.contains(surface))
        .ok_or("VA-API: every surface holds a reference picture")?;
    let buffers = codec.buffers(&pending, surface)?;
    session.decode(va, surface, &buffers)?;
    drop(buffers);
    if !codec.decoded(pending, surface) {
        return Ok(None);
    }
    let (picture, width, height) = session.read(va, surface, &shape)?;
    Ok(Some((picture, width, height, shape.ten_bit)))
}

pub(crate) struct VaapiDecoder {
    stream: Stream,
    session: Option<Session>,
    codec: VideoCodec,
    pub(crate) name: String,
    /// The depth of the pictures decoded so far (none yet: None).
    ten_bit: Option<bool>,
    // Last: the display the session's objects belong to.
    va: Va,
}

impl VaapiDecoder {
    /// A decoder for `codec` on the first Intel or AMD GPU whose driver decodes it.
    pub(crate) fn new(codec: VideoCodec) -> Result<VaapiDecoder> {
        let wanted: &[sys::VAProfile] = match codec {
            VideoCodec::H264 => &H264_PROFILES,
            VideoCodec::H265 => &[sys::VAProfile_VAProfileHEVCMain],
            VideoCodec::Av1 => return Err("VA-API: AV1 is not decoded here yet".into()),
        };
        let nodes = va::nodes();
        if nodes.is_empty() {
            return Err("VA-API: no Intel or AMD GPU (no render node)".into());
        }
        let mut errors = Vec::new();
        for node in nodes {
            let va = match Va::open(&node) {
                Ok(va) => va,
                Err(error) => {
                    errors.push(format!("VA-API {} ({}): {error}", node.path, node.maker()));
                    continue;
                }
            };
            if !wanted
                .iter()
                .any(|&profile| va.entrypoints(profile).contains(&VLD))
            {
                errors.push(format!(
                    "VA-API {} ({}): no {} decoder",
                    node.path,
                    node.maker(),
                    codec_name(codec)
                ));
                continue;
            }
            let maker = if va.vendor.is_empty() {
                node.maker()
            } else {
                va.vendor.clone()
            };
            return Ok(VaapiDecoder {
                stream: match codec {
                    VideoCodec::H265 => Stream::Hevc(Hevc::new()),
                    _ => Stream::H264(H264::new()),
                },
                session: None,
                codec,
                name: format!(
                    "VA-API {} decoder on {} ({maker})",
                    codec_name(codec),
                    node.path
                ),
                ten_bit: None,
                va,
            });
        }
        Err(errors.join("; "))
    }

    pub(crate) fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// What the stream turned out to be ("H.265 4:2:0 10-bit"), once a picture was decoded.
    pub(crate) fn stream(&self) -> String {
        match self.ten_bit {
            Some(ten_bit) => format!(
                "{} 4:2:0{}",
                codec_name(self.codec),
                if ten_bit { " 10-bit" } else { "" }
            ),
            None => String::new(),
        }
    }

    /// Decodes one access unit and appends its picture (in memory) to `out`. After an error, decoding starts again
    /// at the next keyframe.
    pub(crate) fn decode(
        &mut self,
        data: &[u8],
        time: i64,
        out: &mut Vec<DecodedFrame>,
    ) -> Result<()> {
        let decoded = match &mut self.stream {
            Stream::H264(codec) => run(codec, &self.va, &mut self.session, data),
            Stream::Hevc(codec) => run(codec, &self.va, &mut self.session, data),
        };
        match decoded {
            Ok(Some((texture, width, height, ten_bit))) => {
                self.ten_bit = Some(ten_bit);
                out.push(DecodedFrame {
                    texture,
                    width,
                    height,
                    time,
                });
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => {
                match &mut self.stream {
                    Stream::H264(codec) => codec.reset(),
                    Stream::Hevc(codec) => codec.reset(),
                }
                Err(error)
            }
        }
    }
}

impl Drop for VaapiDecoder {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            session.destroy(&self.va);
        }
    }
}

fn codec_name(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "H.264",
        VideoCodec::H265 => "H.265",
        VideoCodec::Av1 => "AV1",
    }
}

/// What this PC decodes through VA-API: H.264, and H.265 as `protocol::hevc` bits (Main, Main 10), from the first
/// Intel or AMD GPU that decodes either. Asked of the drivers once.
pub(crate) fn caps() -> (bool, u8) {
    static CAPS: OnceLock<(bool, u8)> = OnceLock::new();
    *CAPS.get_or_init(|| {
        use queqiao_core::protocol::hevc;
        for node in va::nodes() {
            let Ok(va) = Va::open(&node) else {
                continue;
            };
            let decodes = |profile| va.entrypoints(profile).contains(&VLD);
            let h264 = H264_PROFILES.into_iter().any(decodes);
            let mut hevc = 0;
            if decodes(sys::VAProfile_VAProfileHEVCMain) {
                hevc |= hevc::MAIN;
            }
            if decodes(sys::VAProfile_VAProfileHEVCMain10) {
                hevc |= hevc::MAIN10;
            }
            if h264 || hevc != 0 {
                return (h264, hevc);
            }
        }
        (false, 0)
    })
}
