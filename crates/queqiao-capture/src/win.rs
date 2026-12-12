//! Screen capture on Windows: DXGI Desktop Duplication (see lib.rs).

use windows::Win32::Foundation::{E_UNEXPECTED, HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ROP_CODE, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{Error, Interface, Result};

use crate::{BgraImage, OutputInfo, PointerShapeRaw, ScreenSummary};

#[path = "win_hdr.rs"]
mod hdr;

/// The GPU device frames live on, by its platform-neutral name (Linux has its own `Device`): what the encoder and
/// the converter are opened on.
pub type Device = ID3D11Device;
/// The device's immediate context, by its platform-neutral name.
pub type Context = ID3D11DeviceContext;

/// One screen update. The texture belongs to the duplication and stays valid until the next
/// [`Duplicator::acquire`] or [`Duplicator::release`].
pub struct Frame {
    pub texture: ID3D11Texture2D,
    /// QueryPerformanceCounter time at which the update reached the screen; 0 if only the mouse moved.
    pub present_qpc: i64,
    /// QueryPerformanceCounter time at which `acquire` returned.
    pub acquired_qpc: i64,
    /// Screen updates since the previous frame; more than 1 means updates were merged (we were late).
    pub accumulated: u32,
}

/// Desktop duplication of one screen, with the D3D11 device it runs on.
pub struct Duplicator {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    hdr_output: bool,
    hdr: Option<hdr::SdrDesktop>,
    info: OutputInfo,
    holding_frame: bool,
    /// Why a frame could not be given back: from then on the duplication takes none (see [`Duplicator::release`]).
    lost: Option<Error>,
    staging: Option<(ID3D11Texture2D, (u32, u32))>,
    /// A new pointer shape since it was last taken.
    pointer_shape: Option<PointerShapeRaw>,
    /// The pointer's visibility as last seen, and whether it changed since it was last taken.
    pointer_visible: Option<bool>,
    pointer_visible_changed: bool,
    /// The screen's place on the desktop (left, top, right, bottom; physical pixels).
    desktop: (i32, i32, i32, i32),
}

impl Duplicator {
    /// Starts duplicating the main screen: the one whose top-left corner is the desktop's origin. On PCs
    /// with virtual display drivers (other remote-control tools install them) the first screen DXGI lists
    /// is not necessarily the real one.
    pub fn primary() -> Result<Self> {
        let screens = attached_outputs()?;
        let main = screens
            .iter()
            .position(|(_, _, desc)| {
                let origin = desc.DesktopCoordinates;
                origin.left == 0 && origin.top == 0
            })
            .unwrap_or(0);
        let Some((adapter, output, _)) = screens.into_iter().nth(main) else {
            return Err(Error::new(DXGI_ERROR_NOT_FOUND, "no screen is attached"));
        };
        Self::open(adapter, output)
    }

    /// Starts duplicating screen `index`, counting the screens attached to the desktop across all GPUs
    /// in DXGI's order. The D3D11 device is created on the GPU that drives that screen.
    pub fn new(index: usize) -> Result<Self> {
        let screens = attached_outputs()?;
        let count = screens.len();
        let Some((adapter, output, _)) = screens.into_iter().nth(index) else {
            let text = format!("screen {index} not found ({count} attached)");
            return Err(Error::new(DXGI_ERROR_NOT_FOUND, text));
        };
        Self::open(adapter, output)
    }

    fn open(adapter: IDXGIAdapter1, output: IDXGIOutput) -> Result<Self> {
        let (device, context) = create_device(&adapter)?;
        let (duplication, method) = duplicate(&output, &device)?;
        let desc = unsafe { duplication.GetDesc() };
        let adapter_desc = unsafe { adapter.GetDesc1() }?;
        let output_desc = unsafe { output.GetDesc() }?;
        let hdr = (desc.ModeDesc.Format == Common::DXGI_FORMAT_R16G16B16A16_FLOAT)
            .then(|| hdr::SdrDesktop::new(&device, &desc.ModeDesc, output_desc.DeviceName))
            .transpose()?;
        let rate = desc.ModeDesc.RefreshRate;
        let info = OutputInfo {
            adapter: wide_to_string(&adapter_desc.Description),
            output: wide_to_string(&output_desc.DeviceName),
            width: desc.ModeDesc.Width,
            height: desc.ModeDesc.Height,
            refresh_hz: f64::from(rate.Numerator) / f64::from(rate.Denominator.max(1)),
            rotation: rotation_degrees(desc.Rotation),
            method,
            left: output_desc.DesktopCoordinates.left,
            top: output_desc.DesktopCoordinates.top,
        };
        Ok(Self {
            device,
            context,
            duplication,
            hdr_output: output
                .cast::<IDXGIOutput6>()
                .ok()
                .and_then(|output| unsafe { output.GetDesc1() }.ok())
                .is_some_and(|desc| {
                    desc.ColorSpace == Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                }),
            hdr,
            info,
            holding_frame: false,
            lost: None,
            staging: None,
            pointer_shape: None,
            pointer_visible: None,
            pointer_visible_changed: false,
            desktop: (
                output_desc.DesktopCoordinates.left,
                output_desc.DesktopCoordinates.top,
                output_desc.DesktopCoordinates.right,
                output_desc.DesktopCoordinates.bottom,
            ),
        })
    }

    /// The cached, un-tonemapped scRGB desktop of this duplication's HDR target.
    pub fn hdr_picture(&self) -> Option<ID3D11Texture2D> {
        if !self.hdr_output {
            return None;
        }
        self.hdr.as_ref()?.linear_picture()
    }

    pub fn info(&self) -> &OutputInfo {
        &self.info
    }

    /// The screen's current picture through GDI, in memory. Desktop duplication only delivers changes
    /// (and its first frame can be empty), so on a still screen this is the way to a first picture.
    pub fn snapshot_image(&mut self) -> Result<BgraImage> {
        if self.hdr.is_some() {
            // GDI cannot recover the SDR desktop white from an HDR scan-out. Use the same
            // normalized picture as the live encoder, including for the first still frame.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            loop {
                if let Some(frame) = self.acquire(50)?
                    && frame.present_qpc != 0
                {
                    let image = self.copy_to_cpu(&frame);
                    self.release()?;
                    return image;
                }
                if let Some(texture) = self.hdr.as_ref().and_then(|hdr| hdr.last_picture()) {
                    return self.read_bgra(&texture);
                }
                if std::time::Instant::now() >= deadline {
                    return Err(Error::new(
                        DXGI_ERROR_WAIT_TIMEOUT,
                        "waiting for first HDR desktop frame",
                    ));
                }
            }
        }
        let (width, height) = (self.info.width as i32, self.info.height as i32);
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let bitmap_info = BITMAPINFO {
            bmiHeader: header,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        unsafe {
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let image = CreateDIBSection(
                Some(screen),
                &bitmap_info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
            .and_then(|bitmap| {
                let previous = SelectObject(memory, bitmap.into());
                let rop = ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0);
                let (left, top) = (self.info.left, self.info.top);
                let copied = BitBlt(memory, 0, 0, width, height, Some(screen), left, top, rop);
                SelectObject(memory, previous);
                let length = width as usize * height as usize * 4;
                let image = copied.map(|()| BgraImage {
                    width: width as u32,
                    height: height as u32,
                    pixels: std::slice::from_raw_parts(bits.cast::<u8>(), length).to_vec(),
                });
                let _ = DeleteObject(bitmap.into());
                image
            });
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            image
        }
    }

    /// The D3D11 device that owns the frame textures (the encoder must use the same device).
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    /// Waits up to `timeout_ms` for the next screen update; `Ok(None)` if nothing changed in that time.
    /// Releases the previous frame first. After an error, check [`needs_restart`].
    ///
    /// The first frame after the duplication starts can be a mouse-only update (`present_qpc == 0`)
    /// whose texture is still empty (measured in M1 step 1: all black). Only frames with
    /// `present_qpc != 0` carry a new desktop image.
    pub fn acquire(&mut self, timeout_ms: u32) -> Result<Option<Frame>> {
        self.release()?;
        if let Some(error) = &self.lost {
            return Err(error.clone());
        }
        if let Some(texture) = self
            .hdr
            .as_mut()
            .and_then(|hdr| hdr.refresh_white(&self.context))
        {
            let now = qpc_now();
            return Ok(Some(Frame {
                texture,
                present_qpc: now,
                acquired_qpc: now,
                accumulated: 1,
            }));
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let dup = &self.duplication;
        let result = unsafe { dup.AcquireNextFrame(timeout_ms, &mut info, &mut resource) };
        let acquired_qpc = qpc_now();
        match result {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(error) => return Err(error),
        }
        self.holding_frame = true;
        // The pointer: its visibility when it changed, its shape when there is a new one.
        if info.LastMouseUpdateTime != 0 {
            // Hidden, the duplication says: Windows asked as well. A pointer it shows on this screen is shown (a tablet's
            // picture lost its pointer while a window was dragged, and had it back only from a new session, 2026-12-05).
            // A program that hides it (a game: ShowCursor, no cursor) and touch or pen input still hide it.
            let visible =
                info.PointerPosition.Visible.as_bool() || cursor_shown_within(self.desktop);
            if self.pointer_visible != Some(visible) {
                self.pointer_visible = Some(visible);
                self.pointer_visible_changed = true;
            }
        }
        if info.PointerShapeBufferSize > 0 {
            let mut buffer = vec![0u8; info.PointerShapeBufferSize as usize];
            let mut required = 0u32;
            let mut shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let fetched = unsafe {
                dup.GetFramePointerShape(
                    info.PointerShapeBufferSize,
                    buffer.as_mut_ptr().cast(),
                    &mut required,
                    &mut shape,
                )
            };
            if fetched.is_ok() {
                buffer.truncate(required as usize);
                self.pointer_shape = Some(PointerShapeRaw {
                    kind: shape.Type,
                    width: shape.Width,
                    height: shape.Height,
                    pitch: shape.Pitch,
                    hot_x: shape.HotSpot.x,
                    hot_y: shape.HotSpot.y,
                    data: buffer,
                });
            }
        }
        let resource = resource.ok_or_else(|| Error::from(E_UNEXPECTED))?;
        let texture: ID3D11Texture2D = resource.cast()?;
        let texture = match &mut self.hdr {
            Some(hdr) => hdr.picture(&self.context, &texture, info.LastPresentTime != 0),
            None => texture,
        };
        Ok(Some(Frame {
            texture,
            present_qpc: info.LastPresentTime,
            acquired_qpc,
            accumulated: info.AccumulatedFrames,
        }))
    }

    /// A new pointer shape since the last call (Windows gives one when it changes, and after duplication starts
    /// once the pointer moves).
    pub fn take_pointer_shape(&mut self) -> Option<PointerShapeRaw> {
        self.pointer_shape.take()
    }

    /// The pointer's visibility when it changed since the last call.
    /// What Windows says of its pointer now, for the session's report when the capture says it hid or showed: shown,
    /// hidden or suppressed (the last input was touch or pen), its cursor, and the class of the window under it (a
    /// report of 2026-12-05: the pointer went from a tablet's picture while a window was dragged).
    pub fn cursor_note() -> String {
        use windows::Win32::UI::WindowsAndMessaging::{
            CURSORINFO, GetClassNameW, GetCursorInfo, WindowFromPoint,
        };
        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetCursorInfo(&mut info) }.is_err() {
            return format!("GetCursorInfo: {}", Error::from_thread().message());
        }
        let state = match info.flags.0 {
            0 => "hidden".to_string(),
            1 => "showing".to_string(),
            2 => "suppressed (touch or pen)".to_string(),
            other => format!("flags {other:#x}"),
        };
        let window = unsafe { WindowFromPoint(info.ptScreenPos) };
        let mut class = [0u16; 64];
        let length = if window.is_invalid() {
            0
        } else {
            unsafe { GetClassNameW(window, &mut class) }
        };
        format!(
            "cursor {state}, handle {:#x}, over a window of class \"{}\"",
            info.hCursor.0 as usize,
            String::from_utf16_lossy(&class[..length.max(0) as usize])
        )
    }

    pub fn take_pointer_visible(&mut self) -> Option<bool> {
        if self.pointer_visible_changed {
            self.pointer_visible_changed = false;
            self.pointer_visible
        } else {
            None
        }
    }

    /// Gives the current frame back to Windows (the next `acquire` does this by itself).
    ///
    /// A frame Windows did not take back (the desktop switched between taking and giving it back: ACCESS_LOST) stays
    /// the duplication's, which then refuses every next frame with INVALID_CALL, an error the callers did not take for
    /// "open it again": the session ended at Ctrl+Alt+Del (2026-12-05). The callers give frames back without looking
    /// at the result, so the error is kept and every next `acquire` returns it.
    pub fn release(&mut self) -> Result<()> {
        if self.holding_frame {
            self.holding_frame = false;
            if let Err(error) = unsafe { self.duplication.ReleaseFrame() } {
                self.lost = Some(error.clone());
                return Err(error);
            }
        }
        Ok(())
    }

    /// Copies a frame into memory. Slow path, for checks, thumbnails and a software encoder.
    pub fn copy_to_cpu(&mut self, frame: &Frame) -> Result<BgraImage> {
        self.read_bgra(&frame.texture)
    }

    fn read_bgra(&mut self, texture: &ID3D11Texture2D) -> Result<BgraImage> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let staging = self.staging_texture(&desc)?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.CopyResource(&staging, texture);
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let row_bytes = desc.Width as usize * 4;
        let mut pixels = vec![0u8; row_bytes * desc.Height as usize];
        let base = mapped.pData.cast::<u8>();
        let pitch = mapped.RowPitch as usize;
        for (y, row) in pixels.chunks_exact_mut(row_bytes).enumerate() {
            let source = unsafe { std::slice::from_raw_parts(base.add(y * pitch), row_bytes) };
            row.copy_from_slice(source);
        }
        unsafe { self.context.Unmap(&staging, 0) };
        Ok(BgraImage {
            width: desc.Width,
            height: desc.Height,
            pixels,
        })
    }

    /// CPU-readable texture of the frame's size, created once and reused.
    fn staging_texture(&mut self, frame: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
        let size = (frame.Width, frame.Height);
        let cached = self.staging.as_ref().filter(|(_, s)| *s == size);
        if let Some((texture, _)) = cached {
            return Ok(texture.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..*frame
        };
        let mut out: Option<ID3D11Texture2D> = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut out)) }?;
        let texture = out.ok_or_else(|| Error::from(E_UNEXPECTED))?;
        self.staging = Some((texture.clone(), size));
        Ok(texture)
    }
}

