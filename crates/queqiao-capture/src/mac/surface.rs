//! A picture on macOS: a `CVPixelBuffer` backed by an IOSurface, the memory the window server, the GPU's video
//! encoder and decoder and Metal share. Capture fills it, the encoder reads it and the viewer's presenter draws it, each
//! without copying (docs/LINUX.md's `Surface`: on Windows a D3D11 texture, on Linux a DMA-BUF, CUDA or memory).
//! Cloning a surface retains it; the pool it came from reuses it once every clone is gone, so hold one only as long as
//! it is needed (capture keeps few: see `QUEUE_DEPTH`).

use std::any::Any;
use std::ptr::NonNull;
use std::sync::Arc;

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth,
    CVPixelBufferGetWidthOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelFormatType_32BGRA,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange, kCVReturnSuccess,
};

use super::{Error, Result};
use crate::BgraImage;

/// NV12, BT.709 limited range ('420v'): what capture asks for and the video encoders take.
pub const NV12: u32 = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
/// 10-bit NV12 ('x420', each sample in the high 10 bits of 16): a decoder's 10-bit pictures.
pub const P010: u32 = kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
/// B, G, R, A, 8 bits each ('BGRA').
pub const BGRA: u32 = kCVPixelFormatType_32BGRA;

/// A picture: a retained `CVPixelBuffer` (IOSurface-backed when capture, an encoder or a decoder made it).
#[derive(Clone)]
pub struct Surface {
    buffer: CFRetained<CVPixelBuffer>,
    /// What must live as long as the picture (an IOSurface the window server lent, held in use).
    _keep: Option<Arc<dyn Any + Send + Sync>>,
}

// A CVPixelBuffer may be retained, released and read from any thread; Queqiao hands a surface from the thread that
// captured it to the one that encodes it, and reads it from one thread at a time.
unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Surface({}x{}, {})",
            self.width(),
            self.height(),
            fourcc(self.pixel_format())
        )
    }
}

/// A pixel format's four characters ('420v', 'BGRA').
pub fn fourcc(format: u32) -> String {
    format
        .to_be_bytes()
        .iter()
        .map(|&byte| {
            if byte.is_ascii_graphic() {
                byte as char
            } else {
                '?'
            }
        })
        .collect()
}

impl Surface {
    /// Takes a pixel buffer someone made (capture, a decoder, the encoder's pool).
    pub fn from_pixel_buffer(buffer: CFRetained<CVPixelBuffer>) -> Surface {
        Surface {
            buffer,
            _keep: None,
        }
    }

    /// A pixel buffer that stays valid only while `keep` lives.
    pub(crate) fn holding(
        buffer: CFRetained<CVPixelBuffer>,
        keep: Arc<dyn Any + Send + Sync>,
    ) -> Surface {
        Surface {
            buffer,
            _keep: Some(keep),
        }
    }

    /// The pixel buffer, for the encoder and for Metal (`CVMetalTextureCacheCreateTextureFromImage`).
    pub fn pixel_buffer(&self) -> &CVPixelBuffer {
        &self.buffer
    }

    pub fn width(&self) -> u32 {
        CVPixelBufferGetWidth(&self.buffer) as u32
    }

    pub fn height(&self) -> u32 {
        CVPixelBufferGetHeight(&self.buffer) as u32
    }

    /// The pixel format (`NV12`, `P010`, `BGRA` or another of CoreVideo's).
    pub fn pixel_format(&self) -> u32 {
        CVPixelBufferGetPixelFormatType(&self.buffer)
    }

    /// A new IOSurface-backed pixel buffer of `format`, contents undefined.
    pub fn new(width: u32, height: u32, format: u32) -> Result<Surface> {
        let attributes = surface_attributes();
        let mut buffer: *mut CVPixelBuffer = std::ptr::null_mut();
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                format,
                Some(attributes.as_opaque()),
                NonNull::from(&mut buffer),
            )
        };
        let buffer = NonNull::new(buffer).filter(|_| status == kCVReturnSuccess);
        let Some(buffer) = buffer else {
            return Err(Error::new(format!(
                "CVPixelBufferCreate {width}x{height} {}: {status}",
                fourcc(format)
            )));
        };
        Ok(Surface::from_pixel_buffer(unsafe {
            CFRetained::from_raw(buffer)
        }))
    }

    /// A BGRA surface holding `image` (the agent's first picture before capture gives one; tests).
    pub fn from_bgra(image: &BgraImage) -> Result<Surface> {
        let surface = Surface::new(image.width, image.height, BGRA)?;
        {
            let mut lock = surface.lock(false)?;
            let row = image.width as usize * 4;
            let (pitch, rows) = (lock.pitch(0), lock.rows(0));
            let plane = lock.plane_mut(0);
            for (y, source) in image.pixels.chunks_exact(row).take(rows).enumerate() {
                plane[y * pitch..y * pitch + row].copy_from_slice(source);
            }
        }
        Ok(surface)
    }

    /// The picture in memory as B, G, R, A (alpha 255): NV12 converted (BT.709 limited range), BGRA copied.
    pub fn to_bgra(&self) -> Result<BgraImage> {
        let (width, height) = (self.width() as usize, self.height() as usize);
        let lock = self.lock(true)?;
        let mut pixels = Vec::new();
        match self.pixel_format() {
            NV12 => crate::nv12::nv12_to_bgra(
                lock.plane(0),
                lock.pitch(0),
                lock.plane(1),
                lock.pitch(1),
                (width, height),
                &mut pixels,
            ),
            BGRA => {
                let pitch = lock.pitch(0);
                pixels.reserve(width * height * 4);
                for y in 0..height {
                    pixels.extend_from_slice(&lock.plane(0)[y * pitch..y * pitch + width * 4]);
                }
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel[3] = 255;
                }
            }
            other => {
                return Err(Error::new(format!(
                    "a {} picture cannot be read as BGRA",
                    fourcc(other)
                )));
            }
        }
        Ok(BgraImage {
            width: width as u32,
            height: height as u32,
            pixels,
        })
    }

    /// The surface's memory locked for the CPU (`read_only` when it is only read: the GPU's copy stays valid).
    pub fn lock(&self, read_only: bool) -> Result<SurfaceLock<'_>> {
        let flags = if read_only {
            CVPixelBufferLockFlags::ReadOnly
        } else {
            CVPixelBufferLockFlags::empty()
        };
        let status = unsafe { CVPixelBufferLockBaseAddress(&self.buffer, flags) };
        if status != kCVReturnSuccess {
            return Err(Error::new(format!(
                "CVPixelBufferLockBaseAddress: {status}"
            )));
        }
        Ok(SurfaceLock {
            surface: self,
            flags,
        })
    }
}

