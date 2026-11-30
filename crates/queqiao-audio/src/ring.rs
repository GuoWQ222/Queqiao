//! What the macOS sound layer (coreaudio.rs) keeps between the system's real-time audio threads and the session's:
//! a ring of interleaved samples that never allocates once made (the audio thread only takes the lock if it is free,
//! so it never waits), a resampler for microphones that do not run at 48 kHz (macOS converts the rate for
//! playback, not for recording), and the turning of other channel layouts into interleaved stereo. Pure, so they are
//! tested on every system.

/// A fixed-size ring of interleaved samples.
pub(crate) struct Ring {
    samples: Box<[f32]>,
    /// Where the oldest sample is, and how many there are.
    start: usize,
    len: usize,
}

impl Ring {
    pub(crate) fn new(capacity: usize) -> Ring {
        Ring {
            samples: vec![0.0; capacity.max(1)].into_boxed_slice(),
            start: 0,
            len: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn free(&self) -> usize {
        self.samples.len() - self.len
    }

    /// Adds as many of `input` as fit; the number added.
    pub(crate) fn push(&mut self, input: &[f32]) -> usize {
        let count = input.len().min(self.free());
        let capacity = self.samples.len();
        for (offset, &sample) in input[..count].iter().enumerate() {
            self.samples[(self.start + self.len + offset) % capacity] = sample;
        }
        self.len += count;
        count
    }

    /// Adds `input`, dropping the oldest samples to make room (a capture nobody reads keeps its last second).
    pub(crate) fn push_dropping_oldest(&mut self, input: &[f32]) {
        let input = &input[input.len().saturating_sub(self.samples.len())..];
        let short = input.len().saturating_sub(self.free());
        self.discard(short);
        self.push(input);
    }

    /// Fills the front of `out` with the oldest samples; the number taken.
    pub(crate) fn pop_into(&mut self, out: &mut [f32]) -> usize {
        let count = out.len().min(self.len);
        let capacity = self.samples.len();
        for (offset, slot) in out[..count].iter_mut().enumerate() {
            *slot = self.samples[(self.start + offset) % capacity];
        }
        self.discard(count);
        count
    }

    /// Everything in the ring, oldest first, appended to `out`.
    pub(crate) fn drain_into(&mut self, out: &mut Vec<f32>) {
        let at = out.len();
        out.resize(at + self.len, 0.0);
        self.pop_into(&mut out[at..]);
    }

    fn discard(&mut self, count: usize) {
        let count = count.min(self.len);
        self.start = (self.start + count) % self.samples.len();
        self.len -= count;
    }
}

/// Linear resampling of interleaved stereo to another rate, kept across calls (a microphone's voice; Opus takes 48
/// kHz).
pub(crate) struct Resampler {
    /// Input frames per output frame.
    step: f64,
    /// Where the next output frame falls, in input frames after `last`.
    position: f64,
    /// The last input frame of the previous call.
    last: [f32; 2],
}

impl Resampler {
    pub(crate) fn new(from_rate: f64, to_rate: f64) -> Resampler {
        Resampler {
            step: from_rate / to_rate,
            position: 1.0,
            last: [0.0; 2],
        }
    }

    /// Whether the rates are the same (nothing to do).
    pub(crate) fn passes_through(&self) -> bool {
        (self.step - 1.0).abs() < 1e-9
    }

    /// `input` (interleaved stereo at the source rate) at the target rate, appended to `out`.
    pub(crate) fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passes_through() {
            out.extend_from_slice(input);
            return;
        }
        let frames = input.len() / 2;
        // Frame i of the input is at i + 1 here, `last` at 0.
        let frame = |index: usize, last: [f32; 2]| -> [f32; 2] {
            if index == 0 {
                last
            } else {
                [input[(index - 1) * 2], input[(index - 1) * 2 + 1]]
            }
        };
        while self.position <= frames as f64 {
            let below = self.position.floor() as usize;
            let fraction = (self.position - below as f64) as f32;
            let a = frame(below, self.last);
            let b = if below < frames {
                frame(below + 1, self.last)
            } else {
                a
            };
            out.push(a[0] + (b[0] - a[0]) * fraction);
            out.push(a[1] + (b[1] - a[1]) * fraction);
            self.position += self.step;
        }
        if frames > 0 {
            self.last = frame(frames, self.last);
            self.position -= frames as f64;
        }
    }
}

/// `samples` with `channels` channels as interleaved stereo, appended to `out`: frame by frame (interleaved), or each
/// channel's samples after the other's (planar). A single channel goes to both sides; channels past two are left out.
pub(crate) fn to_stereo(samples: &[f32], channels: usize, planar: bool, out: &mut Vec<f32>) {
    let channels = channels.max(1);
    let frames = samples.len() / channels;
    let at = |frame: usize, channel: usize| {
        if planar {
            samples[channel * frames + frame]
        } else {
            samples[frame * channels + channel]
        }
    };
    out.reserve(frames * 2);
    for frame in 0..frames {
        let left = at(frame, 0);
        let right = if channels > 1 { at(frame, 1) } else { left };
        out.extend([left, right]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_keeps_order_across_its_end() {
        let mut ring = Ring::new(6);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0, 4.0]), 4);
        let mut out = [0.0; 2];
        assert_eq!(ring.pop_into(&mut out), 2);
        assert_eq!(out, [1.0, 2.0]);
        // Wraps around: 3, 4, 5, 6, 7, 8 (the last two do not fit... until room is made).
        assert_eq!(ring.push(&[5.0, 6.0, 7.0, 8.0, 9.0]), 4);
        assert_eq!(ring.free(), 0);
        let mut all = Vec::new();
        ring.drain_into(&mut all);
        assert_eq!(all, [3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!(ring.len(), 0);
        // Taking more than there is takes what there is.
        let mut big = [9.0; 4];
        assert_eq!(ring.pop_into(&mut big), 0);
    }

    #[test]
    fn a_full_capture_ring_drops_its_oldest() {
        let mut ring = Ring::new(4);
        ring.push_dropping_oldest(&[1.0, 2.0, 3.0]);
        ring.push_dropping_oldest(&[4.0, 5.0]);
        let mut all = Vec::new();
        ring.drain_into(&mut all);
        assert_eq!(all, [2.0, 3.0, 4.0, 5.0]);
        ring.push_dropping_oldest(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        all.clear();
        ring.drain_into(&mut all);
        assert_eq!(all, [3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn resampling_keeps_the_length_and_the_shape() {
        // One second of a slow ramp at 44.1 kHz becomes one second at 48 kHz, in pieces of any size.
        let mut resampler = Resampler::new(44_100.0, 48_000.0);
        let input: Vec<f32> = (0..44_100)
            .flat_map(|i| {
                let value = i as f32 / 44_100.0;
                [value, -value]
            })
            .collect();
        let mut out = Vec::new();
        for piece in input.chunks(2 * 441) {
            resampler.process(piece, &mut out);
        }
        let frames = out.len() / 2;
        assert!((47_990..=48_010).contains(&frames), "{frames}");
        // The ramp stays a ramp: each output frame near its time's value, left and right opposite.
        for (index, pair) in out.chunks(2).enumerate().step_by(997) {
            let expected = index as f32 / 48_000.0;
            assert!((pair[0] - expected).abs() < 1e-3, "{index}: {}", pair[0]);
            assert_eq!(pair[0], -pair[1]);
        }
        let mut same = Resampler::new(48_000.0, 48_000.0);
        assert!(same.passes_through());
        let mut copied = Vec::new();
        same.process(&[0.5, 0.25], &mut copied);
        assert_eq!(copied, [0.5, 0.25]);
    }

    #[test]
    fn channel_layouts_become_interleaved_stereo() {
        let mut out = Vec::new();
        // Planar stereo: the left plane, then the right one.
        to_stereo(&[1.0, 2.0, 3.0, -1.0, -2.0, -3.0], 2, true, &mut out);
        assert_eq!(out, [1.0, -1.0, 2.0, -2.0, 3.0, -3.0]);
        out.clear();
        to_stereo(&[1.0, -1.0, 2.0, -2.0], 2, false, &mut out);
        assert_eq!(out, [1.0, -1.0, 2.0, -2.0]);
        out.clear();
        // Mono on both sides; a third channel left out (planar and interleaved).
        to_stereo(&[0.5, 0.25], 1, true, &mut out);
        assert_eq!(out, [0.5, 0.5, 0.25, 0.25]);
        out.clear();
        to_stereo(&[1.0, 2.0, 9.0, 3.0, 4.0, 9.0], 3, false, &mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
        out.clear();
        to_stereo(&[1.0, 3.0, 2.0, 4.0, 9.0, 9.0], 3, true, &mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
    }
}