/// True if the duplication must be created again: desktop switch (login screen, UAC), display mode
/// change, or a full-screen exclusive application (ACCESS_LOST); or a frame it still holds, which it can no longer
/// give back (INVALID_CALL: see [`Duplicator::release`]), so that only a new duplication goes on.
pub fn needs_restart(error: &Error) -> bool {
    error.code() == DXGI_ERROR_ACCESS_LOST || error.code() == DXGI_ERROR_INVALID_CALL
}

/// Current QueryPerformanceCounter value, the clock of [`Frame::present_qpc`].
pub fn qpc_now() -> i64 {
    let mut now = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut now) };
    now
}

/// QueryPerformanceCounter ticks per second.
pub fn qpc_frequency() -> i64 {
    let mut frequency = 0;
    let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
    frequency
}

/// The screens attached to the desktop, in `Duplicator::new`'s order.
pub fn screens() -> Result<Vec<ScreenSummary>> {
    Ok(attached_outputs()?
        .into_iter()
        .enumerate()
        .map(|(index, (_, _, desc))| {
            let area = desc.DesktopCoordinates;
            ScreenSummary {
                index,
                width: (area.right - area.left).max(0) as u32,
                height: (area.bottom - area.top).max(0) as u32,
                primary: area.left == 0 && area.top == 0,
            }
        })
        .collect())
}

