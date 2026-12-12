//! Cached GPU passes for Windows desktop rotation and scRGB conversion.
//! Use a deferred context so the caller's encoder state is preserved.
use windows::Win32::Foundation::E_UNEXPECTED;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_ACCESS_LOST;
use windows::core::{Error, PCSTR, Result, s};

const SHADER: &str = r#"
Texture2D<float4> desktop : register(t0);
cbuffer White : register(b0) { float inverse_white; };
float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4(id == 2 ? 3 : -1, id == 1 ? 3 : -1, 0, 1);
}
// Desktop Duplication returns the pre-rotation surface. Invert the
// clockwise display transform at each destination pixel, without filtering.
float4 rotate90(float4 pixel : SV_Position) : SV_Target {
    uint w, h;
    desktop.GetDimensions(w, h);
    return desktop.Load(int3(int(pixel.y), int(h) - 1 - int(pixel.x), 0));
}
float4 rotate180(float4 pixel : SV_Position) : SV_Target {
    uint w, h;
    desktop.GetDimensions(w, h);
    return desktop.Load(int3(int(w) - 1 - int(pixel.x), int(h) - 1 - int(pixel.y), 0));
}
float4 rotate270(float4 pixel : SV_Position) : SV_Target {
    uint w, h;
    desktop.GetDimensions(w, h);
    return desktop.Load(int3(int(w) - 1 - int(pixel.y), int(pixel.x), 0));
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
            s!("desktop blit"),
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

pub(super) struct Blit {
    pub input: ID3D11Texture2D,
    pub output: ID3D11Texture2D,
    pub draw: ID3D11CommandList,
}

impl Blit {
    pub fn new(
        device: &ID3D11Device,
        source: &DXGI_MODE_DESC,
        output_size: (u32, u32),
        output_format: DXGI_FORMAT,
        entry: PCSTR,
        constants: Option<ID3D11Buffer>,
    ) -> Result<Self> {
        let texture = |(width, height), format, bind: D3D11_BIND_FLAG| -> Result<ID3D11Texture2D> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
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
        // Duplication textures are not guaranteed to support shader views.
        let input = texture(
            (source.Width, source.Height),
            source.Format,
            D3D11_BIND_SHADER_RESOURCE,
        )?;
        let output = texture(
            output_size,
            output_format,
            D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
        )?;
        let mut srv = None;
        let mut rtv = None;
        let mut vs = None;
        let mut ps = None;
        let mut deferred = None;
        let mut draw = None;
        unsafe {
            device.CreateShaderResourceView(&input, None, Some(&mut srv))?;
            device.CreateRenderTargetView(&output, None, Some(&mut rtv))?;
            device.CreateVertexShader(
                bytes(&shader(s!("vs"), s!("vs_4_0"))?),
                None,
                Some(&mut vs),
            )?;
            device.CreatePixelShader(bytes(&shader(entry, s!("ps_4_0"))?), None, Some(&mut ps))?;
            device.CreateDeferredContext(0, Some(&mut deferred))?;
            let ctx = deferred.ok_or_else(|| Error::from(E_UNEXPECTED))?;
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(vs.as_ref(), None);
            ctx.PSSetShader(ps.as_ref(), None);
            if constants.is_some() {
                ctx.PSSetConstantBuffers(0, Some(&[constants]));
            }
            ctx.PSSetShaderResources(0, Some(&[srv]));
            ctx.OMSetRenderTargets(Some(&[rtv]), None::<&ID3D11DepthStencilView>);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: output_size.0 as f32,
                Height: output_size.1 as f32,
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
        })
    }

    pub fn render(&self, context: &ID3D11DeviceContext, frame: &ID3D11Texture2D) {
        unsafe {
            context.CopyResource(&self.input, frame);
            context.ExecuteCommandList(&self.draw, true);
        }
    }
}

pub(super) struct Rotation {
    pass: Blit,
    desktop: (u32, u32),
    raw: (u32, u32),
}

impl Rotation {
    pub fn new(
        device: &ID3D11Device,
        desktop: &DXGI_MODE_DESC,
        degrees: u32,
    ) -> Result<Option<Self>> {
        let entry = match degrees {
            90 => s!("rotate90"),
            180 => s!("rotate180"),
            270 => s!("rotate270"),
            _ => return Ok(None),
        };
        let size = (desktop.Width, desktop.Height);
        let mut source = *desktop;
        if degrees != 180 {
            std::mem::swap(&mut source.Width, &mut source.Height);
        }
        let pass = Blit::new(device, &source, size, desktop.Format, entry, None)?;
        Ok(Some(Self {
            pass,
            desktop: size,
            raw: (source.Width, source.Height),
        }))
    }

