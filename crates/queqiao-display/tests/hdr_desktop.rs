//! Hardware check. Run in an interactive desktop already in HDR. The test never changes display settings.
#![cfg(windows)]

use queqiao_capture::Duplicator;
use queqiao_codec::{Codec, DecoderChoice, EncodeFormat, H264Decoder, ScreenEncoder, VideoCodec};
use queqiao_display::{Presenter, Window};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::core::Result;

fn patches(device: &ID3D11Device, size: (u32, u32)) -> Result<ID3D11Texture2D> {
    let codes = [498u32, 593, 668]; // PQ code values for approximately 80, 200 and 400 nits
    let pixels: Vec<u32> = (0..size.0 * size.1)
        .map(|i| {
            let c = codes[((i % size.0) * 3 / size.0) as usize];
            c | c << 10 | c << 20 | 3 << 30
        })
        .collect();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R10G10B10A2_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let initial = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: size.0 * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(&initial), Some(&mut texture))? }
    Ok(texture.unwrap())
}

fn read_scrgb(
    dup: &Duplicator,
    tex: &ID3D11Texture2D,
    points: &[(u32, u32); 3],
) -> Result<[f32; 3]> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 3,
        Height: 1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let ctx = dup.context();
    unsafe {
        let mut staging = None;
        dup.device()
            .CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.unwrap();
        for (i, &(x, y)) in points.iter().enumerate() {
            let area = D3D11_BOX {
                left: x,
                top: y,
                front: 0,
                right: x + 1,
                bottom: y + 1,
                back: 1,
            };
            ctx.CopySubresourceRegion(&staging, 0, i as u32, 0, 0, tex, 0, Some(&area));
        }
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let samples = std::slice::from_raw_parts(map.pData.cast::<u16>(), 12);
        let nits = [0, 4, 8].map(|i| {
            let half = samples[i];
            if half == 0 {
                return 0.;
            }
            let exponent = i32::from((half >> 10) & 31);
            let fraction = f32::from(half & 1023) / 1024.;
            80. * (if exponent == 0 {
                fraction
            } else {
                1. + fraction
            }) * 2f32.powi(exponent.max(1) - 15)
        });
        ctx.Unmap(&staging, 0);
        Ok(nits)
    }
}

#[test]
#[ignore = "requires an interactive Windows HDR display and HEVC Main 10 GPU"]
fn capture_decode_present_then_sdr() -> Result<()> {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    eprintln!("Opening screen capture");
    let mut dup = Duplicator::primary()?;
    let (device, context) = (dup.device().clone(), dup.context().clone());
    let desktop = (dup.info().width, dup.info().height);
    let size = (384, 216);
    eprintln!("Creating the viewer window");
    let mut window = Window::new("HDR 串流显示测试", size.0 as i32, size.1 as i32)?;
    eprintln!("Opening the swap chain");
    window.set_always_on_top(true);
    window.pump();
    let mut presenter = Presenter::new(&device, &context, &window)?;
    assert!(
        presenter.hdr_output(),
        "Enable HDR on the test display first"
    );
    presenter.set_hdr(true)?;
    let pattern = patches(&device, size)?;
    let dest = window.placement(size).dest;
    let points = [1, 3, 5].map(|i| {
        let mut point = POINT {
            x: (dest.left + dest.width * i / 6) as i32,
            y: (dest.top + dest.height / 2) as i32,
        };
        assert!(unsafe { ClientToScreen(window.picture_hwnd(), &mut point) }.as_bool());
        (
            (point.x - dup.info().left) as u32,
            (point.y - dup.info().top) as u32,
        )
    });
    let start = Instant::now();
    let mut seen = [0.; 3];
    let (linear, sdr) = loop {
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "scRGB desktop samples (nits): {seen:?}"
        );
        window.pump();
        presenter.show(&pattern, size, &window)?;
        if let Some(frame) = dup.acquire(80)? {
            if frame.present_qpc != 0
                && let Some(linear) = dup.hdr_picture()
            {
                seen = read_scrgb(&dup, &linear, &points)?;
                if seen[0] > 60.
                    && seen[0] < 100.
                    && seen[1] > seen[0] * 1.5
                    && seen[2] > seen[1] * 1.2
                {
                    let sdr = frame.texture.clone();
                    dup.release()?;
                    break (linear, sdr);
                }
            }
            dup.release()?;
        }
    };
    let mut decoder =
        H264Decoder::with_codec(VideoCodec::H265, &device, &context, DecoderChoice::Auto)?;
    // Use the two real capture surfaces from the same update and switch at a Main 10 IDR.
    for hdr in [true, false] {
        let format = EncodeFormat {
            codec: Codec::H265,
            chroma444: false,
            ten_bit: true,
            hdr,
        };
        let mut encoder = ScreenEncoder::with_format(
            &device,
            &context,
            desktop,
            60,
            true,
            Some((1280, 720)),
            VideoCodec::H265,
            format,
        )?;
        let mut pictures = Vec::new();
        let mut key = false;
        for i in 0..16 {
            for frame in encoder.encode(if hdr { &linear } else { &sdr }, i == 0)? {
                if frame.keyframe {
                    assert_eq!(queqiao_codec::hevc_hdr_pq(&frame.data), hdr);
                    key = true;
                }
                decoder.decode(&frame.data, frame.time, &mut pictures)?;
            }
            if !pictures.is_empty() {
                break;
            }
        }
        let frame = pictures.last().expect("decoded frame");
        assert!(key);
        presenter.set_hdr(hdr)?;
        presenter.show(&frame.texture, (frame.width, frame.height), &window)?;
        assert!(
            presenter
                .description()
                .ends_with(if hdr { "HDR (PQ)" } else { "SDR" })
        );
        eprintln!(
            "{} -> {} -> {}",
            encoder.encoder().name(),
            decoder.name(),
            presenter.description()
        );
    }
    eprintln!("Windows desktop scRGB samples (nits): {seen:.1?}");
    Ok(())
}
