//! Screen capture on Wayland (docs/LINUX.md): a PipeWire stream of a monitor, read by pipewire.rs. On GNOME its own
//! screen cast records the screen the session shows (any of them, each on a stream of its own; queqiao_portal's
//! mutter.rs); elsewhere the ScreenCast portal (xdg-desktop-portal, which KDE and the wlroots desktops answer) shares
//! the one the person chooses (the wlroots portal can be set to share one without asking, as the tests do). The
//! pointer comes apart where the desktop offers that (GNOME's own screen cast: on a stream of its own beside the
//! pictures', so its updates never take a picture's turn), else drawn into the pictures. Frames come when the screen
//! changed, as X11's DAMAGE gives them, and are handed out in B, G, R, X order as the X11 capture's are. Where a still
//! screen sends no first frame (wlroots), the screen is damaged without a visible change until one comes
//! (wayland_nudge.rs). Where the encoder is NVIDIA's, the pictures are asked for as DMA-BUFs and stay on the GPU
//! (gpu.rs); where the desktop offers none, or the GPU cannot take them, they come in memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use queqiao_portal::PortalSession;

use crate::gpu::{self, Gpu, GpuFrame};
use crate::pipewire::{self, Stream};
use crate::wayland_nudge::Nudge;
use crate::{BgraImage, Device, Error, Frame, OutputInfo, PointerShapeRaw, Result, qpc_now};

/// Whether this is a Wayland session (its programs talk to the compositor, and X11 reaches only XWayland's windows).
pub(crate) fn wayland_session() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set("WAYLAND_DISPLAY")
        && (std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
            || !set("DISPLAY"))
}

pub(crate) struct PortalDuplicator {
    // Kept for the stream's life: the portal ends the cast when its session closes (shared with the input).
    portal: Arc<PortalSession>,
    stream: Stream,
    /// The pointer's own stream where it comes apart from the pictures' (GNOME's own screen cast).
    pointer: Option<Stream>,
    info: OutputInfo,
    /// Where the pictures come as DMA-BUFs: the GPU that takes them (gpu.rs); else none (in memory).
    device: Device,
    /// Set where the GPU could not take a picture of this stream (`keep_frame`, a snapshot): the pictures are asked
    /// for in memory then.
    gpu_failed: Arc<AtomicBool>,
    /// The frame handed out last (B, G, R, X rows of `stride` bytes) and its number.
    pixels: Vec<u8>,
    stride: usize,
    seen: u64,
    /// When the stream opened, and what damages the screen until the first picture (shared by `acquire` and
    /// `snapshot_image`, which the session asks for first).
    opened: Instant,
    nudge: Mutex<Nudging>,
}

/// The transparent surface that damages the screen (None before the first poke; an error where the compositor has
/// none), the last poke, and whether a picture came (then no more pokes).
#[derive(Default)]
struct Nudging {
    nudge: Option<std::result::Result<Nudge, String>>,
    poked: Option<Instant>,
    done: bool,
}

// The stream's raw parts are PipeWire's, used under its lock.
unsafe impl Send for PortalDuplicator {}

