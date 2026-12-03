//! Linux: the session window's presenter checked against the CPU's conversion (yuv.rs), on a test X server. Shows a
//! made-up picture in each of the decoder's formats (NV12, P016, 8- and 16-bit 4:4:4), in memory and copied to the GPU
//! as NVDEC's pictures are (where CUDA is), reads the window back
//! (GetImage) and compares it with `picture_to_bgra` at the same size; again after a change of the window's size; then
//! times `show` for 2560x1440 pictures. Prints what the presenter is, the differences, the times, and PRESENT_PASS or
//! PRESENT_FAIL. Usage: DISPLAY=... linux_present_probe (QUEQIAO_PRESENTER=cpu or gpu as the session takes it). On
//! other systems it does nothing.

#[cfg(target_os = "linux")]
fn main() {
    use std::time::{Duration, Instant};

    use queqiao_capture::{Context, Device};
    use queqiao_codec::{Picture, PictureFormat, copy_to_gpu};
    use queqiao_display::{Layout, Presenter, Window, picture_to_bgra};
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};

    // A picture of `size` in `format`: smooth ramps (luma across, U down, V along the diagonal) and four flat blocks,
    // rows padded as a decoder pads them.
    fn picture(format: PictureFormat, (width, height): (usize, usize)) -> Picture {
        let sixteen = matches!(format, PictureFormat::P016 | PictureFormat::Yuv444P16);
        let sample = if sixteen { 2 } else { 1 };
        let pitch = (width * sample * 2).div_ceil(256) * 256;
        let rows = height + 16;
        let y = |x: usize, row: usize| -> u8 {
            if (row / 90) % 4 == 1 && (x / 160) % 5 == 2 {
                200
            } else {
                (16 + x * 219 / width) as u8
            }
        };
        let u = |x: usize, row: usize| (16 + row * 224 / height + x % 3) as u8;
        let v = |x: usize, row: usize| (16 + (x + row) * 224 / (width + height)) as u8;
        let planes = if matches!(format, PictureFormat::Nv12 | PictureFormat::P016) {
            pitch * rows * 3 / 2
        } else {
            pitch * rows * 3
        };
        let mut data = vec![0u8; planes];
        let mut put = |offset: usize, value: u8| {
            if sixteen {
                data[offset..offset + 2].copy_from_slice(&(u16::from(value) << 8).to_le_bytes());
            } else {
                data[offset] = value;
            }
        };
        for row in 0..height {
            for x in 0..width {
                put(row * pitch + x * sample, y(x, row));
            }
        }
        match format {
            PictureFormat::Nv12 | PictureFormat::P016 => {
                for row in 0..height.div_ceil(2) {
                    for x in 0..width.div_ceil(2) {
                        let at = pitch * rows + row * pitch + x * sample * 2;
                        put(at, u(x * 2, row * 2));
                        put(at + sample, v(x * 2, row * 2));
                    }
                }
            }
            PictureFormat::Yuv444 | PictureFormat::Yuv444P16 => {
                for row in 0..height {
                    for x in 0..width {
                        put(pitch * rows + row * pitch + x * sample, u(x, row));
                        put(2 * pitch * rows + row * pitch + x * sample, v(x, row));
                    }
                }
            }
        }
        Picture {
            data,
            pitch,
            rows,
            format,
            gpu: None,
        }
    }
    fn layout(format: PictureFormat) -> Layout {
        match format {
            PictureFormat::Nv12 => Layout::Nv12,
            PictureFormat::P016 => Layout::P010,
            PictureFormat::Yuv444 => Layout::Yuv444,
            PictureFormat::Yuv444P16 => Layout::Yuv444P16,
        }
    }
    fn settle(window: &mut Window, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            window.pump();
            let _ = window.take_events();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    let mut failed: Vec<String> = Vec::new();
    let mut window = match Window::new("Queqiao - present probe", 1280, 800) {
        Ok(window) => window,
        Err(error) => {
            println!("no window: {}", error.message());
            println!("PRESENT_FAIL");
            return;
        }
    };
    settle(&mut window, 500);
    let mut presenter = match Presenter::new(&Device::default(), &Context, &window) {
        Ok(presenter) => presenter,
        Err(error) => {
            println!("no presenter: {}", error.message());
            println!("PRESENT_FAIL");
            return;
        }
    };
    println!("present: {}", presenter.description());
    let (connection, _) = x11rb::connect(None).expect("X display");
    let id = window.hwnd().0 as u32;
    let formats = [
        PictureFormat::Nv12,
        PictureFormat::P016,
        PictureFormat::Yuv444,
        PictureFormat::Yuv444P16,
    ];
    for (round, area) in [(1, None), (2, Some((1000u32, 700u32)))] {
        if let Some((width, height)) = area {
            window.set_client_size(width, height);
            settle(&mut window, 500);
        }
        let (client_w, client_h) = window.client_size();
        for (format, on_gpu) in formats
            .iter()
            .flat_map(|&format| [(format, false), (format, true)])
        {
            let size = (1920usize, 1080usize);
            let in_memory = picture(format, size);
            let shown = if on_gpu {
                match copy_to_gpu(&in_memory, size) {
                    Ok(gpu) => gpu,
                    Err(why) => {
                        println!("round {round} {format:?}: no GPU copy ({why})");
                        continue;
                    }
                }
            } else {
                picture(format, size)
            };
            let place = if on_gpu { "on the GPU" } else { "in memory" };
            for _ in 0..3 {
                if let Err(error) = presenter.show(&shown, (size.0 as u32, size.1 as u32), &window)
                {
                    failed.push(format!("{format:?}: show: {}", error.message()));
                }
                settle(&mut window, 100);
            }
            let geometry = connection.get_geometry(id).unwrap().reply().unwrap();
            let top =
                i16::try_from(u32::from(geometry.height).saturating_sub(client_h)).unwrap_or(0);
            let image = connection
                .get_image(
                    ImageFormat::Z_PIXMAP,
                    id,
                    0,
                    top,
                    client_w as u16,
                    client_h as u16,
                    !0,
                )
                .unwrap()
                .reply();
            let Ok(image) = image else {
                failed.push(format!("{format:?}: no picture of the window"));
                continue;
            };
            let (w, h) = (client_w as usize, client_h as usize);
            let mut expected = vec![0u8; w * h * 4];
            picture_to_bgra(
                &in_memory.data,
                in_memory.pitch,
                in_memory.rows,
                layout(format),
                size,
                &mut expected,
                (w, h),
            );
            let (mut most, mut total, mut far) = (0u32, 0u64, 0usize);
            for (got, want) in image.data[..w * h * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected.as_chunks::<4>().0)
            {
                let mut pixel_most = 0;
                for channel in 0..3 {
                    let difference = u32::from(got[channel].abs_diff(want[channel]));
                    pixel_most = pixel_most.max(difference);
                    total += u64::from(difference);
                }
                most = most.max(pixel_most);
                if pixel_most > 8 {
                    far += 1;
                }
            }
            let mean = total as f64 / (w * h * 3) as f64;
            // Edges of the flat blocks may differ more where the two scalers sample apart; a few pixels.
            let ok = mean < 1.5 && far * 1000 < w * h;
            println!(
                "round {round} {w}x{h} {format:?} {place}: mean difference {mean:.2}, largest {most}, pixels over 8: {far} {}",
                if ok { "ok" } else { "DIFFERENT" }
            );
            if !ok {
                failed.push(format!(
                    "{format:?} {place} at {w}x{h}: mean {mean:.2}, {far} pixels over 8"
                ));
            }
        }
    }
    // Times: 2560x1440 into a 1280x720 area and full size (1:1).
    for (area, label) in [((1280u32, 720u32), "scaled"), ((2560, 1440), "1:1")] {
        window.set_client_size(area.0, area.1);
        settle(&mut window, 500);
        for (format, on_gpu) in formats
            .iter()
            .flat_map(|&format| [(format, false), (format, true)])
        {
            let size = (2560usize, 1440usize);
            let shown = picture(format, size);
            let shown = if on_gpu {
                match copy_to_gpu(&shown, size) {
                    Ok(gpu) => gpu,
                    Err(_) => continue,
                }
            } else {
                shown
            };
            let place = if on_gpu { "on the GPU" } else { "in memory" };
            let mut times = Vec::new();
            for _ in 0..200 {
                let started = Instant::now();
                let _ = presenter.show(&shown, (size.0 as u32, size.1 as u32), &window);
                times.push(started.elapsed().as_secs_f64() * 1e3);
                window.pump();
                let _ = window.take_events();
            }
            times.sort_by(f64::total_cmp);
            println!(
                "time {label} {}x{} {format:?} {place}: median {:.2} ms, p95 {:.2} ms",
                window.client_size().0,
                window.client_size().1,
                times[times.len() / 2],
                times[times.len() * 95 / 100]
            );
        }
    }
    println!("present after: {}", presenter.description());
    if failed.is_empty() {
        println!("PRESENT_PASS");
    } else {
        for failure in &failed {
            println!("failed: {failure}");
        }
        println!("PRESENT_FAIL");
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