/// The GDI names of the screens ("\\.\DISPLAY1"), in [`screens`]' order: what the display settings functions take.
pub fn screen_names() -> Result<Vec<String>> {
    Ok(attached_outputs()?
        .into_iter()
        .map(|(_, _, desc)| wide_to_string(&desc.DeviceName))
        .collect())
}

/// The index (as [`screens`] counts them) of the screen Windows names `name` ("\\.\DISPLAY3").
pub fn screen_index_named(name: &str) -> Option<usize> {
    screen_names()
        .ok()?
        .iter()
        .position(|screen| screen.eq_ignore_ascii_case(name))
}

/// The screens attached to the desktop, across all GPUs, with the GPU each belongs to.
/// A screen's D3D11 device and description, without duplicating it: for a session that starts while another
/// desktop takes input (the sign-in or lock screen), whose pictures come from the service's desktop helper.
/// `index` counts screens as [`screens`] does; `None` is the main screen (as [`Duplicator::primary`]).
pub struct ScreenDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub info: OutputInfo,
    pub index: usize,
}

pub fn screen_device(index: Option<usize>) -> Result<ScreenDevice> {
    let screens = attached_outputs()?;
    let count = screens.len();
    let index = index.unwrap_or_else(|| {
        screens
            .iter()
            .position(|(_, _, desc)| {
                let origin = desc.DesktopCoordinates;
                origin.left == 0 && origin.top == 0
            })
            .unwrap_or(0)
    });
    let Some((adapter, _, desc)) = screens.into_iter().nth(index) else {
        let text = format!("screen {index} not found ({count} attached)");
        return Err(Error::new(DXGI_ERROR_NOT_FOUND, text));
    };
    let (device, context) = create_device(&adapter)?;
    let adapter_desc = unsafe { adapter.GetDesc1() }?;
    let area = desc.DesktopCoordinates;
    let info = OutputInfo {
        adapter: wide_to_string(&adapter_desc.Description),
        output: wide_to_string(&desc.DeviceName),
        width: (area.right - area.left).max(1) as u32,
        height: (area.bottom - area.top).max(1) as u32,
        // Not known without a duplication; the pictures come at most 30 a second anyway.
        refresh_hz: 60.0,
        rotation: rotation_degrees(desc.Rotation),
        method: "none (pictures from the desktop helper)",
        left: area.left,
        top: area.top,
    };
    Ok(ScreenDevice {
        device,
        context,
        info,
        index,
    })
}