/// A surface's memory, readable (and writable unless locked read-only) until this is dropped.
pub struct SurfaceLock<'a> {
    surface: &'a Surface,
    flags: CVPixelBufferLockFlags,
}

impl SurfaceLock<'_> {
    /// How many planes (1 for BGRA, 2 for NV12: luma, then interleaved U and V at half size).
    pub fn planes(&self) -> usize {
        CVPixelBufferGetPlaneCount(&self.surface.buffer).max(1)
    }

    /// Bytes between the rows of plane `index`.
    pub fn pitch(&self, index: usize) -> usize {
        let buffer = &self.surface.buffer;
        if CVPixelBufferGetPlaneCount(buffer) == 0 {
            objc2_core_video::CVPixelBufferGetBytesPerRow(buffer)
        } else {
            CVPixelBufferGetBytesPerRowOfPlane(buffer, index)
        }
    }

    /// The rows of plane `index`.
    pub fn rows(&self, index: usize) -> usize {
        let buffer = &self.surface.buffer;
        if CVPixelBufferGetPlaneCount(buffer) == 0 {
            CVPixelBufferGetHeight(buffer)
        } else {
            CVPixelBufferGetHeightOfPlane(buffer, index)
        }
    }

    /// The width of plane `index` in its samples (for NV12's second plane: U, V pairs).
    pub fn columns(&self, index: usize) -> usize {
        let buffer = &self.surface.buffer;
        if CVPixelBufferGetPlaneCount(buffer) == 0 {
            CVPixelBufferGetWidth(buffer)
        } else {
            CVPixelBufferGetWidthOfPlane(buffer, index)
        }
    }

    fn base(&self, index: usize) -> *mut u8 {
        let buffer = &self.surface.buffer;
        if CVPixelBufferGetPlaneCount(buffer) == 0 {
            objc2_core_video::CVPixelBufferGetBaseAddress(buffer).cast()
        } else {
            CVPixelBufferGetBaseAddressOfPlane(buffer, index).cast()
        }
    }

    /// Plane `index`: `rows(index)` rows of `pitch(index)` bytes (empty if there is no such plane).
    pub fn plane(&self, index: usize) -> &[u8] {
        let base = self.base(index);
        if base.is_null() || index >= self.planes() {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(base, self.pitch(index) * self.rows(index)) }
    }

    /// Plane `index` to write into (the lock must not be read-only).
    pub fn plane_mut(&mut self, index: usize) -> &mut [u8] {
        let base = self.base(index);
        if base.is_null()
            || index >= self.planes()
            || self.flags.contains(CVPixelBufferLockFlags::ReadOnly)
        {
            return &mut [];
        }
        unsafe { std::slice::from_raw_parts_mut(base, self.pitch(index) * self.rows(index)) }
    }
}

impl Drop for SurfaceLock<'_> {
    fn drop(&mut self) {
        unsafe { CVPixelBufferUnlockBaseAddress(&self.surface.buffer, self.flags) };
    }
}

/// Pixel buffer attributes for buffers the GPU, the video encoder and Metal share: IOSurface-backed, Metal-compatible.
pub fn surface_attributes() -> CFRetained<CFDictionary<CFString, CFType>> {
    let empty = CFDictionary::<CFString, CFType>::empty();
    let yes = objc2_core_foundation::CFBoolean::new(true);
    let keys: [&CFString; 2] = unsafe {
        [
            kCVPixelBufferIOSurfacePropertiesKey,
            kCVPixelBufferMetalCompatibilityKey,
        ]
    };
    let values: [&CFType; 2] = [&empty, yes];
    CFDictionary::from_slices(&keys, &values)
}

/// Pixel buffer attributes for a pool or a session making `width` x `height` pictures of `format`.
pub fn sized_attributes(
    width: u32,
    height: u32,
    format: u32,
) -> CFRetained<CFDictionary<CFString, CFType>> {
    let empty = CFDictionary::<CFString, CFType>::empty();
    let yes = objc2_core_foundation::CFBoolean::new(true);
    let (format, width, height) = (
        CFNumber::new_i64(i64::from(format)),
        CFNumber::new_i32(width as i32),
        CFNumber::new_i32(height as i32),
    );
    let keys: [&CFString; 5] = unsafe {
        [
            objc2_core_video::kCVPixelBufferPixelFormatTypeKey,
            objc2_core_video::kCVPixelBufferWidthKey,
            objc2_core_video::kCVPixelBufferHeightKey,
            kCVPixelBufferIOSurfacePropertiesKey,
            kCVPixelBufferMetalCompatibilityKey,
        ]
    };
    let values: [&CFType; 5] = [&format, &width, &height, &empty, yes];
    CFDictionary::from_slices(&keys, &values)
}
