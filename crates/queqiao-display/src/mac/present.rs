//! Puts decoded pictures into the session window on macOS (Windows: present.rs; Linux: linux/present.rs).
//!
//! - Metal first (metal.rs): the picture's planes in GPU textures, converted (BT.709 limited range in) and scaled
//!   (aspect kept, black bars) by a shader into a CAMetalLayer that waits for the screen's refresh. Pictures the
//!   decoder keeps in its own GPU buffers (a CVPixelBuffer) are drawn from them without a copy (`show_pixel_buffer`).
//! - The CPU where Metal is missing or fails, or with QUEQIAO_PRESENTER=cpu: converted by yuv.rs at the picture's
//!   size into an image that a Core Animation layer shows, scaled to the window by Core Animation (aspect kept).
//! - At its own size (crate::view, the window's choice) both draw the part shown 1:1 where the window places it, and
//!   the window's scroll bars over the black beside it (`Scene`): Metal in the same pass, the CPU into an image of
//!   the drawing area's size.
//!
//! The session's thread draws; the window and its layer belong to the main thread, which only sets the layer once
//! (Metal) or each picture's image (CPU).

use std::sync::{Arc, Mutex};

use dispatch2::MainThreadBound;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColor, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspect};
use queqiao_capture::{Context, Device};
use queqiao_codec::{Picture, PictureFormat};

use super::main_loop::{on_main, on_main_sync};
use super::metal::MetalPresenter;
use super::window::{Native, Scene, Shared, Window};
use super::{Error, Result};
use crate::view::{Placement, Span};
use crate::yuv::{Layout, picture_to_bgra, picture_to_bgra_placed};

/// References to AppKit state accessible through the main-thread dispatcher.
pub struct PresenterTarget {
    shared: Arc<Shared>,
    native: Arc<MainThreadBound<Native>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PresentGeometry {
    pub placement: Placement,
}

impl PresentGeometry {
    pub fn for_window(window: &Window, size: (u32, u32)) -> Self {
        Self { placement: window.placement(size) }
    }
}

impl PresenterTarget {
    pub fn for_window(window: &Window) -> Self {
        Self { shared: window.shared().clone(), native: window.native() }
    }
}

pub struct Presenter {
    shared: Arc<Shared>,
    kind: Kind,
    /// The picture's copy in memory (kept between pictures): for the CPU, or when Metal cannot take the decoder's
    /// pixel buffer itself.
    copy: Vec<u8>,
}

/// A picture in memory as yuv.rs takes it (Linux's `Picture`): the luma rows, then the colour rows, `pitch` bytes apart.
pub(super) struct Planes<'a> {
    pub data: &'a [u8],
    pub pitch: usize,
    pub rows: usize,
}

enum Kind {
    Metal(MetalPresenter),
    Cpu(CpuPresenter),
}

impl Presenter {
    pub fn new(_device: &Device, _context: &Context, window: &Window) -> Result<Presenter> {
        Self::for_target(PresenterTarget::for_window(window))
    }

    pub fn for_target(target: PresenterTarget) -> Result<Presenter> {
        let PresenterTarget { shared, native } = target;
        let cpu_asked = std::env::var("QUEQIAO_PRESENTER").is_ok_and(|value| value == "cpu");
        let metal = if cpu_asked {
            Err(Error::from("the CPU was asked for (QUEQIAO_PRESENTER=cpu)"))
        } else {
            MetalPresenter::new(&native)
        };
        let kind = match metal {
            Ok(metal) => Kind::Metal(metal),
            Err(why) => {
                if !cpu_asked {
                    eprintln!("Queqiao: Metal: {}; drawing on the CPU", why.message());
                }
                Kind::Cpu(CpuPresenter::new(native)?)
            }
        };
        Ok(Presenter {
            shared,
            kind,
            copy: Vec::new(),
        })
    }

    pub fn description(&self) -> String {
        match &self.kind {
            Kind::Metal(metal) => metal.description(),
            Kind::Cpu(_) => {
                "CPU (BT.709, bilinear) into a Core Animation layer (aspect kept)".to_string()
            }
        }
    }

    /// Shows a decoded picture of `size` (width, height) in the window, where the window places it (fitted, or a part
    /// at its own size with the scroll bars). Metal draws the decoder's pixel buffer where it is; the CPU (or Metal,
    /// when that fails) draws a copy in memory.
    pub fn show(&mut self, picture: &Picture, size: (u32, u32), window: &Window) -> Result<()> {
        self.show_placed(picture, size, PresentGeometry::for_window(window, size))
    }

