//! Convert a linear scRGB duplication surface to the ordinary BGRA desktop expected by every encoder.
use super::blit::Blit;
use std::time::{Duration, Instant};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{E_UNEXPECTED, ERROR_INSUFFICIENT_BUFFER};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Error, Result, s};

/// The active target that corresponds to this duplication's GDI source. Re-resolve on
/// refresh because the same source name may be routed to another connector.
fn white_multiplier(name: &[u16; 32]) -> Option<f32> {
    unsafe {
        for _ in 0..3 {
            let (mut np, mut nm) = (0, 0);
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm)
                .ok()
                .ok()?;
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            let status = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            );
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            status.ok().ok()?;
            for path in &paths[..np as usize] {
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
                source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of_val(&source) as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                };
                if DisplayConfigGetDeviceInfo(&mut source.header) != 0
                    || super::wide_to_string(&source.viewGdiDeviceName)
                        != super::wide_to_string(name)
                {
                    continue;
                }
                let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
                level.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of_val(&level) as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                };
                if DisplayConfigGetDeviceInfo(&mut level.header) == 0 && level.SDRWhiteLevel > 0 {
                    return Some(level.SDRWhiteLevel as f32 / 1000.0);
                }
            }
            break;
        }
    }
    None
}

pub(super) struct SdrDesktop {
    pass: Blit,
    white: ID3D11Buffer,
    display: [u16; 32],
    last_check: Instant,
    multiplier: f32,
    valid: bool,
}

impl SdrDesktop {
    pub(super) fn new(
        device: &ID3D11Device,
        mode: &DXGI_MODE_DESC,
        display: [u16; 32],
    ) -> Result<Self> {
        let mut white = None;
        let multiplier = white_multiplier(&display).unwrap_or(1.0);
        let constants = [1.0 / multiplier, 0.0, 0.0, 0.0];
        unsafe {
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                Usage: D3D11_USAGE_DEFAULT,
                ..Default::default()
            };
            let initial = D3D11_SUBRESOURCE_DATA {
                pSysMem: constants.as_ptr().cast(),
                ..Default::default()
            };
            device.CreateBuffer(&desc, Some(&initial), Some(&mut white))?;
        }
        let white = white.ok_or_else(|| Error::from(E_UNEXPECTED))?;
        let pass = Blit::new(
            device,
            &DXGI_MODE_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ..*mode
            },
            (mode.Width, mode.Height),
            DXGI_FORMAT_B8G8R8A8_UNORM,
            s!("ps"),
            Some(white.clone()),
        )?;
        Ok(Self {
            pass,
            white,
            display,
            last_check: Instant::now(),
            multiplier,
            valid: false,
        })
    }

    pub(super) fn linear_picture(&self) -> Option<ID3D11Texture2D> {
        self.valid.then(|| self.pass.input.clone())
    }

    pub(super) fn last_picture(&self) -> Option<ID3D11Texture2D> {
        self.valid.then(|| self.pass.output.clone())
    }

    fn set_white(&mut self, context: &ID3D11DeviceContext, level: f32) {
        self.multiplier = level;
        let constants = [1.0 / level, 0.0, 0.0, 0.0];
        unsafe {
            context.UpdateSubresource(&self.white, 0, None, constants.as_ptr().cast(), 0, 0);
        }
    }

    // A settings change may arrive after the last desktop update. Re-render the cached
    // linear picture even when DXGI has only pointer events or no new frames.
    pub(super) fn refresh_white(
        &mut self,
        context: &ID3D11DeviceContext,
    ) -> Option<ID3D11Texture2D> {
        if self.last_check.elapsed() >= Duration::from_millis(500) {
            self.last_check = Instant::now();
            if let Some(level) = white_multiplier(&self.display)
                && level != self.multiplier
            {
                self.set_white(context, level);
                if self.valid {
                    unsafe { context.ExecuteCommandList(&self.pass.draw, true) };
                    return self.last_picture();
                }
            }
        }
        None
    }

    pub(super) fn picture(
        &mut self,
        context: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
        updated: bool,
    ) -> ID3D11Texture2D {
        if updated || !self.valid {
            self.pass.render(context, frame);
            self.valid = updated;
        }
        self.pass.output.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    #[test]
    fn scrgb_desktop_returns_to_srgb_on_warp() -> Result<()> {
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.unwrap();
            let context = context.unwrap();
            let mode = DXGI_MODE_DESC {
                Width: 3,
                Height: 1,
                ..Default::default()
            };
            let mut hdr = SdrDesktop::new(&device, &mode, [0; 32])?;
            // Half floats: black, 0.75 (25% linear at 240 nits), and RGB (6, 3, -1).
            let pixels = [
                [0u16; 4],
                [0x3a00, 0x3a00, 0x3a00, 0],
                [0x4600, 0x4200, 0xbc00, 0],
            ];
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            hdr.pass.input.GetDesc(&mut desc);
            let mut frame = None;
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixels.as_ptr().cast(),
                SysMemPitch: 24,
                ..Default::default()
            };
            device.CreateTexture2D(&desc, Some(&data), Some(&mut frame))?;
            hdr.set_white(&context, 3.0);
            let output = hdr.picture(&context, &frame.unwrap(), true);
            output.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging = None;
            device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.unwrap();
            context.CopyResource(&staging, &output);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let actual = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), 12).to_vec();
            context.Unmap(&staging, 0);
            assert_eq!(actual, [0, 0, 0, 255, 137, 137, 137, 255, 0, 255, 255, 255]);
        }
        Ok(())
    }
}
