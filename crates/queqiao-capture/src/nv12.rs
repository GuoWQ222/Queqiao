//! NV12 (BT.709, limited range: what macOS capture is asked for) back to B, G, R, A on the CPU, for the pictures read
//! in memory (snapshots, tests). Pure logic, tested on every system.

/// Converts an NV12 picture of `width` x `height` (luma rows `y_pitch` bytes apart, then the half-height plane of
/// U, V pairs, rows `uv_pitch` apart) into tightly packed B, G, R, A (alpha 255) in `out`. Rows the planes are too
/// short for stay all 0.
pub(crate) fn nv12_to_bgra(
    y_plane: &[u8],
    y_pitch: usize,
    uv_plane: &[u8],
    uv_pitch: usize,
    (width, height): (usize, usize),
    out: &mut Vec<u8>,
) {
    out.clear();
    out.resize(width * height * 4, 0);
    for row in 0..height {
        let Some(luma) = y_plane.get(row * y_pitch..row * y_pitch + width) else {
            break;
        };
        let chroma_start = (row / 2) * uv_pitch;
        let Some(chroma) = uv_plane.get(chroma_start..chroma_start + width.div_ceil(2) * 2) else {
            break;
        };
        let target = &mut out[row * width * 4..(row + 1) * width * 4];
        for (column, (&y, pixel)) in luma.iter().zip(target.as_chunks_mut::<4>().0).enumerate() {
            let pair = column / 2 * 2;
            let (u, v) = (
                i32::from(chroma[pair]) - 128,
                i32::from(chroma[pair + 1]) - 128,
            );
            let luma = (i32::from(y) - 16) * 1192;
            // BT.709 limited range, the factors times 1024.
            let red = (luma + 1836 * v + 512) >> 10;
            let green = (luma - 218 * u - 546 * v + 512) >> 10;
            let blue = (luma + 2163 * u + 512) >> 10;
            pixel[0] = blue.clamp(0, 255) as u8;
            pixel[1] = green.clamp(0, 255) as u8;
            pixel[2] = red.clamp(0, 255) as u8;
            pixel[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One colour as BT.709 limited range (Y, U, V).
    fn yuv(red: f64, green: f64, blue: f64) -> (u8, u8, u8) {
        let y = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
        let u = (blue - y) / 1.8556;
        let v = (red - y) / 1.5748;
        (
            (16.0 + 219.0 * y / 255.0).round() as u8,
            (128.0 + 224.0 * u / 255.0).round() as u8,
            (128.0 + 224.0 * v / 255.0).round() as u8,
        )
    }

    #[test]
    fn colours_come_back() {
        for (red, green, blue) in [
            (0u8, 0u8, 0u8),
            (255, 255, 255),
            (128, 128, 128),
            (255, 0, 0),
            (0, 255, 0),
            (0, 0, 255),
            (255, 128, 0),
        ] {
            let (y, u, v) = yuv(f64::from(red), f64::from(green), f64::from(blue));
            // A 4 x 2 picture of the colour, its rows padded to 8 bytes.
            let y_plane = [[y; 4], [0; 4]].concat().repeat(2);
            let uv_plane = [u, v, u, v, 0, 0, 0, 0];
            let mut out = Vec::new();
            nv12_to_bgra(&y_plane, 8, &uv_plane, 8, (4, 2), &mut out);
            assert_eq!(out.len(), 32);
            for pixel in out.as_chunks::<4>().0 {
                for (got, want) in pixel[..3].iter().zip([blue, green, red]) {
                    assert!(
                        (i32::from(*got) - i32::from(want)).abs() <= 2,
                        "{red},{green},{blue}: {pixel:?}"
                    );
                }
                assert_eq!(pixel[3], 255);
            }
        }
    }

    #[test]
    fn odd_sizes_and_short_planes_do_not_panic() {
        let mut out = Vec::new();
        nv12_to_bgra(&[16; 9], 3, &[128; 8], 4, (3, 3), &mut out);
        assert_eq!(out.len(), 36);
        assert!(out.as_chunks::<4>().0.iter().all(|p| p == &[0, 0, 0, 255]));
        // Planes shorter than the size: the rows there stay empty (all 0), no panic.
        nv12_to_bgra(&[16; 4], 4, &[], 4, (4, 4), &mut out);
        assert_eq!(out.len(), 64);
        assert!(out.iter().all(|&byte| byte == 0));
    }
}