    pub fn show_placed(&mut self, picture: &Picture, size: (u32, u32), _geometry: PresentGeometry) -> Result<()> {
        let layout = layout_of(picture.format);
        let scene = self.shared.scene(size);
        if let Kind::Metal(metal) = &mut self.kind {
            // Not drawn while the window is in the Dock or hidden: a drawable would not come (each wait a second).
            if !self.shared.is_visible() {
                return Ok(());
            }
            if metal
                .show_pixel_buffer(picture.surface().pixel_buffer(), size, &scene)
                .is_ok()
            {
                return Ok(());
            }
        }
        let mut copy = std::mem::take(&mut self.copy);
        let shown = match picture.read(&mut copy) {
            Ok((pitch, rows)) => {
                let planes = Planes {
                    data: &copy,
                    pitch,
                    rows,
                };
                self.show_planes(&planes, layout, size, &scene)
            }
            Err(error) => Err(Error::from(error.message())),
        };
        self.copy = copy;
        shown
    }

    /// Shows a picture in memory (the CPU's way, and Metal's when it cannot take the pixel buffer).
    fn show_planes(
        &mut self,
        picture: &Planes,
        layout: Layout,
        size: (u32, u32),
        scene: &Scene,
    ) -> Result<()> {
        let need = layout.bytes(picture.pitch, picture.rows);
        if picture.data.len() < need
            || size.0 as usize > picture.pitch
            || size.0 == 0
            || size.1 == 0
        {
            return Err(format!(
                "a picture of {} bytes for {}x{} (pitch {})",
                picture.data.len(),
                size.0,
                size.1,
                picture.pitch
            )
            .into());
        }
        match &mut self.kind {
            Kind::Metal(metal) => match metal.show(picture, layout, size, scene) {
                Ok(()) => Ok(()),
                // The GPU failed (a device lost): the CPU from now on, this picture included.
                Err(error) => {
                    eprintln!("Queqiao: Metal: {}; drawing on the CPU", error.message());
                    let cpu = CpuPresenter::new(metal.native())?;
                    self.kind = Kind::Cpu(cpu);
                    self.show_planes(picture, layout, size, scene)
                }
            },
            Kind::Cpu(cpu) => cpu.show(picture, layout, size, scene),
        }
    }

    /// Shows a picture the decoder keeps in a CVPixelBuffer (NV12 or P010, VideoToolbox's), without copying it: Metal
    /// reads its planes where they are. False where that is not possible (the CPU presenter, another format): then
    /// the caller shows its copy in memory.
    pub fn show_pixel_buffer(
        &mut self,
        buffer: &objc2_core_video::CVPixelBuffer,
        size: (u32, u32),
    ) -> bool {
        let scene = self.shared.scene(size);
        match &mut self.kind {
            Kind::Metal(metal) => metal.show_pixel_buffer(buffer, size, &scene).is_ok(),
            Kind::Cpu(_) => false,
        }
    }
}

/// How the decoder's pictures lie in memory, in yuv.rs's terms.
pub(super) fn layout_of(format: PictureFormat) -> Layout {
    match format {
        PictureFormat::Nv12 => Layout::Nv12,
        PictureFormat::P016 => Layout::P010,
    }
}

/// A picture for the main thread (CoreGraphics' images may be used on any thread).
pub(super) struct SendImage(CFRetained<CGImage>);

// SAFETY: CGImage is immutable and thread-safe (CoreGraphics' documentation).
unsafe impl Send for SendImage {}

impl SendImage {
    pub(super) fn new(image: CFRetained<CGImage>) -> SendImage {
        SendImage(image)
    }

    /// The picture as `layer`'s contents (in a transaction of the caller's).
    pub(super) fn set_as_contents(&self, layer: &CALayer) {
        // SAFETY: a CGImage is what a layer's contents take; every CoreFoundation object is an Objective-C object.
        unsafe {
            let contents = &*CFRetained::as_ptr(&self.0).as_ptr().cast::<AnyObject>();
            layer.setContents(Some(contents));
        }
    }
}

/// The CPU's way: yuv.rs into an image, the layer's contents; Core Animation scales it.
struct CpuPresenter {
    native: Arc<MainThreadBound<Native>>,
    /// The newest image not yet on the layer: the main thread takes the latest one, earlier ones are skipped.
    waiting: Arc<Mutex<Option<SendImage>>>,
    pixels: Vec<u8>,
}

