//! AV1 on the CPU for an agent without a GPU encoder (2026-12-02: a Linux PC whose GPUs refuse NVENC sent H.264 from
//! OpenH264, scaled to 1080p and blurry): SVT-AV1 4.2.0, built from its source (build.rs), through the shim in
//! src/shim.c, which holds the real-time settings. On other systems [`AVAILABLE`] is false and [`Encoder::open`] says
//! so.
//!
//! One picture in gives one packet out (low delay, no look-ahead): [`Encoder::encode`] sends it and waits for its
//! packet, an AV1 temporal unit in the low-overhead format (each OBU with its size), as NVENC's AV1 is sent. Key frames
//! carry the sequence header, so that a viewer can start at any of them.

use std::time::Duration;
#[cfg(svtav1)]
use std::time::Instant;

/// Whether this build has SVT-AV1 (Linux on x86-64 or AArch64).
pub const AVAILABLE: bool = cfg!(svtav1);

/// What to encode, and how.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Bits per second (constant bitrate; [`Encoder::set_bitrate`] changes it).
    pub bitrate: u32,
    /// SVT-AV1's speed preset: 9 (slower, better) to 13 (fastest) in its real-time build.
    pub preset: i32,
    /// SVT-AV1's level of parallelism, 1 to 6 (each about twice the threads of the one before), 0 for its own choice
    /// by the core count.
    pub parallelism: u32,
}

/// One encoded picture: an AV1 temporal unit.
#[derive(Debug)]
pub struct Packet {
    pub data: Vec<u8>,
    /// A key frame: a decoder can start here.
    pub keyframe: bool,
    pub pts: i64,
}

#[cfg(svtav1)]
mod ffi {
    use std::ffi::{c_char, c_int};

    #[repr(C)]
    pub struct QqSvt {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        pub fn qq_svt_open(
            out: *mut *mut QqSvt,
            width: u32,
            height: u32,
            fps: u32,
            bitrate: u32,
            preset: i32,
            parallelism: u32,
            error: *mut c_char,
            error_len: usize,
        ) -> c_int;
        pub fn qq_svt_send(
            s: *mut QqSvt,
            y: *const u8,
            u: *const u8,
            v: *const u8,
            y_stride: u32,
            uv_stride: u32,
            pts: i64,
            keyframe: c_int,
            error: *mut c_char,
            error_len: usize,
        ) -> c_int;
        pub fn qq_svt_receive(
            s: *mut QqSvt,
            data: *mut *const u8,
            len: *mut usize,
            keyframe: *mut c_int,
            pts: *mut i64,
            error: *mut c_char,
            error_len: usize,
        ) -> c_int;
        pub fn qq_svt_set_bitrate(s: *mut QqSvt, bitrate: u32);
        pub fn qq_svt_close(s: *mut QqSvt);
    }
}

/// An SVT-AV1 encoder for pictures of one size.
pub struct Encoder {
    #[cfg(svtav1)]
    raw: *mut ffi::QqSvt,
    #[cfg_attr(not(svtav1), allow(dead_code))]
    settings: Settings,
}

// The encoder is used from one thread at a time (the agent's session thread); SVT-AV1's own threads are its own.
unsafe impl Send for Encoder {}

