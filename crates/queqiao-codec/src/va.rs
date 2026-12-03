//! VA-API (libva), the video interface of Intel's and AMD's drivers on Linux (Intel's iHD, Mesa's radeonsi): the
//! library loaded at run time as CUDA's is (cuda.rs), a display opened on a GPU's render node (`/dev/dri/renderD*`).
//! NVIDIA's nodes are left to NVENC and NVDEC (NVIDIA's VA-API driver, where installed, decodes only).
//!
//! The encoder (va_encode.rs) takes one display each; the calls here wrap libva's own, with its status turned into
//! an error that says what failed.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fs::OpenOptions;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::ptr::null_mut;
use std::sync::Mutex;

use crate::cuda::Library;
use crate::va_sys as sys;

type Display = sys::VADisplay;
type Status = sys::VAStatus;
type MessageCallback = Option<unsafe extern "C" fn(*mut c_void, *const c_char)>;

/// NVIDIA's PCI vendor id: its GPUs encode and decode through NVENC and NVDEC.
const NVIDIA: u16 = 0x10de;

/// libva's functions (va.h), as the encoder and decoder call them.
pub(crate) struct Api {
    terminate: unsafe extern "C" fn(Display) -> Status,
    error_str: unsafe extern "C" fn(Status) -> *const c_char,
    query_vendor_string: unsafe extern "C" fn(Display) -> *const c_char,
    max_num_profiles: unsafe extern "C" fn(Display) -> c_int,
    max_num_entrypoints: unsafe extern "C" fn(Display) -> c_int,
    max_num_image_formats: unsafe extern "C" fn(Display) -> c_int,
    query_config_profiles: unsafe extern "C" fn(Display, *mut sys::VAProfile, *mut c_int) -> Status,
    query_config_entrypoints:
        unsafe extern "C" fn(Display, sys::VAProfile, *mut sys::VAEntrypoint, *mut c_int) -> Status,
    get_config_attributes: unsafe extern "C" fn(
        Display,
        sys::VAProfile,
        sys::VAEntrypoint,
        *mut sys::VAConfigAttrib,
        c_int,
    ) -> Status,
    query_image_formats:
        unsafe extern "C" fn(Display, *mut sys::VAImageFormat, *mut c_int) -> Status,
    pub(crate) create_config: unsafe extern "C" fn(
        Display,
        sys::VAProfile,
        sys::VAEntrypoint,
        *mut sys::VAConfigAttrib,
        c_int,
        *mut sys::VAConfigID,
    ) -> Status,
    pub(crate) destroy_config: unsafe extern "C" fn(Display, sys::VAConfigID) -> Status,
    pub(crate) create_surfaces: unsafe extern "C" fn(
        Display,
        c_uint,
        c_uint,
        c_uint,
        *mut sys::VASurfaceID,
        c_uint,
        *mut sys::VASurfaceAttrib,
        c_uint,
    ) -> Status,
    pub(crate) destroy_surfaces:
        unsafe extern "C" fn(Display, *mut sys::VASurfaceID, c_int) -> Status,
    pub(crate) create_context: unsafe extern "C" fn(
        Display,
        sys::VAConfigID,
        c_int,
        c_int,
        c_int,
        *mut sys::VASurfaceID,
        c_int,
        *mut sys::VAContextID,
    ) -> Status,
    pub(crate) destroy_context: unsafe extern "C" fn(Display, sys::VAContextID) -> Status,
    pub(crate) create_buffer: unsafe extern "C" fn(
        Display,
        sys::VAContextID,
        sys::VABufferType,
        c_uint,
        c_uint,
        *mut c_void,
        *mut sys::VABufferID,
    ) -> Status,
    pub(crate) destroy_buffer: unsafe extern "C" fn(Display, sys::VABufferID) -> Status,
    pub(crate) map_buffer:
        unsafe extern "C" fn(Display, sys::VABufferID, *mut *mut c_void) -> Status,
    pub(crate) unmap_buffer: unsafe extern "C" fn(Display, sys::VABufferID) -> Status,
    pub(crate) begin_picture:
        unsafe extern "C" fn(Display, sys::VAContextID, sys::VASurfaceID) -> Status,
    pub(crate) render_picture:
        unsafe extern "C" fn(Display, sys::VAContextID, *mut sys::VABufferID, c_int) -> Status,
    pub(crate) end_picture: unsafe extern "C" fn(Display, sys::VAContextID) -> Status,
    pub(crate) sync_surface: unsafe extern "C" fn(Display, sys::VASurfaceID) -> Status,
    pub(crate) derive_image:
        unsafe extern "C" fn(Display, sys::VASurfaceID, *mut sys::VAImage) -> Status,
    pub(crate) create_image: unsafe extern "C" fn(
        Display,
        *mut sys::VAImageFormat,
        c_int,
        c_int,
        *mut sys::VAImage,
    ) -> Status,
    pub(crate) destroy_image: unsafe extern "C" fn(Display, sys::VAImageID) -> Status,
    pub(crate) get_image: unsafe extern "C" fn(
        Display,
        sys::VASurfaceID,
        c_int,
        c_int,
        c_uint,
        c_uint,
        sys::VAImageID,
    ) -> Status,
    pub(crate) put_image: unsafe extern "C" fn(
        Display,
        sys::VASurfaceID,
        sys::VAImageID,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_int,
        c_int,
        c_uint,
        c_uint,
    ) -> Status,
}