impl CpuPresenter {
    fn new(native: Arc<MainThreadBound<Native>>) -> Result<CpuPresenter> {
        let view_native = native.clone();
        on_main_sync(move |mtm| {
            let view = view_native.get(mtm).view();
            let layer = CALayer::new();
            // SAFETY: kCAGravityResizeAspect is Core Animation's constant.
            layer.setContentsGravity(unsafe { kCAGravityResizeAspect });
            layer.setBackgroundColor(Some(&CGColor::new_generic_gray(0.0, 1.0)));
            layer.setNeedsDisplayOnBoundsChange(false);
            // A layer-hosting view: the layer is ours, AppKit leaves its contents alone.
            view.setLayer(Some(&layer));
            view.setWantsLayer(true);
        })?;
        Ok(CpuPresenter {
            native,
            waiting: Arc::new(Mutex::new(None)),
            pixels: Vec::new(),
        })
    }

    fn show(
        &mut self,
        picture: &Planes,
        layout: Layout,
        size: (u32, u32),
        scene: &Scene,
    ) -> Result<()> {
        let picture_size = (size.0 as usize, size.1 as usize);
        let (width, height) = if scene.fitted {
            // The whole picture at its size: Core Animation scales it to the window (aspect kept).
            let (width, height) = picture_size;
            self.pixels.resize(width * height * 4, 0);
            picture_to_bgra(
                picture.data,
                picture.pitch,
                picture.rows,
                layout,
                picture_size,
                &mut self.pixels,
                (width, height),
            );
            (width, height)
        } else {
            // At its own size: the drawing area's whole picture made here (the part shown where the window places
            // it, black around it, the scroll bars over that), shown as it is.
            let (width, height) = (scene.area.0.max(1) as usize, scene.area.1.max(1) as usize);
            self.pixels.resize(width * height * 4, 0);
            picture_to_bgra_placed(
                picture.data,
                picture.pitch,
                picture.rows,
                layout,
                picture_size,
                &mut self.pixels,
                (width, height),
                scene.placement.source,
                scene.placement.dest,
            );
            for (span, colour) in &scene.bars {
                fill(&mut self.pixels, (width, height), *span, *colour);
            }
            (width, height)
        };
        let image = bgra_image(&self.pixels, width, height)
            .ok_or_else(|| Error::from("CoreGraphics made no image of the picture"))?;
        let first = {
            let mut waiting = self.waiting.lock().map_err(|_| Error::from("poisoned"))?;
            waiting.replace(SendImage(image)).is_none()
        };
        if first {
            let (waiting, native) = (self.waiting.clone(), self.native.clone());
            on_main(move |mtm| {
                let Some(image) = waiting.lock().ok().and_then(|mut w| w.take()) else {
                    return;
                };
                if let Some(layer) = native.get(mtm).view().layer() {
                    CATransaction::begin();
                    CATransaction::setDisableActions(true);
                    image.set_as_contents(&layer);
                    CATransaction::commit();
                }
            })?;
        }
        Ok(())
    }
}

/// `span` of BGRA pixels `size` (rows from the top) filled with `colour` (0xRRGGBB), within the pixels.
fn fill(pixels: &mut [u8], (width, height): (usize, usize), span: Span, colour: u32) {
    let [_, red, green, blue] = colour.to_be_bytes();
    let (left, right) = (
        (span.left as usize).min(width),
        (span.right() as usize).min(width),
    );
    for y in (span.top as usize).min(height)..(span.bottom() as usize).min(height) {
        let row = y * width * 4;
        for pixel in pixels[row + left * 4..row + right * 4]
            .as_chunks_mut::<4>()
            .0
        {
            *pixel = [blue, green, red, 255];
        }
    }
}

/// A CGImage of BGRA pixels (rows from the top, 4 bytes each, the last one unused), the bytes copied into it.
pub(super) fn bgra_image(
    pixels: &[u8],
    width: usize,
    height: usize,
) -> Option<CFRetained<CGImage>> {
    image(pixels, width, height, CGImageAlphaInfo::NoneSkipFirst)
}

/// A CGImage of premultiplied BGRA pixels with their alpha (the drawing over the screen).
pub(super) fn premultiplied_image(
    pixels: &[u8],
    width: usize,
    height: usize,
) -> Option<CFRetained<CGImage>> {
    image(pixels, width, height, CGImageAlphaInfo::PremultipliedFirst)
}

fn image(
    pixels: &[u8],
    width: usize,
    height: usize,
    alpha: CGImageAlphaInfo,
) -> Option<CFRetained<CGImage>> {
    if width == 0 || height == 0 || pixels.len() < width * height * 4 {
        return None;
    }
    let data = CFData::from_bytes(&pixels[..width * height * 4]);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: the provider holds width * height * 4 bytes, laid out as said (32-bit little-endian words: blue,
    // green, red, then alpha or nothing).
    unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            width * 4,
            Some(&space),
            CGBitmapInfo(CGImageByteOrderInfo::Order32Little.0 | alpha.0),
            Some(&provider),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}
