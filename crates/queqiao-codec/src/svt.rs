//! AV1 on the CPU when no GPU encoder works (queqiao-svtav1: SVT-AV1), Linux only for now. A Linux PC whose GPUs refuse
//! NVENC sent H.264 from OpenH264, scaled from 2560x1440 to 1080p at 30 frames and a few Mbit/s: its text came out
//! blurry (2026-12-02). SVT-AV1 encodes the screen at its own size, with AV1's screen-content tools (palette, intra
//! block copy) for text; the viewer's GPU decodes it.
//!
//! It is offered only on a PC with MIN_THREADS or more (it needs several cores where OpenH264 needs one or two), and
//! the agent prefers any GPU encoder to it (session.rs's automatic_codec). The picture comes as NV12 (cpu_convert.rs:
//! BT.709, limited range) and goes to SVT-AV1 as three planes.

use std::time::{Duration, Instant};

use queqiao_svtav1::{Encoder, Settings};

use crate::config::{EncodedFrame, EncoderConfig, SoftwareTiming};

/// The fewest CPU threads SVT-AV1 is offered with; below, OpenH264 (H.264) stays the CPU's encoder.
pub(crate) const MIN_THREADS: usize = 8;

/// How long a picture's packet may take before the encode is reported as failed (SVT-AV1 takes milliseconds).
const PACKET_WAIT: Duration = Duration::from_secs(2);

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Whether SVT-AV1 is built in and this PC has the cores for it.
pub(crate) fn usable() -> bool {
    queqiao_svtav1::AVAILABLE && threads() >= MIN_THREADS
}

/// SVT-AV1's level of parallelism for `threads`: level 5 (about 16 to 24 threads) on a big machine, 4 below. Not its
/// own choice by the core count, which takes every core of a big machine: the agent shares the PC with its user.
fn parallelism(threads: usize) -> u32 {
    if threads >= 24 { 5 } else { 4 }
}

/// The speed preset for a picture of `width` x `height`: 10 up to 1080p, 11 above (more pixels to the frame time).
fn preset(width: u32, height: u32) -> i32 {
    if u64::from(width) * u64::from(height) <= 1920 * 1080 {
        10
    } else {
        11
    }
}

pub(crate) struct SvtCore {
    encoder: Encoder,
    u: Vec<u8>,
    v: Vec<u8>,
    ready: Vec<EncodedFrame>,
    pub(crate) name: String,
    pub(crate) timing: SoftwareTiming,
}

impl SvtCore {
    pub(crate) fn open(config: &EncoderConfig) -> Result<Self, String> {
        if !usable() {
            return Err(format!(
                "SVT-AV1: {} (it needs {MIN_THREADS} CPU threads)",
                if queqiao_svtav1::AVAILABLE {
                    format!("{} CPU threads here", threads())
                } else {
                    "not built for this system".to_string()
                }
            ));
        }
        let settings = Settings {
            width: config.width,
            height: config.height,
            fps: config.fps,
            bitrate: config.bitrate,
            preset: preset(config.width, config.height),
            parallelism: parallelism(threads()),
        };
        let encoder = Encoder::open(&settings)?;
        Ok(Self {
            encoder,
            u: Vec::new(),
            v: Vec::new(),
            ready: Vec::new(),
            name: format!(
                "SVT-AV1 (software, preset {}, parallelism {})",
                settings.preset, settings.parallelism
            ),
            timing: SoftwareTiming::default(),
        })
    }

    /// The bitrate from the next picture on.
    pub(crate) fn set_bitrate(&mut self, bitrate: u32) -> Result<(), String> {
        self.encoder.set_bitrate(bitrate);
        Ok(())
    }

    pub(crate) fn poll(&mut self, out: &mut Vec<EncodedFrame>) {
        out.append(&mut self.ready);
    }

    /// Encodes one NV12 picture now: `y` is `height` rows of `pitch` bytes, `uv` the `height / 2` rows of interleaved
    /// U, V after it. `time` is in 100 ns units; `copy_ms` (how long getting the planes took) goes into the timing.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_nv12(
        &mut self,
        y: &[u8],
        uv: &[u8],
        pitch: usize,
        (width, height): (usize, usize),
        time: i64,
        keyframe: bool,
        copy_ms: f64,
    ) -> Result<(), String> {
        let started = Instant::now();
        let chroma_width = width / 2;
        self.u.resize(chroma_width * (height / 2), 0);
        self.v.resize(chroma_width * (height / 2), 0);
        let rows = self
            .u
            .chunks_exact_mut(chroma_width)
            .zip(self.v.chunks_exact_mut(chroma_width));
        for ((u_row, v_row), uv_row) in rows.zip(uv.chunks(pitch)) {
            let pairs = uv_row[..width].as_chunks::<2>().0;
            for ((u, v), &[cb, cr]) in u_row.iter_mut().zip(v_row.iter_mut()).zip(pairs) {
                *u = cb;
                *v = cr;
            }
        }
        let split = Instant::now();
        let packets = self.encoder.encode(
            y,
            &self.u,
            &self.v,
            pitch,
            chroma_width,
            time,
            keyframe,
            PACKET_WAIT,
        );
        let done = Instant::now();
        self.timing.frames += 1;
        self.timing.copy_ms += copy_ms + (split - started).as_secs_f64() * 1e3;
        self.timing.encode_ms += (done - split).as_secs_f64() * 1e3;
        let packets = packets?;
        if packets.is_empty() {
            return Err(format!(
                "SVT-AV1: no packet within {} ms",
                PACKET_WAIT.as_millis()
            ));
        }
        for packet in packets {
            if !packet.data.is_empty() {
                self.ready.push(EncodedFrame {
                    data: packet.data,
                    time: packet.pts,
                    keyframe: packet.keyframe,
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_machines_keep_cores_for_their_users() {
        assert_eq!(parallelism(8), 4);
        assert_eq!(parallelism(23), 4);
        assert_eq!(parallelism(56), 5);
        assert_eq!(preset(1920, 1080), 10);
        assert_eq!(preset(2560, 1440), 11);
    }
}