impl PortalDuplicator {
    /// Screen `index` (`usize::MAX`: the primary one) where GNOME's own screen cast records it; elsewhere the portal
    /// session's monitor (the one the person, or the portal's settings, choose), whatever the index.
    pub(crate) fn new(index: usize) -> Result<Self> {
        let portal = queqiao_portal::session().map_err(Error::new)?;
        let shown = portal.monitor(index).map_err(Error::new)?;
        let fd = portal.pipewire().map_err(Error::new)?;
        // A virtual monitor (Super Screen) is made at the size the stream agrees on: asked for exactly.
        let asked = match portal.virtual_refresh() {
            Some(refresh) => pipewire::Asked::Exact {
                width: shown.size.0,
                height: shown.size.1,
                refresh,
            },
            None => pipewire::Asked::Default(shown.size.0, shown.size.1),
        };
        let reading = match (portal.pointer_apart, shown.pointer_node) {
            (true, None) => pipewire::Reading::PicturesAndPointer,
            _ => pipewire::Reading::Pictures,
        };
        // Where the encoder is NVIDIA's: the pictures asked for as DMA-BUFs first, in the layouts the GPU imports.
        let (gpu, mut gpu_note) = match pictures_on_gpu() {
            Ok(gpu) => (gpu, String::new()),
            Err(error) => (None, format!(", pictures in memory (the GPU: {error})")),
        };
        let dmabuf: Vec<(u32, Vec<u64>)> = gpu
            .as_ref()
            .map(|gpu| {
                vec![
                    (
                        pipewire::VIDEO_FORMAT_BGRX,
                        gpu.modifiers(gpu::DRM_FORMAT_XRGB8888),
                    ),
                    (
                        pipewire::VIDEO_FORMAT_BGRA,
                        gpu.modifiers(gpu::DRM_FORMAT_ARGB8888),
                    ),
                ]
            })
            .unwrap_or_default();
        let stream = Stream::open(fd, shown.node, asked, reading, &dmabuf).map_err(Error::new)?;
        // The pointer's own stream: without it the pictures still come (no pointer shapes then, as the report says).
        let pointer = shown.pointer_node.map(|node| {
            portal
                .pipewire()
                .and_then(|fd| Stream::open(fd, node, asked, pipewire::Reading::Pointer, &[]))
        });
        let pointer_failed = match &pointer {
            Some(Err(error)) => format!(", the pointer's stream failed ({error})"),
            _ => String::new(),
        };
        let pointer = pointer.and_then(|opened| opened.ok());
        let mut duplicator = PortalDuplicator {
            info: OutputInfo {
                adapter: "Wayland".into(),
                output: format!("{}{pointer_failed}", portal.describe()),
                width: shown.size.0,
                height: shown.size.1,
                refresh_hz: shown.refresh.map_or(0.0, f64::from),
                rotation: 0,
                method: "ScreenCast portal + PipeWire",
                left: shown.position.0,
                top: shown.position.1,
            },
            portal,
            stream,
            pointer,
            device: Device::default(),
            gpu_failed: Arc::new(AtomicBool::new(false)),
            pixels: Vec::new(),
            stride: 0,
            seen: 0,
            opened: Instant::now(),
            nudge: Mutex::new(Nudging::default()),
        };
        // The format agreed says the size PipeWire really sends (pictures may not come yet: a still screen).
        let size = duplicator
            .stream
            .size(Duration::from_secs(5))
            .map_err(Error::new)?
            .ok_or_else(|| {
                Error::new("the ScreenCast portal agreed on no picture format within 5 s".into())
            })?;
        duplicator.info.width = size.0;
        duplicator.info.height = size.1;
        if shown.refresh.is_none() {
            duplicator.info.refresh_hz = duplicator.stream.frame_rate().unwrap_or(0.0);
        }
        // Pictures as DMA-BUFs where the desktop agreed (its format names a layout): the encoder opens CUDA on that
        // GPU (the capture's Device).
        match (duplicator.stream.modifier(), gpu) {
            (Some(modifier), Some(gpu)) => {
                gpu_note = format!(
                    ", pictures on the GPU ({}; DMA-BUF, layout {modifier:#x})",
                    gpu.description()
                );
                duplicator.info.method = "ScreenCast + PipeWire, DMA-BUF";
                duplicator.device = Device { gpu: Some(gpu) };
            }
            (None, Some(_)) => {
                gpu_note = ", pictures in memory (the desktop gives no DMA-BUF)".into()
            }
            _ => {}
        }
        // The format agreed: a virtual monitor exists now (Super Screen), and is set out as it should be.
        duplicator.portal.stream_ready();
        duplicator.info.output =
            format!("{}{pointer_failed}{gpu_note}", duplicator.portal.describe());
        Ok(duplicator)
    }

    /// The GPU its pictures are on (see [`Device`]).
    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    /// After the GPU failed a picture: asked for in memory from now on (later captures in this process too).
    fn leave_gpu_if_failed(&mut self) {
        if self.gpu_failed.load(Ordering::Relaxed) && self.device.gpu.is_some() {
            gpu::fail("the GPU could not take a picture");
            self.device.gpu = None;
            let _ = self.stream.memory_only();
        }
    }

    pub(crate) fn info(&self) -> &OutputInfo {
        &self.info
    }

