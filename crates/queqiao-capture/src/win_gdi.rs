//! Live SDR desktop pictures for adapters that cannot duplicate an output.
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_ACCESSDENIED, E_UNEXPECTED, HANDLE, POINT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{Common, DXGI_ERROR_ACCESS_LOST};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::StationsAndDesktops::{
    GetThreadDesktop, GetUserObjectInformationW, UOI_IO, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::core::{BOOL, Error, Result};

use super::{BgraImage, Context, Device, Frame, OutputInfo, qpc_now, wide_to_string};

pub(super) const FPS: u32 = 30;

// Never change desktops. Keep the compatibility path on the interactive Default
// desktop and let the existing handoff handle a lock, UAC prompt or user switch.
fn on_default_desktop() -> bool {
    let mut name = [0u16; 128];
    let mut active = BOOL::default();
    unsafe {
        let Ok(desktop) = GetThreadDesktop(GetCurrentThreadId()) else {
            return false;
        };
        let handle = HANDLE(desktop.0);
        GetUserObjectInformationW(
            handle,
            UOI_IO,
            Some((&raw mut active).cast()),
            size_of::<BOOL>() as u32,
            None,
        )
        .is_ok()
            && active.as_bool()
            && GetUserObjectInformationW(
                handle,
                UOI_NAME,
                Some(name.as_mut_ptr().cast()),
                size_of_val(&name) as u32,
                None,
            )
            .is_ok()
            && wide_to_string(&name).eq_ignore_ascii_case("Default")
    }
}

pub(super) fn check_display(info: &OutputInfo) -> Result<()> {
    if !on_default_desktop() {
        return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
    }
    let mut monitor = MONITORINFOEXW::default();
    monitor.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let point = POINT {
        x: info.left,
        y: info.top,
    };
    let handle = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
    if !unsafe { GetMonitorInfoW(handle, &mut monitor.monitorInfo) }.as_bool() {
        return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
    }
    let area = monitor.monitorInfo.rcMonitor;
    if area.left != info.left
        || area.top != info.top
        || area.right - area.left != info.width as i32
        || area.bottom - area.top != info.height as i32
        || !wide_to_string(&monitor.szDevice).eq_ignore_ascii_case(&info.output)
    {
        return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
    }
    Ok(())
}

pub(super) struct Capture {
    next: Instant,
    last: Vec<u8>,
    texture: Option<ID3D11Texture2D>,
}

impl Capture {
    pub(super) fn new() -> Result<Self> {
        if !on_default_desktop() {
            return Err(Error::from(E_ACCESSDENIED));
        }
        Ok(Self {
            next: Instant::now(),
            last: Vec::new(),
            texture: None,
        })
    }

    pub(super) fn acquire(
        &mut self,
        info: &OutputInfo,
        device: &Device,
        context: &Context,
        timeout_ms: u32,
    ) -> Result<Option<Frame>> {
        let wait = self.next.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            let timeout = Duration::from_millis(timeout_ms.into());
            std::thread::sleep(wait.min(timeout));
            if Instant::now() < self.next {
                return Ok(None);
            }
        }
        self.next = Instant::now() + Duration::from_secs(1) / FPS;
        check_display(info)?;
        let image = snapshot(info)?;
        if image.pixels == self.last {
            return Ok(None);
        }
        let present_qpc = qpc_now();
        if self.texture.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: info.width,
                Height: info.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut self.texture)) }?;
        }
        let texture = self
            .texture
            .as_ref()
            .ok_or_else(|| Error::from(E_UNEXPECTED))?;
        unsafe {
            context.UpdateSubresource(
                texture,
                0,
                None,
                image.pixels.as_ptr().cast(),
                info.width * 4,
                0,
            );
        }
        self.last = image.pixels;
        Ok(Some(Frame {
            texture: texture.clone(),
            present_qpc,
            acquired_qpc: qpc_now(),
            accumulated: 1,
        }))
    }
}

pub(super) fn snapshot(info: &OutputInfo) -> Result<BgraImage> {
    let (width, height) = (info.width as i32, info.height as i32);
    if width <= 0 || height <= 0 || width > 16384 || height > 16384 {
        return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
    }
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
        if screen.is_invalid() {
            return Err(Error::from_thread());
        }
        let memory = CreateCompatibleDC(Some(screen));
        if memory.is_invalid() {
            let error = Error::from_thread();
            ReleaseDC(None, screen);
            return Err(error);
        }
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
            if previous.is_invalid() || bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                return Err(Error::from(E_UNEXPECTED));
            }
            let rop = ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0);
            let (left, top) = (info.left, info.top);
            let copied = BitBlt(memory, 0, 0, width, height, Some(screen), left, top, rop)
                .and_then(|_| GdiFlush().ok());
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
