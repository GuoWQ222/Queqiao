//! Puts decoded pictures into the session window on X11 (Windows: present.rs):
//! - the GPU where OpenGL 3.3 through EGL is there and is not a software renderer (gl.rs);
//! - else the CPU, or with QUEQIAO_PRESENTER=cpu: converted and scaled (yuv.rs: BT.709 limited range in, the aspect
//!   ratio kept, black bars around) into an image the X server shares with this process (MIT-SHM), else sent in the
//!   request (a display over the network). Works without a GPU (Xvfb, virtual machines). Also where the GPU fails
//!   during the session: its window goes and the CPU draws from then on.

use std::sync::{Arc, atomic::{AtomicU32, Ordering}};

use queqiao_capture::{Context, Device};
use crate::Placement;
use queqiao_codec::{Picture, PictureFormat};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
use x11rb::rust_connection::RustConnection;

use super::gl::GlPresenter;
use super::window::Window;
use super::{Error, Result, x11_error};
use crate::yuv::{Layout, picture_to_bgra_placed};

/// A System V shared memory segment attached here and to the X server.
struct Segment {
    address: *mut u8,
    size: usize,
    xid: u32,
}

impl Segment {
    fn new(connection: &RustConnection, size: usize) -> Result<Segment> {
        let id = unsafe { libc::shmget(libc::IPC_PRIVATE, size, libc::IPC_CREAT | 0o600) };
        if id < 0 {
            return Err(format!("shmget: {}", std::io::Error::last_os_error()).into());
        }
        let address = unsafe { libc::shmat(id, std::ptr::null(), 0) };
        if address as isize == -1 {
            unsafe { libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut()) };
            return Err(format!("shmat: {}", std::io::Error::last_os_error()).into());
        }
        let segment = Segment {
            address: address.cast(),
            size,
            xid: connection.generate_id().map_err(x11_error)?,
        };
        let attached = connection
            .shm_attach(segment.xid, id as u32, false)
            .map_err(x11_error)
            .and_then(|cookie| cookie.check().map_err(x11_error));
        // Marked for removal now: it goes once both sides detached, also if this process ends abruptly.
        unsafe { libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut()) };
        attached.map(|()| segment)
    }

    fn bytes(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.address, self.size) }
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        unsafe { libc::shmdt(self.address.cast()) };
    }
}

/// X11 data the drawing thread needs. The window owns its event connection.
pub struct PresenterTarget {
    pub(super) window: u32,
    pub(super) size: (u32, u32),
    pub(super) top: i16,
    depth: u8,
    video_child: Arc<AtomicU32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PresentGeometry {
    pub placement: Placement,
    top: i16,
}

impl PresentGeometry {
    pub fn for_window(window: &Window, size: (u32, u32)) -> Self {
        Self { placement: window.placement(size), top: window.picture_top() }
    }
}

impl PresenterTarget {
    pub fn for_window(window: &Window) -> Self {
        Self {
            window: window.window, size: window.client_size(), top: window.picture_top(),
            depth: window.depth, video_child: window.video_child.clone(),
        }
    }
}

pub struct Presenter {
    video_child: Arc<AtomicU32>,
    connection: RustConnection,
    window: u32,
    gc: u32,
    depth: u8,
    /// The shared image and the window size it is for; None without MIT-SHM.
    shared: Option<(Segment, (u32, u32))>,
    shm: bool,
    /// The image when it goes in the request.
    image: Vec<u8>,
    /// The GPU's drawing, while it works.
    gpu: Option<GlPresenter>,
    /// A picture on the GPU copied into memory, for the CPU.
    scratch: Vec<u8>,
}

impl Presenter {
    pub fn new(_device: &Device, _context: &Context, window: &Window) -> Result<Presenter> {
        Self::for_target(PresenterTarget::for_window(window))
    }

    pub fn for_target(target: PresenterTarget) -> Result<Presenter> {
        let (connection, _) = x11rb::connect(None).map_err(x11_error)?;
        let gc = connection.generate_id().map_err(x11_error)?;
        connection
            .create_gc(gc, target.window, &Default::default())
            .map_err(x11_error)?;
        let shm = connection
            .shm_query_version()
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some();
        let asked = std::env::var("QUEQIAO_PRESENTER").unwrap_or_default();
        let gpu = if asked == "cpu" {
            Err(Error::from("the CPU was asked for (QUEQIAO_PRESENTER=cpu)"))
        } else {
            GlPresenter::new(&target, asked == "gpu")
        };
        let gpu = match gpu {
            Ok(gpu) => Some(gpu),
            Err(why) => {
                if asked != "cpu" {
                    eprintln!("Queqiao: OpenGL: {}; drawing on the CPU", why.message());
                }
                None
            }
        };
        if let Some(gpu) = &gpu {
            target.video_child.store(gpu.child(), Ordering::Release);
        }
        Ok(Presenter {
            connection,
            video_child: target.video_child,
            window: target.window,
            gc,
            depth: target.depth,
            shared: None,
            shm,
            image: Vec::new(),
            gpu,
            scratch: Vec::new(),
        })
    }