    /// Before the first picture: damages the screen (after 100 ms without one, then every 250 ms) where the
    /// compositor lets this (the layer shell), so a still screen sends one. More than once: xdg-desktop-portal-wlr may
    /// give the first change to a capture of an earlier session still waiting for one.
    fn nudge_until_first(&self) {
        let Ok(mut state) = self.nudge.lock() else {
            return;
        };
        if state.done
            || self.opened.elapsed() < Duration::from_millis(100)
            || state
                .poked
                .is_some_and(|at| at.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        state.poked = Some(Instant::now());
        if let Ok(nudge) = state.nudge.get_or_insert_with(Nudge::new)
            && nudge.poke().is_err()
        {
            state.nudge = Some(Err("the poke failed".into()));
        }
    }

    /// A picture came: the surface goes, and no more pokes.
    fn first_came(&self) {
        if let Ok(mut state) = self.nudge.lock()
            && !state.done
        {
            state.done = true;
            state.nudge = None;
        }
    }

    /// A new pointer shape (the portal's metadata mode) since it was last taken: alpha blended, B, G, R, A rows
    /// (the "colour" kind, as the X11 capture gives it). None where the portal draws the pointer into the pictures.
    pub(crate) fn take_pointer_shape(&mut self) -> Option<PointerShapeRaw> {
        let image = self
            .pointer
            .as_ref()
            .unwrap_or(&self.stream)
            .take_pointer_shape()?;
        Some(PointerShapeRaw {
            kind: 2,
            width: image.width,
            height: image.height,
            pitch: image.width * 4,
            hot_x: image.hot_x,
            hot_y: image.hot_y,
            data: image.bgra,
        })
    }

    /// The pointer's visibility (metadata mode), when it changed since it was last taken.
    pub(crate) fn take_pointer_visible(&mut self) -> Option<bool> {
        self.pointer
            .as_ref()
            .unwrap_or(&self.stream)
            .take_pointer_visible()
    }

    /// The next frame: the newest since the last one, at once if one came, else after waiting up to `timeout_ms`.
    pub(crate) fn acquire(&mut self, timeout_ms: u32) -> Result<Option<Frame>> {
        self.leave_gpu_if_failed();
        self.nudge_until_first();
        let (width, height) = (self.info.width, self.info.height);
        let (pixels, stride) = (&mut self.pixels, &mut self.stride);
        let taken = self
            .stream
            .next(
                self.seen,
                Duration::from_millis(u64::from(timeout_ms)),
                |frame| {
                    if (frame.width, frame.height) != (width, height) {
                        return Err(Error::restart(format!(
                            "the shared screen is {}x{} now (was {width}x{height})",
                            frame.width, frame.height
                        )));
                    }
                    if let Some(picture) = frame.dmabuf.take() {
                        return Ok((frame.sequence, frame.arrived_qpc, Some(picture)));
                    }
                    pixels.clear();
                    pixels.extend_from_slice(&frame.pixels);
                    *stride = frame.stride;
                    // R, G, B order (RGBx, RGBA): to B, G, R, X as the encoders take it.
                    if frame.format == pipewire::VIDEO_FORMAT_RGBX
                        || frame.format == pipewire::VIDEO_FORMAT_RGBA
                    {
                        for pixel in pixels.as_chunks_mut::<4>().0 {
                            pixel.swap(0, 2);
                        }
                    }
                    Ok((frame.sequence, frame.arrived_qpc, None))
                },
            )
            .map_err(Error::restart)?;
        let Some(taken) = taken else {
            return Ok(None);
        };
        let (sequence, arrived, picture) = taken?;
        let gpu = match picture {
            Some(picture) => {
                // A DMA-BUF still on its way after the GPU failed (before pictures come in memory): passed over.
                let Some(gpu) = self.device.gpu.clone() else {
                    self.seen = sequence;
                    return Ok(None);
                };
                Some(GpuFrame {
                    gpu,
                    picture,
                    failed: self.gpu_failed.clone(),
                })
            }
            None if self.pixels.len() < self.stride * height as usize => {
                return Err(Error::restart(format!(
                    "a picture of {} bytes for {width}x{height} (stride {})",
                    self.pixels.len(),
                    self.stride
                )));
            }
            None => None,
        };
        let accumulated = (sequence - self.seen).min(u64::from(u32::MAX)) as u32;
        self.seen = sequence;
        self.first_came();
        let (stride, pixels) = match gpu {
            Some(_) => (width as usize * 4, std::ptr::null()),
            None => (self.stride, self.pixels.as_ptr()),
        };
        Ok(Some(Frame {
            present_qpc: arrived.max(1),
            acquired_qpc: qpc_now(),
            accumulated: accumulated.max(1),
            width,
            height,
            stride,
            pixels,
            gpu,
        }))
    }

    /// The screen now: the newest picture, as a BGRA image.
    pub(crate) fn snapshot_image(&self) -> Result<BgraImage> {
        let (width, height) = (self.info.width as usize, self.info.height as usize);
        // Asked for right after the stream opened: a still screen (KWin, wlroots) sends a picture only once poked.
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            self.nudge_until_first();
            let image = self.take_image(width, height)?;
            if let Some(image) = image {
                self.first_came();
                return Ok(image);
            }
            if Instant::now() >= until {
                return Err(Error::new("no picture from the ScreenCast portal".into()));
            }
        }
    }