#[cfg(svtav1)]
fn text(buffer: &[u8]) -> String {
    let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

impl Encoder {
    pub fn open(settings: &Settings) -> Result<Encoder, String> {
        #[cfg(svtav1)]
        {
            if settings.width < 64
                || settings.height < 64
                || !settings.width.is_multiple_of(2)
                || !settings.height.is_multiple_of(2)
            {
                return Err(format!(
                    "SVT-AV1: {}x{} (even sizes of 64 or more)",
                    settings.width, settings.height
                ));
            }
            let mut raw = std::ptr::null_mut();
            let mut error = [0u8; 256];
            let code = unsafe {
                ffi::qq_svt_open(
                    &mut raw,
                    settings.width,
                    settings.height,
                    settings.fps,
                    settings.bitrate,
                    settings.preset,
                    settings.parallelism,
                    error.as_mut_ptr().cast(),
                    error.len(),
                )
            };
            if code != 0 || raw.is_null() {
                return Err(text(&error));
            }
            Ok(Encoder {
                raw,
                settings: *settings,
            })
        }
        #[cfg(not(svtav1))]
        {
            let _ = settings;
            Err("SVT-AV1: not built for this system".into())
        }
    }

    /// The bitrate (bits per second) from the next picture on.
    pub fn set_bitrate(&mut self, bitrate: u32) {
        #[cfg(svtav1)]
        unsafe {
            ffi::qq_svt_set_bitrate(self.raw, bitrate)
        };
        #[cfg(not(svtav1))]
        let _ = bitrate;
    }

    /// Encodes one picture (8-bit 4:2:0: `y` the encoder's height in rows `y_stride` bytes apart, `u` and `v` half as
    /// many rows `uv_stride` apart) and waits up to `wait` for its packet. Returns the packets that came out (one, as a
    /// rule; none when the wait ran out).
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        y_stride: usize,
        uv_stride: usize,
        pts: i64,
        keyframe: bool,
        wait: Duration,
    ) -> Result<Vec<Packet>, String> {
        #[cfg(svtav1)]
        {
            let height = self.settings.height as usize;
            let width = self.settings.width as usize;
            if y_stride < width
                || uv_stride < width / 2
                || y.len() < y_stride * height
                || u.len() < uv_stride * (height / 2)
                || v.len() < uv_stride * (height / 2)
            {
                return Err("SVT-AV1: the planes are smaller than the picture".into());
            }
            let mut error = [0u8; 256];
            let code = unsafe {
                ffi::qq_svt_send(
                    self.raw,
                    y.as_ptr(),
                    u.as_ptr(),
                    v.as_ptr(),
                    y_stride as u32,
                    uv_stride as u32,
                    pts,
                    i32::from(keyframe),
                    error.as_mut_ptr().cast(),
                    error.len(),
                )
            };
            if code != 0 {
                return Err(text(&error));
            }
            let mut packets = Vec::new();
            let deadline = Instant::now() + wait;
            loop {
                let mut data = std::ptr::null();
                let mut len = 0usize;
                let mut key = 0;
                let mut packet_pts = 0i64;
                let got = unsafe {
                    ffi::qq_svt_receive(
                        self.raw,
                        &mut data,
                        &mut len,
                        &mut key,
                        &mut packet_pts,
                        error.as_mut_ptr().cast(),
                        error.len(),
                    )
                };
                match got {
                    1 => {
                        let bytes = if data.is_null() || len == 0 {
                            Vec::new()
                        } else {
                            unsafe { std::slice::from_raw_parts(data, len) }.to_vec()
                        };
                        packets.push(Packet {
                            data: bytes,
                            keyframe: key != 0,
                            pts: packet_pts,
                        });
                        // This picture's packet: those before it came out with earlier ones.
                        if packet_pts >= pts {
                            break;
                        }
                    }
                    0 if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_micros(200));
                    }
                    0 => break,
                    _ => return Err(text(&error)),
                }
            }
            Ok(packets)
        }
        #[cfg(not(svtav1))]
        {
            let _ = (y, u, v, y_stride, uv_stride, pts, keyframe, wait);
            Err("SVT-AV1: not built for this system".into())
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        #[cfg(svtav1)]
        unsafe {
            ffi::qq_svt_close(self.raw)
        };
    }
}

#[cfg(all(test, svtav1))]
mod tests {
    use super::*;

    /// The OBU types of a temporal unit (low-overhead format), in order.
    fn obu_types(data: &[u8]) -> Vec<u8> {
        let mut types = Vec::new();
        let mut at = 0usize;
        while at < data.len() {
            let header = data[at];
            types.push((header >> 3) & 0x0F);
            at += 1 + usize::from(header & 0x04 != 0);
            if header & 0x02 == 0 {
                break;
            }
            let mut size = 0usize;
            let mut shift = 0;
            loop {
                let byte = data[at];
                at += 1;
                size |= usize::from(byte & 0x7F) << shift;
                shift += 7;
                if byte & 0x80 == 0 {
                    break;
                }
            }
            at += size;
        }
        types
    }