/// The GPUs in the order to pick one when the screen does not decide: discrete first, then integrated (Windows'
/// high-performance order; the user's rule, 2026-11-23: on a PC with an RTX 5080 and the processor's Radeon
/// graphics, the 5080), software adapters left out. Windows before 1803 (no IDXGIFactory6): the plain order.
pub fn gpus_by_preference() -> Vec<(IDXGIAdapter1, String)> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut adapters = Vec::new();
    if let Ok(factory6) = factory.cast::<IDXGIFactory6>() {
        for index in 0.. {
            let Ok(adapter) = (unsafe {
                factory6.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                    index,
                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                )
            }) else {
                break;
            };
            adapters.push(adapter);
        }
    } else {
        for index in 0.. {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
                break;
            };
            adapters.push(adapter);
        }
    }
    adapters
        .into_iter()
        .filter_map(|adapter| {
            let desc = unsafe { adapter.GetDesc1() }.ok()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                return None;
            }
            Some((adapter, wide_to_string(&desc.Description)))
        })
        .collect()
}

/// The GPUs in the order the viewer picks one: the GPU showing the primary screen first (its window opens there, and
/// no picture then crosses between GPUs), then the others discrete first (the user's choice, 2026-11-23: screen
/// first, then capability, then discrete before integrated; for decoding, capability is what the viewer offers).
pub fn gpus_screen_first() -> Vec<(IDXGIAdapter1, String)> {
    let luid = |adapter: &IDXGIAdapter1| {
        unsafe { adapter.GetDesc1() }
            .ok()
            .map(|desc| (desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart))
    };
    let primary = unsafe {
        windows::Win32::Graphics::Gdi::MonitorFromPoint(
            POINT { x: 0, y: 0 },
            windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY,
        )
    };
    let screen = attached_outputs()
        .ok()
        .and_then(|outputs| {
            outputs
                .into_iter()
                .find(|(_, _, desc)| desc.Monitor == primary)
        })
        .and_then(|(adapter, _, _)| {
            let desc = unsafe { adapter.GetDesc1() }.ok()?;
            (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
                .then(|| (adapter, wide_to_string(&desc.Description)))
        });
    let screen_luid = screen.as_ref().and_then(|(adapter, _)| luid(adapter));
    let mut list: Vec<(IDXGIAdapter1, String)> = screen.into_iter().collect();
    for (adapter, name) in gpus_by_preference() {
        if screen_luid.is_none() || luid(&adapter) != screen_luid {
            list.push((adapter, name));
        }
    }
    list
}

/// The GPU that shows `monitor` (one of this PC's screens), and its name: a window on that screen draws on it (the
/// viewer's gpu_follow.rs). None where no GPU lists that screen as its own, or only a software adapter does.
pub fn screen_gpu(
    monitor: windows::Win32::Graphics::Gdi::HMONITOR,
) -> Option<(IDXGIAdapter1, String)> {
    let (adapter, _, _) = attached_outputs()
        .ok()?
        .into_iter()
        .find(|(_, _, desc)| desc.Monitor == monitor)?;
    let desc = unsafe { adapter.GetDesc1() }.ok()?;
    (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
        .then(|| (adapter, wide_to_string(&desc.Description)))
}

/// The GPU that comes first by [`gpus_by_preference`] when it is not `adapter` (the screen's): the agent then says
/// so (encoding on another GPU than the screen's is not built).
pub fn preferred_gpu_besides(adapter: &str) -> Option<String> {
    gpus_by_preference()
        .into_iter()
        .next()
        .map(|(_, name)| name)
        .filter(|name| name != adapter)
}

/// A D3D11 device on the first GPU by [`gpus_by_preference`], for a process that sees no screens (the agent at the
/// sign-in screen runs in session 0, where none is attached): the screen's place and size come from elsewhere (left
/// 0 x 0 here).
pub fn first_device() -> Result<ScreenDevice> {
    let adapter = match gpus_by_preference().into_iter().next() {
        Some((adapter, _)) => adapter,
        None => {
            let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }?;
            unsafe { factory.EnumAdapters1(0) }?
        }
    };
    let (device, context) = create_device(&adapter)?;
    let adapter_desc = unsafe { adapter.GetDesc1() }?;
    let info = OutputInfo {
        adapter: wide_to_string(&adapter_desc.Description),
        output: String::new(),
        width: 0,
        height: 0,
        refresh_hz: 30.0,
        rotation: 0,
        method: "none (pictures from the desktop helper)",
        left: 0,
        top: 0,
    };
    Ok(ScreenDevice {
        device,
        context,
        info,
        index: 0,
    })
}

fn attached_outputs() -> Result<Vec<(IDXGIAdapter1, IDXGIOutput, DXGI_OUTPUT_DESC)>> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }?;
    let mut screens = Vec::new();
    for adapter_index in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
            break;
        };
        for output_index in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                break;
            };
            let desc = unsafe { output.GetDesc() }?;
            if desc.AttachedToDesktop.as_bool() {
                screens.push((adapter.clone(), output, desc));
            }
        }
    }
    Ok(screens)
}