/// A GPU's render node and its PCI vendor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) path: String,
    pub(crate) vendor: Option<u16>,
}

impl Node {
    /// The GPU maker, as people know it.
    pub(crate) fn maker(&self) -> String {
        match self.vendor {
            Some(0x8086) => "Intel".into(),
            Some(0x1002) => "AMD".into(),
            Some(NVIDIA) => "NVIDIA".into(),
            Some(vendor) => format!("PCI vendor {vendor:04x}"),
            None => "an unknown GPU".into(),
        }
    }
}

/// The render nodes VA-API is tried on, in order: `QUEQIAO_VAAPI_DEVICE` alone where set (tests: any node, NVIDIA's
/// too), else every node but NVIDIA's, lowest number first.
pub(crate) fn nodes() -> Vec<Node> {
    if let Ok(path) = std::env::var("QUEQIAO_VAAPI_DEVICE")
        && !path.is_empty()
    {
        let name = path.rsplit('/').next().unwrap_or_default();
        return vec![Node {
            vendor: vendor(name),
            path,
        }];
    }
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut numbered: Vec<(u32, String)> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|name| Some((name.strip_prefix("renderD")?.parse().ok()?, name)))
        .collect();
    numbered.sort();
    numbered
        .into_iter()
        .map(|(_, name)| Node {
            vendor: vendor(&name),
            path: format!("/dev/dri/{name}"),
        })
        .filter(|node| node.vendor != Some(NVIDIA))
        .collect()
}

