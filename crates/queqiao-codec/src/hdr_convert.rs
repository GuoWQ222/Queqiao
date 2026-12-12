//! Convert the FP16 scRGB desktop directly to the two planes of a limited-range P010 texture.
use windows::Win32::Foundation::{E_FAIL, E_UNEXPECTED};
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile, ID3DBlob, ID3DInclude,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Error, PCSTR, Result, s};

const SHADER: &str = r#"
Texture2D<float4> desktop : register(t0);
SamplerState linearClamp : register(s0);
struct Vertex { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
Vertex vs(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.pos = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
float3 yuv(float2 uv) {
    float3 sc = desktop.SampleLevel(linearClamp, uv, 0).rgb;
    // Keep negative scRGB until after conversion to BT.2020. scRGB 1.0 is 80 cd/m2.
    float3 rgb = mul(float3x3(.627404, .329283, .043313,
                              .069097, .919540, .011363,
                              .016391, .088013, .895596), sc);
    float3 p = pow(saturate(rgb * .008), 2610.0 / 16384);
    float3 pq = pow((3424.0/4096 + 2413.0/128*p) / (1 + 2392.0/128*p), 2523.0/32);
    float y = dot(pq, float3(.2627, .6780, .0593));
    return float3(y, (pq.b-y)/1.8814, (pq.r-y)/1.4746);
}
float luma(Vertex v) : SV_Target {
    return round(64 + 876 * yuv(v.uv).x) * (64.0/65535);
}
float2 chroma(Vertex v) : SV_Target {
    // Chroma is located at the left luma sample, halfway between rows (HEVC type 0).
    float2 dx = float2(ddx(v.uv.x) * .5, 0), dy = float2(0, ddy(v.uv.y) * .25);
    float2 left = v.uv - dx * .5;
    float2 c = (yuv(left-dx-dy).yz + yuv(left-dx+dy).yz +
                2*(yuv(left-dy).yz + yuv(left+dy).yz) +
                yuv(left+dx-dy).yz + yuv(left+dx+dy).yz) / 8;
    return round(512 + 896*c) * (64.0/65535);
}
"#;

fn compile(entry: PCSTR, profile: PCSTR) -> Result<ID3DBlob> {
    let mut blob = None;
    unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            s!("scRGB to P010"),
            None,
            None::<&ID3DInclude>,
            entry,
            profile,
            0,
            0,
            &mut blob,
            None,
        )?;
    }
    blob.ok_or_else(|| Error::from(E_UNEXPECTED))
}
fn bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast(), b.GetBufferSize()) }
}

pub(super) struct HdrConverter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    deferred: ID3D11DeviceContext,
    vertex: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
}
impl HdrConverter {
    pub(super) fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self> {
        let (mut deferred, mut vs, mut y, mut uv, mut sampler) = (None, None, None, None, None);
        unsafe {
            device.CreateDeferredContext(0, Some(&mut deferred))?;
            device.CreateVertexShader(
                bytes(&compile(s!("vs"), s!("vs_4_0"))?),
                None,
                Some(&mut vs),
            )?;
            device.CreatePixelShader(
                bytes(&compile(s!("luma"), s!("ps_4_0"))?),
                None,
                Some(&mut y),
            )?;
            device.CreatePixelShader(
                bytes(&compile(s!("chroma"), s!("ps_4_0"))?),
                None,
                Some(&mut uv),
            )?;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxAnisotropy: 1,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
        }
        Ok(Self {
            device: device.clone(),
            context: context.clone(),
            deferred: deferred.unwrap(),
            vertex: vs.unwrap(),
            luma: y.unwrap(),
            chroma: uv.unwrap(),
            sampler: sampler.unwrap(),
        })
    }

