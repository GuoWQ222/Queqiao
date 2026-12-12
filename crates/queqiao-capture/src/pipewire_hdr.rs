//! BT.2100 RGB to the sRGB bytes used by normal desktop sessions.
//! Used only for a source that cannot deliver compositor-mapped SDR.
use std::sync::LazyLock;

use super::{
    VIDEO_FORMAT_ABGR210, VIDEO_FORMAT_ARGB210, VIDEO_FORMAT_BGRA, VIDEO_FORMAT_BGRX,
    VIDEO_FORMAT_XBGR210, VIDEO_FORMAT_XRGB210,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Transfer {
    Pq,
    Hlg,
}

// BT.2408 reference white when the source supplies no desktop white in nits.
const WHITE_NITS: f32 = 203.0;

// Keep the source's ten-bit precision through the transfer and gamut conversion.
static PQ: LazyLock<[f32; 1024]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let signal = (i as f64 / 1023.0).powf(32.0 / 2523.0);
        let linear = ((signal - 3424.0 / 4096.0).max(0.0)
            / (2413.0 / 128.0 - (2392.0 / 128.0) * signal))
            .powf(16384.0 / 2610.0);
        (10000.0 * linear / f64::from(WHITE_NITS)) as f32
    })
});
static HLG: LazyLock<[f32; 1024]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let signal = i as f32 / 1023.0;
        if signal <= 0.5 {
            signal * signal / 3.0
        } else {
            (((signal - 0.5599107) / 0.17883277).exp() + 0.28466892) / 12.0
        }
    })
});
static SRGB: LazyLock<[u8; 4097]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let v = i as f32 / 4096.0;
        let s = if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (255.0 * s).round() as u8
    })
});

impl Transfer {
    pub(super) fn convert(self, row: &mut [u8], format: u32) {
        let curve = match self {
            Self::Pq => &*PQ,
            Self::Hlg => &*HLG,
        };
        for pixel in row.as_chunks_mut::<4>().0 {
            let codes = match format {
                VIDEO_FORMAT_XRGB210 | VIDEO_FORMAT_ARGB210 | VIDEO_FORMAT_XBGR210
                | VIDEO_FORMAT_ABGR210 => {
                    let word = u32::from_le_bytes(*pixel);
                    let mut rgb = [word >> 20 & 1023, word >> 10 & 1023, word & 1023];
                    if matches!(format, VIDEO_FORMAT_XBGR210 | VIDEO_FORMAT_ABGR210) {
                        rgb.swap(0, 2);
                    }
                    rgb
                }
                _ => {
                    let mut rgb = [pixel[0], pixel[1], pixel[2]];
                    if matches!(format, VIDEO_FORMAT_BGRX | VIDEO_FORMAT_BGRA) {
                        rgb.swap(0, 2);
                    }
                    rgb.map(|v| (u32::from(v) * 1023 + 127) / 255)
                }
            };
            let [r, g, b] = codes.map(|code| curve[code as usize]);
            // A 1000-nit HLG reference display, system gamma 1.2 (BT.2100).
            let scale = match self {
                Self::Pq => 1.0,
                Self::Hlg => {
                    (0.2627 * r + 0.6780 * g + 0.0593 * b).powf(0.2) * (1000.0 / WHITE_NITS)
                }
            };
            // Linear BT.2020 to BT.709. Clip after converting to the destination gamut.
            let encode = |v: f32| SRGB[((v * scale).clamp(0.0, 1.0) * 4096.0).round() as usize];
            *pixel = [
                encode(-0.018151 * r - 0.100579 * g + 1.118730 * b),
                encode(-0.124550 * r + 1.132900 * g - 0.008349 * b),
                encode(1.660491 * r - 0.587641 * g - 0.072850 * b),
                255,
            ];
        }
    }
}