    /// The newest picture as a BGRA image, waiting up to 250 ms for one. A DMA-BUF is read back from the GPU; where
    /// the GPU cannot, the pictures are asked for in memory (none until one comes).
    fn take_image(&self, width: usize, height: usize) -> Result<Option<BgraImage>> {
        let taken = self
            .stream
            .next(0, Duration::from_millis(250), |frame| {
                if let Some(picture) = &frame.dmabuf {
                    return Err(picture.try_clone());
                }
                let mut pixels = Vec::with_capacity(width * height * 4);
                for row in frame.pixels.chunks(frame.stride.max(1)).take(height) {
                    pixels.extend_from_slice(&row[..(width * 4).min(row.len())]);
                }
                let rgb = frame.format == pipewire::VIDEO_FORMAT_RGBX
                    || frame.format == pipewire::VIDEO_FORMAT_RGBA;
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    if rgb {
                        pixel.swap(0, 2);
                    }
                    pixel[3] = 255;
                }
                Ok(BgraImage {
                    width: width as u32,
                    height: height as u32,
                    pixels,
                })
            })
            .map_err(Error::new)?;
        let picture = match taken {
            None => return Ok(None),
            Some(Ok(image)) => return Ok(Some(image)),
            Some(Err(picture)) => picture,
        };
        let gpu = self
            .device
            .gpu
            .as_ref()
            .filter(|_| !self.gpu_failed.load(Ordering::Relaxed));
        let Some(gpu) = gpu else {
            // The GPU failed already: waiting for the pictures in memory.
            std::thread::sleep(Duration::from_millis(10));
            return Ok(None);
        };
        match picture.and_then(|picture| gpu.read_dmabuf(&picture)) {
            Ok(image) => Ok(Some(image)),
            Err(error) => {
                self.gpu_failed.store(true, Ordering::Relaxed);
                gpu::fail(&error);
                let _ = self.stream.memory_only();
                Ok(None)
            }
        }
    }
}

/// The GPU to take the pictures on as DMA-BUFs (gpu.rs): where the encoder is NVIDIA's (its library is there, software
/// encoding not forced), unless memory is forced (`capture:shm`) or the GPU's path failed in this process already.
/// `capture:dmabuf` asks for it whatever the encoder (tests).
fn pictures_on_gpu() -> std::result::Result<Option<Arc<Gpu>>, String> {
    match queqiao_core::forced("capture").as_deref() {
        Some("shm") => return Ok(None),
        Some("dmabuf" | "dmabuf-fails") => return Gpu::shared().map(Some),
        _ => {}
    }
    if gpu::failed()
        || queqiao_core::forced("encode").as_deref() == Some("software")
        || !nvidia_encoder()
    {
        return Ok(None);
    }
    Gpu::shared().map(Some)
}

/// Whether NVIDIA's encoder library is on this system (NVENC opens it itself).
fn nvidia_encoder() -> bool {
    let library = unsafe {
        libc::dlopen(
            c"libnvidia-encode.so.1".as_ptr(),
            libc::RTLD_LAZY | libc::RTLD_LOCAL,
        )
    };
    if library.is_null() {
        return false;
    }
    unsafe { libc::dlclose(library) };
    true
}