/// The PCI vendor of render node `name` (sysfs: "0x8086").
fn vendor(name: &str) -> Option<u16> {
    let text = std::fs::read_to_string(format!("/sys/class/drm/{name}/device/vendor")).ok()?;
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

/// libva's messages while a display opens (its errors say why a driver did not load); later ones are dropped.
struct Messages(Mutex<Vec<String>>);

unsafe extern "C" fn keep_message(context: *mut c_void, message: *const c_char) {
    if context.is_null() || message.is_null() {
        return;
    }
    let messages = unsafe { &*(context as *const Messages) };
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    if let Ok(mut list) = messages.0.lock()
        && list.len() < 8
    {
        list.push(text.trim().to_string());
    }
}

/// An open VA-API display on one render node.
pub(crate) struct Va {
    pub(crate) api: Api,
    pub(crate) display: Display,
    /// The driver's own description ("Intel iHD driver for Intel(R) Gen Graphics - 24.1.0 ...").
    pub(crate) vendor: String,
    /// Where libva's error callback writes: lives as long as the display.
    _messages: Box<Messages>,
    _fd: OwnedFd,
    _drm: Library,
    _library: Library,
}

impl Va {
    /// libva on `node`, initialised (its driver loaded).
    pub(crate) fn open(node: &Node) -> Result<Va, String> {
        let library = Library::open(c"libva.so.2")?;
        let drm = Library::open(c"libva-drm.so.2")?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_CLOEXEC)
            .open(&node.path)
            .map_err(|error| format!("{}: {error}", node.path))?;
        let fd = OwnedFd::from(file);
        let api = unsafe { load(&library) }?;
        let (get_display, initialize, set_error, set_info) = unsafe {
            let get_display: unsafe extern "C" fn(c_int) -> Display =
                drm.function(c"vaGetDisplayDRM")?;
            let initialize: unsafe extern "C" fn(Display, *mut c_int, *mut c_int) -> Status =
                library.function(c"vaInitialize")?;
            type SetCallback =
                unsafe extern "C" fn(Display, MessageCallback, *mut c_void) -> MessageCallback;
            let set_error: Option<SetCallback> = library.function(c"vaSetErrorCallback").ok();
            let set_info: Option<SetCallback> = library.function(c"vaSetInfoCallback").ok();
            (get_display, initialize, set_error, set_info)
        };
        let display = unsafe { get_display(fd.as_raw_fd()) };
        if display.is_null() {
            return Err(format!("{}: no VA-API display", node.path));
        }
        let messages = Box::new(Messages(Mutex::new(Vec::new())));
        // libva writes to stderr by default: its errors are kept for the message below, its notes dropped.
        unsafe {
            if let Some(set_error) = set_error {
                set_error(
                    display,
                    Some(keep_message),
                    &*messages as *const Messages as *mut c_void,
                );
            }
            if let Some(set_info) = set_info {
                set_info(display, None, null_mut());
            }
        }
        let (mut major, mut minor) = (0, 0);
        let status = unsafe { initialize(display, &mut major, &mut minor) };
        if status != sys::VA_STATUS_SUCCESS as Status {
            let said = messages
                .0
                .lock()
                .map(|list| list.join("; "))
                .unwrap_or_default();
            let error = unsafe { describe(&api, status) };
            unsafe { (api.terminate)(display) };
            return Err(if said.is_empty() {
                format!("{} ({}): {error}", node.path, node.maker())
            } else {
                format!("{} ({}): {error} ({said})", node.path, node.maker())
            });
        }
        let vendor = unsafe { (api.query_vendor_string)(display) };
        let vendor = if vendor.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(vendor) }
                .to_string_lossy()
                .trim()
                .to_string()
        };
        Ok(Va {
            api,
            display,
            vendor,
            _messages: messages,
            _fd: fd,
            _drm: drm,
            _library: library,
        })
    }

    /// `Ok` for VA_STATUS_SUCCESS, else what `what` failed with.
    pub(crate) fn check(&self, status: Status, what: &str) -> Result<(), String> {
        if status == sys::VA_STATUS_SUCCESS as Status {
            Ok(())
        } else {
            Err(format!("{what}: {}", unsafe {
                describe(&self.api, status)
            }))
        }
    }

    /// The profiles the driver has.
    pub(crate) fn profiles(&self) -> Result<Vec<sys::VAProfile>, String> {
        let most = unsafe { (self.api.max_num_profiles)(self.display) }.max(0);
        let mut list = vec![0; most as usize];
        let mut count = 0;
        self.check(
            unsafe {
                (self.api.query_config_profiles)(self.display, list.as_mut_ptr(), &mut count)
            },
            "vaQueryConfigProfiles",
        )?;
        list.truncate(count.clamp(0, most) as usize);
        Ok(list)
    }

    /// The entry points (decode, encode, low-power encode, ...) of `profile`.
    pub(crate) fn entrypoints(&self, profile: sys::VAProfile) -> Vec<sys::VAEntrypoint> {
        let most = unsafe { (self.api.max_num_entrypoints)(self.display) }.max(0);
        let mut list = vec![0; most as usize];
        let mut count = 0;
        let status = unsafe {
            (self.api.query_config_entrypoints)(
                self.display,
                profile,
                list.as_mut_ptr(),
                &mut count,
            )
        };
        if status != sys::VA_STATUS_SUCCESS as Status {
            return Vec::new();
        }
        list.truncate(count.clamp(0, most) as usize);
        list
    }

    /// The values of the attributes `kinds` for `profile` at `entrypoint`: VA_ATTRIB_NOT_SUPPORTED for each the
    /// driver does not know.
    pub(crate) fn attributes(
        &self,
        profile: sys::VAProfile,
        entrypoint: sys::VAEntrypoint,
        kinds: &[sys::VAConfigAttribType],
    ) -> Result<Vec<u32>, String> {
        let mut list: Vec<sys::VAConfigAttrib> = kinds
            .iter()
            .map(|&kind| sys::VAConfigAttrib {
                type_: kind,
                value: sys::VA_ATTRIB_NOT_SUPPORTED,
            })
            .collect();
        self.check(
            unsafe {
                (self.api.get_config_attributes)(
                    self.display,
                    profile,
                    entrypoint,
                    list.as_mut_ptr(),
                    list.len() as c_int,
                )
            },
            "vaGetConfigAttributes",
        )?;
        Ok(list.iter().map(|attribute| attribute.value).collect())
    }

    /// The driver's image format for `fourcc` (NV12, P010), if it has one.
    pub(crate) fn image_format(&self, fourcc: u32) -> Option<sys::VAImageFormat> {
        let most = unsafe { (self.api.max_num_image_formats)(self.display) }.max(0);
        let mut list = vec![sys::VAImageFormat::default(); most as usize];
        let mut count = 0;
        let status =
            unsafe { (self.api.query_image_formats)(self.display, list.as_mut_ptr(), &mut count) };
        if status != sys::VA_STATUS_SUCCESS as Status {
            return None;
        }
        list.truncate(count.clamp(0, most) as usize);
        list.into_iter().find(|format| format.fourcc == fourcc)
    }

    /// A parameter buffer holding `value` (one element), for the next picture.
    pub(crate) fn buffer<T>(
        &self,
        context: sys::VAContextID,
        kind: sys::VABufferType,
        value: &T,
    ) -> Result<sys::VABufferID, String> {
        let mut id = sys::VA_INVALID_ID;
        self.check(
            unsafe {
                (self.api.create_buffer)(
                    self.display,
                    context,
                    kind,
                    size_of::<T>() as c_uint,
                    1,
                    value as *const T as *mut c_void,
                    &mut id,
                )
            },
            "vaCreateBuffer",
        )?;
        Ok(id)
    }

    /// A buffer holding `bytes` (packed header data).
    pub(crate) fn bytes(
        &self,
        context: sys::VAContextID,
        kind: sys::VABufferType,
        bytes: &[u8],
    ) -> Result<sys::VABufferID, String> {
        let mut id = sys::VA_INVALID_ID;
        self.check(
            unsafe {
                (self.api.create_buffer)(
                    self.display,
                    context,
                    kind,
                    bytes.len() as c_uint,
                    1,
                    bytes.as_ptr() as *mut c_void,
                    &mut id,
                )
            },
            "vaCreateBuffer",
        )?;
        Ok(id)
    }

    pub(crate) fn destroy_buffer(&self, id: sys::VABufferID) {
        if id != sys::VA_INVALID_ID {
            unsafe { (self.api.destroy_buffer)(self.display, id) };
        }
    }
}