/// D3D11 device on `adapter`, with BGRA support (desktop images) and video support (hardware encoder).
fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            flags,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }?;
    let missing = || Error::from(E_UNEXPECTED);
    Ok((device.ok_or_else(missing)?, context.ok_or_else(missing)?))
}

/// Let DXGI keep the native desktop precision. Inspect the negotiated format in open().
fn duplicate(
    output: &IDXGIOutput,
    device: &ID3D11Device,
) -> Result<(IDXGIOutputDuplication, &'static str)> {
    if let Ok(output5) = output.cast::<IDXGIOutput5>() {
        let formats = [
            Common::DXGI_FORMAT_R16G16B16A16_FLOAT,
            Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        ];
        if let Ok(duplication) = unsafe { output5.DuplicateOutput1(device, 0, &formats) } {
            return Ok((duplication, "DuplicateOutput1"));
        }
    }
    let output1: IDXGIOutput1 = output.cast()?;
    Ok((
        unsafe { output1.DuplicateOutput(device) }?,
        "DuplicateOutput",
    ))
}

fn rotation_degrees(rotation: Common::DXGI_MODE_ROTATION) -> u32 {
    match rotation {
        Common::DXGI_MODE_ROTATION_ROTATE90 => 90,
        Common::DXGI_MODE_ROTATION_ROTATE180 => 180,
        Common::DXGI_MODE_ROTATION_ROTATE270 => 270,
        _ => 0,
    }
}

/// Text of a fixed-size UTF-16 field (ends at the first NUL).
fn wide_to_string(text: &[u16]) -> String {
    let len = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}

/// Whether Windows shows its pointer (showing, not suppressed by touch or pen, with a cursor) inside `desktop` (left,
/// top, right, bottom).
fn cursor_shown_within(desktop: (i32, i32, i32, i32)) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo};
    let mut info = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetCursorInfo(&mut info) }.is_err() {
        return false;
    }
    let (left, top, right, bottom) = desktop;
    let at = info.ptScreenPos;
    info.flags == CURSOR_SHOWING
        && !info.hCursor.is_invalid()
        && (left..right).contains(&at.x)
        && (top..bottom).contains(&at.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_text_ends_at_nul() {
        let mut field = [0u16; 8];
        field[..3].copy_from_slice(&[0x52, 0x54, 0x58]);
        assert_eq!(wide_to_string(&field), "RTX");
        assert_eq!(wide_to_string(&[0x41, 0x42]), "AB");
    }
}