    pub fn description(&self) -> String {
        if let Some(gpu) = &self.gpu {
            return gpu.description();
        }
        format!(
            "CPU (BT.709, bilinear, aspect kept) into {}",
            if self.shm {
                "an X11 shared-memory image"
            } else {
                "X11 requests (no shared memory)"
            }
        )
    }

    /// Shows a decoded picture of `size` (width, height) in the window, scaled to its drawing area (below its title
    /// bar).
    pub fn show(&mut self, picture: &Picture, size: (u32, u32), window: &Window) -> Result<()> {
        self.show_placed(picture, size, PresentGeometry::for_window(window, size))
    }

    pub fn show_placed(&mut self, picture: &Picture, size: (u32, u32), geometry: PresentGeometry) -> Result<()> {
        if let Some(gpu) = self.gpu.as_mut() {
            match gpu.show(picture, size, geometry.placement, geometry.top) {
                Ok(()) => return Ok(()),
                // The CPU from now on (the GPU's window goes with it, the session window shows again).
                Err(why) => {
                    eprintln!(
                        "Queqiao: OpenGL: {}; drawing on the CPU from now on",
                        why.message()
                    );
                    self.gpu = None;
                    self.video_child.store(0, Ordering::Release);
                }
            }
        }
        // A picture on the GPU is copied into memory first.
        let mut scratch = std::mem::take(&mut self.scratch);
        let shown = self.show_cpu(picture, size, geometry, &mut scratch);
        self.scratch = scratch;
        shown
    }

    fn show_cpu(
        &mut self,
        picture: &Picture,
        size: (u32, u32),
        geometry: PresentGeometry,
        scratch: &mut Vec<u8>,
    ) -> Result<()> {
        let data = picture.bytes(scratch)?;
        // Where the window places it (fitted, or a part at its own size beside the scroll bars).
        let placement = geometry.placement;
        let (width, height) = placement.area;
        let top = geometry.top;
        let bytes = width as usize * height as usize * 4;
        let layout = match picture.format {
            PictureFormat::Nv12 => Layout::Nv12,
            PictureFormat::P016 => Layout::P010,
            PictureFormat::Yuv444 => Layout::Yuv444,
            PictureFormat::Yuv444P16 => Layout::Yuv444P16,
        };
        let need = layout.bytes(picture.pitch, picture.rows);
        if data.len() < need || size.0 as usize > picture.pitch {
            return Err(format!(
                "a picture of {} bytes for {}x{} (pitch {})",
                data.len(),
                size.0,
                size.1,
                picture.pitch
            )
            .into());
        }
        let picture_size = (size.0 as usize, size.1 as usize);
        let window_size = (width as usize, height as usize);
        if self.shm {
            if self
                .shared
                .as_ref()
                .is_none_or(|(_, at)| *at != (width, height))
            {
                self.shared = None;
                match Segment::new(&self.connection, bytes) {
                    Ok(segment) => self.shared = Some((segment, (width, height))),
                    // Shared memory refused (another host): the requests from now on.
                    Err(_) => self.shm = false,
                }
            }
            if let Some((segment, _)) = self.shared.as_mut() {
                picture_to_bgra_placed(
                    data,
                    picture.pitch,
                    picture.rows,
                    layout,
                    picture_size,
                    segment.bytes(),
                    window_size,
                    placement.source,
                    placement.dest,
                );
                self.connection
                    .shm_put_image(
                        self.window,
                        self.gc,
                        width as u16,
                        height as u16,
                        0,
                        0,
                        width as u16,
                        height as u16,
                        0,
                        top,
                        self.depth,
                        ImageFormat::Z_PIXMAP.into(),
                        false,
                        segment.xid,
                        0,
                    )
                    .map_err(x11_error)?;
                // The image is drawn before it is written again.
                self.connection
                    .get_input_focus()
                    .map_err(x11_error)?
                    .reply()
                    .map_err(x11_error)?;
                return Ok(());
            }
        }
        self.image.resize(bytes, 0);
        picture_to_bgra_placed(
            data,
            picture.pitch,
            picture.rows,
            layout,
            picture_size,
            &mut self.image,
            window_size,
            placement.source,
            placement.dest,
        );
        // In bands that fit a request.
        let row = width as usize * 4;
        let band = ((self.connection.maximum_request_bytes() - 64) / row.max(1)).max(1);
        for (index, rows) in self.image.chunks(band * row).enumerate() {
            self.connection
                .put_image(
                    ImageFormat::Z_PIXMAP,
                    self.window,
                    self.gc,
                    width as u16,
                    (rows.len() / row) as u16,
                    0,
                    top + (index * band) as i16,
                    0,
                    self.depth,
                    rows,
                )
                .map_err(x11_error)?;
        }
        self.connection.flush().map_err(x11_error)
    }
}
