//! Convert a linear scRGB duplication surface to the ordinary BGRA desktop expected by every encoder.
use std::time::{Duration, Instant};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{E_UNEXPECTED, ERROR_INSUFFICIENT_BUFFER};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Error, PCSTR, Result, s};

const SHADER: &str = r#"
Texture2D<float4> desktop : register(t0);
cbuffer White : register(b0) { float inverse_white; };
float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4(id == 2 ? 3 : -1, id == 1 ? 3 : -1, 0, 1);
}
float4 ps(float4 pixel : SV_Position) : SV_Target {
    float3 rgb = saturate(desktop.Load(int3(pixel.xy, 0)).rgb * inverse_white);
    float3 encoded = 1.055 * pow(rgb, 1.0 / 2.4) - 0.055;
    return float4(lerp(12.92 * rgb, encoded, step(0.0031308, rgb)), 1);
}
"#;

fn shader(entry: PCSTR, profile: PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    let mut diagnostics = None;
    unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            s!("desktop SDR"),
            None,
            None::<&ID3DInclude>,
            entry,
            profile,
            0,
            0,
            &mut code,
            Some(&mut diagnostics),
        )
        .map_err(|error| {
            let Some(log) = diagnostics else { return error };
            Error::new(
                error.code(),
                String::from_utf8_lossy(bytes(&log)).trim_end_matches(char::from(0)),
            )
        })?;
    }
    code.ok_or_else(|| Error::from(E_UNEXPECTED))
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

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
    input: ID3D11Texture2D,
    output: ID3D11Texture2D,
    draw: ID3D11CommandList,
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
        let texture = |format, bind: D3D11_BIND_FLAG| -> Result<ID3D11Texture2D> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: mode.Width,
                Height: mode.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind.0 as u32,
                ..Default::default()
            };
            let mut result = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut result))? };
            result.ok_or_else(|| Error::from(E_UNEXPECTED))
        };
        let input = texture(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D11_BIND_SHADER_RESOURCE)?;
        // Keep the same resource format as ordinary SDR capture for all downstream users.
        let output = texture(
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
        )?;
        let mut srv = None;
        let mut rtv = None;
        let mut vs = None;
        let mut ps = None;
        let mut white = None;
        let mut deferred = None;
        let mut draw = None;
        let multiplier = white_multiplier(&display).unwrap_or(1.0);
        let constants = [1.0 / multiplier, 0.0, 0.0, 0.0];
        unsafe {
            device.CreateShaderResourceView(&input, None, Some(&mut srv))?;
            device.CreateRenderTargetView(&output, None, Some(&mut rtv))?;
            device.CreateVertexShader(
                bytes(&shader(s!("vs"), s!("vs_4_0"))?),
                None,
                Some(&mut vs),
            )?;
            device.CreatePixelShader(
                bytes(&shader(s!("ps"), s!("ps_4_0"))?),
                None,
                Some(&mut ps),
            )?;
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
            device.CreateDeferredContext(0, Some(&mut deferred))?;
            let ctx = deferred.ok_or_else(|| Error::from(E_UNEXPECTED))?;
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(vs.as_ref(), None);
            ctx.PSSetShader(ps.as_ref(), None);
            ctx.PSSetConstantBuffers(0, Some(std::slice::from_ref(&white)));
            ctx.PSSetShaderResources(0, Some(&[srv]));
            ctx.OMSetRenderTargets(Some(&[rtv]), None::<&ID3D11DepthStencilView>);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: mode.Width as f32,
                Height: mode.Height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.Draw(3, 0);
            ctx.FinishCommandList(false, Some(&mut draw))?;
        }
        Ok(Self {
            input,
            output,
            draw: draw.ok_or_else(|| Error::from(E_UNEXPECTED))?,
            white: white.ok_or_else(|| Error::from(E_UNEXPECTED))?,
            display,
            last_check: Instant::now(),
            multiplier,
            valid: false,
        })
    }

    pub(super) fn linear_picture(&self) -> Option<ID3D11Texture2D> {
        self.valid.then(|| self.input.clone())
    }

    pub(super) fn last_picture(&self) -> Option<ID3D11Texture2D> {
        self.valid.then(|| self.output.clone())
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
                    unsafe { context.ExecuteCommandList(&self.draw, true) };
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
            unsafe {
                context.CopyResource(&self.input, frame);
                context.ExecuteCommandList(&self.draw, true);
            }
            self.valid = updated;
        }
        self.output.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;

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
            hdr.input.GetDesc(&mut desc);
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