    pub(super) fn convert(&self, source: &ID3D11Texture2D, target: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_R16G16B16A16_FLOAT {
                return Err(Error::new(
                    E_FAIL,
                    "HDR capture needs a linear FP16 desktop",
                ));
            }
            let mut srv = None;
            self.device
                .CreateShaderResourceView(source, None, Some(&mut srv))?;
            target.GetDesc(&mut desc);
            let ctx = &self.deferred;
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vertex, None);
            ctx.PSSetShaderResources(0, Some(&[srv]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            for (format, divisor, shader) in [
                (DXGI_FORMAT_R16_UNORM, 1, &self.luma),
                (DXGI_FORMAT_R16G16_UNORM, 2, &self.chroma),
            ] {
                let view = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                    },
                };
                let mut rtv = None;
                self.device
                    .CreateRenderTargetView(target, Some(&view), Some(&mut rtv))?;
                ctx.OMSetRenderTargets(Some(&[rtv]), None::<&ID3D11DepthStencilView>);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: (desc.Width / divisor) as f32,
                    Height: (desc.Height / divisor) as f32,
                    MaxDepth: 1.,
                    ..Default::default()
                }]));
                ctx.PSSetShader(shader, None);
                ctx.Draw(3, 0);
            }
            let mut list = None;
            ctx.FinishCommandList(false, Some(&mut list))?;
            self.context.ExecuteCommandList(list.as_ref(), true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Codec, DecoderChoice, EncodeFormat, H264Decoder, Nv12Converter, ScreenEncoder, VideoCodec,
    };

    // Requires the same real HEVC Main 10 encoder/decoder used by a session. No desktop mode changes.
    #[test]
    #[ignore = "requires a Windows GPU with HEVC Main 10 encoding and decoding"]
    fn scrgb_to_main10_and_back_preserves_highlights() -> Result<()> {
        let gpu = queqiao_capture::screen_device(None)?;
        let (dev, ctx) = (&gpu.device, &gpu.context);
        let size = (768u32, 432u32);
        // Binary16 representations of 0, 0.125, 1, 2.5, 5, 12.5. scRGB 1.0 is 80 nits.
        let levels = [0, 0x3000, 0x3c00, 0x4100, 0x4500, 0x4a40];
        let colours = [
            [0, 0, 0],
            [1, 1, 1],
            [2, 2, 2],
            [3, 3, 3],
            [4, 4, 4],
            [5, 5, 5],
            [3, 0, 0],
            [0, 3, 0],
        ];
        let mut pixels = Vec::<[u16; 4]>::new();
        for _ in 0..size.1 {
            for x in 0..size.0 {
                let c = colours[x as usize / 96];
                pixels.push([levels[c[0]], levels[c[1]], levels[c[2]], 0x3c00]);
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: size.0 * 8,
            SysMemSlicePitch: 0,
        };
        let source = unsafe {
            let mut texture = None;
            dev.CreateTexture2D(&desc, Some(&data), Some(&mut texture))?;
            texture.unwrap()
        };
        let mut convert = Nv12Converter::hdr(dev, ctx, size)?;
        let p010 = convert.create_output(dev)?;
        convert.convert(&source, &p010)?;
        let read = |tex: &ID3D11Texture2D| -> Result<(DXGI_FORMAT, usize, Vec<u8>)> {
            unsafe {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut d);
                d.Usage = D3D11_USAGE_STAGING;
                d.BindFlags = 0;
                d.MiscFlags = 0;
                d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                let mut staging = None;
                dev.CreateTexture2D(&d, None, Some(&mut staging))?;
                let staging = staging.unwrap();
                ctx.CopyResource(&staging, tex);
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
                let pitch = map.RowPitch as usize;
                let rows = if d.Format == DXGI_FORMAT_P010 {
                    d.Height * 3 / 2
                } else {
                    d.Height
                };
                let bytes =
                    std::slice::from_raw_parts(map.pData.cast::<u8>(), pitch * rows as usize)
                        .to_vec();
                ctx.Unmap(&staging, 0);
                Ok((d.Format, pitch, bytes))
            }
        };
        let (_, pitch, bytes) = read(&p010)?;
        let word = |at: usize| (u16::from_le_bytes([bytes[at], bytes[at + 1]]) >> 6) as i32;
        let pq = |n: f64| {
            let p = (n / 10000.).powf(2610. / 16384.);
            ((3424. / 4096. + 2413. / 128. * p) / (1. + 2392. / 128. * p)).powf(2523. / 32.)
        };
        let light = [0., 10., 80., 200., 400., 1000.];
        let mut expected = Vec::new();
        let mut measured = Vec::new();
        for (i, c) in colours.iter().enumerate() {
            let [r, g, b] = c.map(|j| light[j]);
            let rgb = [
                0.627404 * r + 0.329283 * g + 0.043313 * b,
                0.069097 * r + 0.919540 * g + 0.011363 * b,
                0.016391 * r + 0.088013 * g + 0.895596 * b,
            ]
            .map(pq);
            let [r, g, b] = rgb;
            let y = 0.2627 * r + 0.6780 * g + 0.0593 * b;
            let yuv = [
                64. + 876. * y,
                512. + 896. * (b - y) / 1.8814,
                512. + 896. * (r - y) / 1.4746,
            ]
            .map(|v| v.round() as i32);
            let x = i * 96 + 48;
            let uv = pitch * size.1 as usize + 32 * pitch + x * 2;
            let got = [word(64 * pitch + x * 2), word(uv), word(uv + 2)];
            for (a, b) in got.into_iter().zip(yuv) {
                assert!((a - b).abs() <= 2, "bar {i}: {got:?} vs {yuv:?}");
            }
            measured.push(got[0]);
            expected.push(rgb.map(|v| (v * 1023.).round() as i32));
        }
        let format = EncodeFormat {
            codec: Codec::H265,
            ten_bit: true,
            chroma444: false,
            hdr: true,
        };
        let mut enc =
            ScreenEncoder::with_format(dev, ctx, size, 60, true, None, VideoCodec::H265, format)?;
        let mut dec = H264Decoder::with_codec(VideoCodec::H265, dev, ctx, DecoderChoice::Auto)?;
        let mut decoded = Vec::new();
        let mut tagged = false;
        for i in 0..12 {
            for frame in enc.encode(&source, i == 0)? {
                if frame.keyframe {
                    assert!(crate::hevc_hdr_pq(&frame.data));
                    tagged = true;
                }
                dec.decode(&frame.data, frame.time, &mut decoded)?;
            }
            if !decoded.is_empty() {
                break;
            }
        }
        assert!(tagged);
        let frame = decoded.pop().expect("Main 10 picture");
        let (format, pitch, bytes) = read(&frame.texture)?;
        for (i, rgb) in expected.into_iter().enumerate() {
            let x = i * 96 + 48;
            if format == DXGI_FORMAT_R10G10B10A2_UNORM {
                let at = 64 * pitch + x * 4;
                let packed = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                let got = [0, 10, 20].map(|shift| ((packed >> shift) & 1023u32) as i32);
                for (a, b) in got.into_iter().zip(rgb) {
                    assert!((a - b).abs() <= 9, "decoded bar {i}: {got:?} vs {rgb:?}");
                }
            } else {
                assert_eq!(format, DXGI_FORMAT_P010);
                let at = 64 * pitch + x * 2;
                let y = i32::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]) >> 6);
                assert!((y - measured[i]).abs() <= 6);
            }
        }
        eprintln!(
            "{} -> {} -> {:?}; P010 luma {:?}",
            enc.encoder().name(),
            dec.name(),
            format,
            measured
        );
        Ok(())
    }
}