    /// A grey picture with a box at `x` (a picture that changes from one frame to the next).
    fn picture(width: usize, height: usize, x: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut y = vec![120u8; width * height];
        for row in 40..80 {
            for column in x..(x + 40).min(width) {
                y[row * width + column] = 235;
            }
        }
        (
            y,
            vec![128u8; width / 2 * height / 2],
            vec![128u8; width / 2 * height / 2],
        )
    }

    #[test]
    fn each_picture_is_a_packet_and_key_frames_carry_the_sequence_header() {
        let (width, height) = (320usize, 192usize);
        let mut encoder = Encoder::open(&Settings {
            width: width as u32,
            height: height as u32,
            fps: 30,
            bitrate: 1_000_000,
            preset: 12,
            parallelism: 2,
        })
        .expect("SVT-AV1 opens");
        let mut keyframes = Vec::new();
        for frame in 0..20i64 {
            if frame == 5 {
                encoder.set_bitrate(500_000);
            }
            let (y, u, v) = picture(width, height, (frame as usize * 8) % 240);
            let packets = encoder
                .encode(
                    &y,
                    &u,
                    &v,
                    width,
                    width / 2,
                    frame,
                    frame == 12,
                    Duration::from_secs(5),
                )
                .expect("encodes");
            assert_eq!(packets.len(), 1, "frame {frame}: one packet");
            let packet = &packets[0];
            assert_eq!(packet.pts, frame);
            assert!(!packet.data.is_empty());
            let types = obu_types(&packet.data);
            // A key frame starts with a temporal delimiter (2) and its sequence header (1).
            if packet.keyframe {
                keyframes.push(frame);
                assert!(
                    types.contains(&1),
                    "frame {frame}: key frame without a sequence header: {types:?}"
                );
            }
        }
        // The first and the one asked for, no others.
        assert_eq!(keyframes, [0, 12]);
    }

    /// Noise in the luma (`seed` changes it): a picture no bitrate is enough for, so each frame's size follows the
    /// rate.
    fn noise(width: usize, height: usize, seed: u32) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let y = (0..width * height)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                16 + (state % 220) as u8
            })
            .collect();
        (
            y,
            vec![128u8; width / 2 * height / 2],
            vec![128u8; width / 2 * height / 2],
        )
    }

    #[test]
    fn a_lower_bitrate_makes_smaller_frames() {
        let (width, height) = (320usize, 192usize);
        let mut encoder = Encoder::open(&Settings {
            width: width as u32,
            height: height as u32,
            fps: 30,
            bitrate: 2_000_000,
            preset: 12,
            parallelism: 2,
        })
        .expect("SVT-AV1 opens");
        let mut sizes = Vec::new();
        for frame in 0..60i64 {
            if frame == 30 {
                encoder.set_bitrate(250_000);
            }
            let (y, u, v) = noise(width, height, frame as u32);
            let packets = encoder
                .encode(
                    &y,
                    &u,
                    &v,
                    width,
                    width / 2,
                    frame,
                    false,
                    Duration::from_secs(5),
                )
                .expect("encodes");
            sizes.push(packets.iter().map(|p| p.data.len()).sum::<usize>());
        }
        // The last ten of each half: settled at each rate (2 Mbit/s at 30 frames: about 8 kB a frame; 250 kbit/s:
        // about 1 kB).
        let average = |range: std::ops::Range<usize>| sizes[range].iter().sum::<usize>() / 10;
        let (high, low) = (average(20..30), average(50..60));
        assert!(
            high > 3 * low,
            "2 Mbit/s: {high} bytes a frame, 250 kbit/s: {low}"
        );
    }

    #[test]
    fn sizes_it_cannot_take_are_refused() {
        let settings = |width, height| Settings {
            width,
            height,
            fps: 30,
            bitrate: 1_000_000,
            preset: 12,
            parallelism: 1,
        };
        assert!(Encoder::open(&settings(63, 64)).is_err());
        assert!(Encoder::open(&settings(321, 192)).is_err());
    }
}