impl Drop for Va {
    fn drop(&mut self) {
        unsafe { (self.api.terminate)(self.display) };
    }
}

/// libva's text for `status`.
unsafe fn describe(api: &Api, status: Status) -> String {
    let text = unsafe { (api.error_str)(status) };
    if text.is_null() {
        format!("VA status {status:#x}")
    } else {
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        format!("{text} ({status:#x})")
    }
}

/// libva's functions from `library`.
unsafe fn load(library: &Library) -> Result<Api, String> {
    unsafe {
        Ok(Api {
            terminate: library.function(c"vaTerminate")?,
            error_str: library.function(c"vaErrorStr")?,
            query_vendor_string: library.function(c"vaQueryVendorString")?,
            max_num_profiles: library.function(c"vaMaxNumProfiles")?,
            max_num_entrypoints: library.function(c"vaMaxNumEntrypoints")?,
            max_num_image_formats: library.function(c"vaMaxNumImageFormats")?,
            query_config_profiles: library.function(c"vaQueryConfigProfiles")?,
            query_config_entrypoints: library.function(c"vaQueryConfigEntrypoints")?,
            get_config_attributes: library.function(c"vaGetConfigAttributes")?,
            query_image_formats: library.function(c"vaQueryImageFormats")?,
            create_config: library.function(c"vaCreateConfig")?,
            destroy_config: library.function(c"vaDestroyConfig")?,
            create_surfaces: library.function(c"vaCreateSurfaces")?,
            destroy_surfaces: library.function(c"vaDestroySurfaces")?,
            create_context: library.function(c"vaCreateContext")?,
            destroy_context: library.function(c"vaDestroyContext")?,
            create_buffer: library.function(c"vaCreateBuffer")?,
            destroy_buffer: library.function(c"vaDestroyBuffer")?,
            map_buffer: library.function(c"vaMapBuffer")?,
            unmap_buffer: library.function(c"vaUnmapBuffer")?,
            begin_picture: library.function(c"vaBeginPicture")?,
            render_picture: library.function(c"vaRenderPicture")?,
            end_picture: library.function(c"vaEndPicture")?,
            sync_surface: library.function(c"vaSyncSurface")?,
            derive_image: library.function(c"vaDeriveImage")?,
            create_image: library.function(c"vaCreateImage")?,
            destroy_image: library.function(c"vaDestroyImage")?,
            get_image: library.function(c"vaGetImage")?,
            put_image: library.function(c"vaPutImage")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layouts the drivers read, as libva 2.22's headers give them (sizes and offsets from a C program built
    /// against them on x86-64).
    #[test]
    fn structures_match_libva() {
        use std::mem::offset_of;
        let sizes = [
            (size_of::<sys::VAConfigAttrib>(), 8),
            (size_of::<sys::VASurfaceAttrib>(), 24),
            (size_of::<sys::VAImage>(), 120),
            (size_of::<sys::VAImageFormat>(), 48),
            (size_of::<sys::VACodedBufferSegment>(), 48),
            (size_of::<sys::VAEncPackedHeaderParameterBuffer>(), 28),
            (size_of::<sys::VAEncMiscParameterRateControl>(), 60),
            (size_of::<sys::VAEncMiscParameterFrameRate>(), 24),
            (size_of::<sys::VAEncMiscParameterHRD>(), 24),
            (size_of::<sys::VAEncMiscParameterBufferQualityLevel>(), 20),
            (size_of::<sys::VAEncSequenceParameterBufferH264>(), 1132),
            (size_of::<sys::VAEncPictureParameterBufferH264>(), 648),
            (size_of::<sys::VAEncSliceParameterBufferH264>(), 3140),
            (size_of::<sys::VAPictureH264>(), 36),
            (size_of::<sys::VAEncSequenceParameterBufferHEVC>(), 116),
            (size_of::<sys::VAEncPictureParameterBufferHEVC>(), 576),
            (size_of::<sys::VAEncSliceParameterBufferHEVC>(), 1076),
            (size_of::<sys::VAPictureHEVC>(), 28),
            (size_of::<sys::VADRMPRIMESurfaceDescriptor>(), 312),
            (size_of::<sys::VAPictureParameterBufferH264>(), 672),
            (size_of::<sys::VASliceParameterBufferH264>(), 3128),
            (size_of::<sys::VAIQMatrixBufferH264>(), 240),
            (size_of::<sys::VAPictureParameterBufferHEVC>(), 604),
            (size_of::<sys::VASliceParameterBufferHEVC>(), 264),
            (size_of::<sys::VAIQMatrixBufferHEVC>(), 1016),
        ];
        for (index, (rust, c)) in sizes.iter().enumerate() {
            assert_eq!(rust, c, "structure {index}");
        }
        assert_eq!(
            offset_of!(sys::VAEncSequenceParameterBufferH264, time_scale),
            1112
        );
        assert_eq!(
            offset_of!(sys::VAEncSliceParameterBufferH264, RefPicList0),
            36
        );
        assert_eq!(
            offset_of!(sys::VAEncPictureParameterBufferHEVC, coded_buf),
            448
        );
        assert_eq!(
            offset_of!(sys::VAEncSliceParameterBufferHEVC, ref_pic_list0),
            12
        );
        assert_eq!(offset_of!(sys::VASliceParameterBufferHEVC, RefPicList), 20);
        assert_eq!(
            offset_of!(sys::VAPictureParameterBufferHEVC, ReferenceFrames),
            28
        );
        assert_eq!(offset_of!(sys::VASliceParameterBufferH264, RefPicList0), 28);
    }

    #[test]
    fn nvidia_nodes_are_left_out() {
        // Whatever this machine has: no NVIDIA node unless named, and each a render node.
        if std::env::var_os("QUEQIAO_VAAPI_DEVICE").is_some() {
            return;
        }
        for node in nodes() {
            assert_ne!(node.vendor, Some(NVIDIA));
            assert!(node.path.starts_with("/dev/dri/renderD"), "{node:?}");
        }
        let intel = Node {
            path: String::new(),
            vendor: Some(0x8086),
        };
        assert_eq!(intel.maker(), "Intel");
    }
}