    pub fn upright(
        &self,
        context: &ID3D11DeviceContext,
        frame: ID3D11Texture2D,
    ) -> Result<ID3D11Texture2D> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { frame.GetDesc(&mut desc) };
        let size = (desc.Width, desc.Height);
        if size != self.raw {
            // A driver can already supply the oriented size. A real mode
            // change needs to reopen capture instead of copying mismatched textures.
            return if size == self.desktop {
                Ok(frame)
            } else {
                Err(Error::new(
                    DXGI_ERROR_ACCESS_LOST,
                    "desktop dimensions changed",
                ))
            };
        }
        self.pass.render(context, &frame);
        Ok(self.pass.output.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;

    fn warp() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
        let (mut device, mut context) = (None, None);
        unsafe {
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
        }
        Ok((device.unwrap(), context.unwrap()))
    }

    // Upload an ordinary texture without shader bind flags, like a DXGI frame.
    fn upload(
        device: &ID3D11Device,
        mode: &DXGI_MODE_DESC,
        pixels: &[u32],
    ) -> Result<ID3D11Texture2D> {
        let stride = if mode.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
            8
        } else {
            4
        };
        assert_eq!(
            size_of_val(pixels),
            (stride * mode.Width * mode.Height) as usize
        );
        let desc = D3D11_TEXTURE2D_DESC {
            Width: mode.Width,
            Height: mode.Height,
            Format: mode.Format,
            MipLevels: 1,
            ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: stride * mode.Width,
            ..Default::default()
        };
        let mut frame = None;
        unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut frame))? };
        Ok(frame.unwrap())
    }

    fn read(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
    ) -> Result<Vec<u32>> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            frame.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copy = None;
            device.CreateTexture2D(&desc, None, Some(&mut copy))?;
            let copy = copy.unwrap();
            context.CopyResource(&copy, frame);
            let mut data = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut data))?;
            let mut pixels = Vec::new();
            for y in 0..desc.Height {
                let row = data.pData.cast::<u8>().add((y * data.RowPitch) as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(
                    row.cast::<u32>(),
                    desc.Width as usize,
                ));
            }
            context.Unmap(&copy, 0);
            Ok(pixels)
        }
    }

    #[test]
    fn live_desktop_updates_replace_the_still_in_every_rotation() -> Result<()> {
        let (device, context) = warp()?;
        let raw = DXGI_MODE_DESC {
            Width: 3,
            Height: 2,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ..Default::default()
        };
        assert!(Rotation::new(&device, &raw, 0)?.is_none());
        for (angle, expected) in [
            (90, [4, 1, 5, 2, 6, 3]),
            (180, [6, 5, 4, 3, 2, 1]),
            (270, [3, 6, 2, 5, 1, 4]),
        ] {
            let desktop = if angle == 180 {
                raw
            } else {
                DXGI_MODE_DESC {
                    Width: 2,
                    Height: 3,
                    ..raw
                }
            };
            let rotation = Rotation::new(&device, &desktop, angle)?.unwrap();
            let latest = upload(&device, &desktop, &[0; 6])?;
            for offset in [0xff001100u32, 0xff442200] {
                let input = upload(&device, &raw, &[1, 2, 3, 4, 5, 6].map(|v| v + offset))?;
                let frame = rotation.upright(&context, input)?;
                // Same copy the agent uses for both tabs and detached screens.
                unsafe { context.CopyResource(&latest, &frame) };
                assert_eq!(
                    read(&device, &context, &latest)?,
                    expected.map(|v| v + offset),
                    "{angle}"
                );
            }
            if angle != 180 {
                assert_eq!(rotation.upright(&context, latest.clone())?, latest);
            }
            let wrong = upload(
                &device,
                &DXGI_MODE_DESC {
                    Width: 1,
                    Height: 1,
                    ..raw
                },
                &[0],
            )?;
            assert!(super::super::needs_restart(
                &rotation.upright(&context, wrong).unwrap_err()
            ));
        }
        Ok(())
    }

    #[test]
    fn portrait_hdr_is_rotated_before_sdr_conversion_and_linear_encoding() -> Result<()> {
        let (device, context) = warp()?;
        let desktop = DXGI_MODE_DESC {
            Width: 1,
            Height: 2,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            ..Default::default()
        };
        let raw = DXGI_MODE_DESC {
            Width: 2,
            Height: 1,
            ..desktop
        };
        let rotate = Rotation::new(&device, &desktop, 270)?.unwrap();
        // Two scRGB pixels, red and green at unit intensity.
        let input = upload(&device, &raw, &[0x3c00, 0, 0x3c000000, 0])?;
        let upright = rotate.upright(&context, input)?;
        let mut hdr = super::super::hdr::SdrDesktop::new(&device, &desktop, [0; 32])?;
        let sdr = hdr.picture(&context, &upright, true);
        assert_eq!(read(&device, &context, &sdr)?, [0xff00ff00, 0xffff0000]);
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { hdr.linear_picture().unwrap().GetDesc(&mut desc) };
        assert_eq!(
            (desc.Width, desc.Height, desc.Format),
            (1, 2, desktop.Format)
        );
        Ok(())
    }
}
