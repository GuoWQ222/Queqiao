//! The phone's microphone to the PC, as the desktop viewer's "Send my microphone" (`Command::Microphone`): the PC plays
//! it into a virtual microphone (VB-CABLE on Windows, Queqiao's own on a Mac, a null sink on Linux) that its programs
//! record from, made its default microphone unless the person chose otherwise (`Command::MicrophoneAsDefault`).
//!
//! The phone records only while a program on that PC records from the virtual microphone (`Message::MicrophoneUse`,
//! said by the PC at once and on each change): until then its microphone stays closed and the phone's recording sign
//! off. A PC that never says who records (a Queqiao there from before 2026-12-07) gets the microphone the whole time
//! it is on, once it had [`TELL_WITHIN`] to say it.
//!
//! [`Gate`] decides (the engine's, one per session); [`Sink`] encodes what the app records (Opus, mono, 10 ms frames:
//! the PC's player decodes 10 ms at a time) and sends it from the app's recording thread.

use std::os::raw::c_int;
use std::time::{Duration, Instant};

use opusic_sys::{
    OpusEncoder, opus_encode_float, opus_encoder_create, opus_encoder_ctl, opus_encoder_destroy,
};
use queqiao_transport::AudioSender;
use serde_json::{Value, json};

/// How long a PC has, after the microphone was asked for, to say who records there before it counts as one that does
/// not say (and the phone records the whole time the microphone is on). A Queqiao that says it looks at once (its
/// watch's first look) and then each 1.5 s; one whose PC is locked holds the command until the password is given, and
/// its word, coming later, counts then.
pub const TELL_WITHIN: Duration = Duration::from_secs(4);

/// The PC's words for a microphone it cannot take (its session.rs): no virtual microphone there, or a helper's.
const REFUSALS: [&str; 3] = [
    "that PC has no virtual microphone",
    "Queqiao's virtual microphone is not installed on that Mac",
    "someone helping from another account cannot send a microphone",
];

/// Whether the phone's microphone goes to the PC now, and what that PC said of it.
#[derive(Debug, Default)]
pub struct Gate {
    /// The person's switch.
    on: bool,
    /// When the microphone was last asked for (while the PC's first word is awaited).
    asked: Option<Instant>,
    /// The PC says who records: yes (it said so this session), no (it had TELL_WITHIN and did not), not yet.
    tells: Option<bool>,
    /// The programs there recording from the virtual microphone, and those recording from another one (program,
    /// microphone), as last said.
    listening: Vec<String>,
    elsewhere: Vec<(String, String)>,
    /// The programs already asked to restart (or to choose the virtual microphone): not asked again while it is on.
    told: Vec<(String, String)>,
    /// The PC said it cannot take it (no virtual microphone there, a helper's session).
    refused: bool,
}

/// What a change gives the person to read: programs there that now hear the microphone (when none did), and those
/// newly found recording from another microphone (their names, and the first one's microphone).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct News {
    pub heard: Option<Vec<String>>,
    pub restart: Option<(Vec<String>, String)>,
}

impl Gate {
    pub fn on(&self) -> bool {
        self.on
    }

    /// The phone records now: the microphone on, taken there, and a program there recording from it (or a PC that
    /// does not say who records).
    pub fn record(&self) -> bool {
        self.on
            && !self.refused
            && match self.tells {
                Some(true) => !self.listening.is_empty(),
                Some(false) => true,
                None => false,
            }
    }

    /// Turned on (asked of the PC at `now`) or off. What the PC said of the last time is forgotten, but not that it
    /// says who records (one that did not gets its time again: it may have refused the last time).
    pub fn turn(&mut self, on: bool, now: Instant) {
        *self = Gate {
            on,
            asked: on.then_some(now),
            tells: self.tells.filter(|tells| *tells),
            ..Gate::default()
        };
    }

    /// The PC's `Message::MicrophoneUse`. A word while the microphone is off (the empty one that follows a stop) only
    /// says that this PC tells.
    pub fn said(&mut self, listening: Vec<String>, elsewhere: Vec<(String, String)>) -> News {
        self.tells = Some(true);
        if !self.on {
            return News::default();
        }
        let heard = (self.listening.is_empty() && !listening.is_empty()).then(|| named(&listening));
        let new: Vec<&(String, String)> = elsewhere
            .iter()
            .filter(|entry| !self.told.contains(entry))
            .collect();
        let restart = new.first().map(|(_, microphone)| {
            let programs: Vec<String> = new.iter().map(|(program, _)| program.clone()).collect();
            (named(&programs), microphone.clone())
        });
        self.told.extend(new.into_iter().cloned());
        self.listening = listening;
        self.elsewhere = elsewhere;
        News { heard, restart }
    }

    /// The PC's notice: true when it says it cannot take the microphone (then the phone does not record).
    pub fn notice(&mut self, text: &str) -> bool {
        let refused = self.on && REFUSALS.iter().any(|refusal| text.starts_with(refusal));
        if refused {
            self.refused = true;
        }
        refused
    }

    /// Time passing: true when the PC's time to say who records ran out just now (it counts as one that does not).
    pub fn tick(&mut self, now: Instant) -> bool {
        let out = self.on
            && !self.refused
            && self.tells.is_none()
            && self
                .asked
                .is_some_and(|asked| now.saturating_duration_since(asked) >= TELL_WITHIN);
        if out {
            self.tells = Some(false);
        }
        out
    }

    /// The app's "microphone" event: the state, and `news` when there is some.
    pub fn event(&self, as_default: bool, news: &News) -> Value {
        let mut body = json!({
            "on": self.on,
            "record": self.record(),
            "tells": self.tells,
            "refused": self.refused,
            "listening": self.listening,
            "elsewhere": self.elsewhere.iter().map(|(program, microphone)| json!([program, microphone])).collect::<Vec<_>>(),
            "as_default": as_default,
        });
        if let Some(heard) = &news.heard {
            body["heard"] = json!(heard);
        }
        if let Some((programs, microphone)) = &news.restart {
            body["restart"] = json!({"programs": programs, "microphone": microphone});
        }
        json!({ "microphone": body })
    }
}

/// Programs' names as the person reads them: the empty ones (a PC whose system does not say who records) left out,
/// each once, in order.
fn named(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names.iter().filter(|name| !name.is_empty()) {
        if !out.contains(name) {
            out.push(name.clone());
        }
    }
    out
}

/// From opus_defines.h.
const APPLICATION_VOIP: c_int = 2048;
const SET_BITRATE: c_int = 4002;
/// Speech, mono: as clear as it gets for a voice (calls use 16-32 kbit/s).
const BITRATE: c_int = 32_000;
/// The rates libopus takes as they are; any other is made 48 kHz first ([`Resampler`]).
const OPUS_RATES: [u32; 5] = [8_000, 12_000, 16_000, 24_000, 48_000];
/// A gap in what the app records longer than this past the last piece's own length (it stopped and started again, or
/// fell behind) puts the stream's time back on the clock (as the desktop's capture after a silence). Pieces come
/// as the phone records them: 10 ms on Android, about 100 ms on an iPhone (its taps' smallest).
const GAP: Duration = Duration::from_millis(40);

/// libopus's encoder: mono, speech.
struct Opus(*mut OpusEncoder);

// Used by one thread at a time (behind the core's lock).
unsafe impl Send for Opus {}

impl Opus {
    fn new(rate: u32) -> Result<Opus, String> {
        let mut error: c_int = 0;
        let encoder = unsafe { opus_encoder_create(rate as i32, 1, APPLICATION_VOIP, &mut error) };
        if encoder.is_null() || error != 0 {
            return Err(format!("opus_encoder_create: error {error}"));
        }
        let opus = Opus(encoder);
        let result = unsafe { opus_encoder_ctl(opus.0, SET_BITRATE, BITRATE) };
        if result != 0 {
            return Err(format!("setting the bitrate: error {result}"));
        }
        Ok(opus)
    }

    fn encode(&mut self, frame: &[f32]) -> Result<Vec<u8>, String> {
        let mut packet = vec![0u8; 1275];
        let length = unsafe {
            opus_encode_float(
                self.0,
                frame.as_ptr(),
                frame.len() as c_int,
                packet.as_mut_ptr(),
                packet.len() as i32,
            )
        };
        if length < 0 {
            return Err(format!("opus_encode_float: error {length}"));
        }
        packet.truncate(length as usize);
        Ok(packet)
    }
}

impl Drop for Opus {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.0) };
    }
}

/// Another rate made 48 kHz, by straight lines between samples (speech has nothing up where that matters).
#[derive(Debug)]
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output sample falls, counted from `last` (0..1 between it and the next input sample).
    at: f64,
    last: f32,
}

impl Resampler {
    fn new(rate: u32) -> Resampler {
        Resampler {
            step: f64::from(rate) / 48_000.0,
            at: 0.0,
            last: 0.0,
        }
    }

    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &sample in input {
            while self.at < 1.0 {
                out.push(self.last + (sample - self.last) * self.at as f32);
                self.at += self.step;
            }
            self.at -= 1.0;
            self.last = sample;
        }
    }
}

/// What the app records, as Opus packets with their time (48 kHz units).
pub struct Encoder {
    /// The rate the app records at.
    rate: u32,
    opus: Opus,
    resampler: Option<Resampler>,
    /// Samples per 10 ms frame at the encoder's rate.
    frame: usize,
    pending: Vec<f32>,
    started: Instant,
    /// The next frame's time, 48 kHz units.
    position: u64,
    /// When the last piece came, and how long it was.
    last: Option<(Instant, Duration)>,
}

impl Encoder {
    pub fn new(rate: u32, now: Instant) -> Result<Encoder, String> {
        if !(8_000..=192_000).contains(&rate) {
            return Err(format!("a microphone at {rate} Hz"));
        }
        let (opus_rate, resampler) = if OPUS_RATES.contains(&rate) {
            (rate, None)
        } else {
            (48_000, Some(Resampler::new(rate)))
        };
        Ok(Encoder {
            rate,
            opus: Opus::new(opus_rate)?,
            resampler,
            frame: opus_rate as usize / 100,
            pending: Vec::new(),
            started: now,
            position: 0,
            last: None,
        })
    }

    /// `pcm` (mono, -1..1) recorded up to `now`: the packets it completes, each with its time. Frames of digital
    /// silence (a phone that gives zeros while its microphone is taken) are left out, their time kept.
    pub fn push(&mut self, pcm: &[f32], now: Instant) -> Vec<(Vec<u8>, u64)> {
        // After a gap the stream's time is the clock's (the PC's player starts again there, not behind).
        if self
            .last
            .is_none_or(|(last, length)| now.saturating_duration_since(last) > length + GAP)
        {
            let wall = now.saturating_duration_since(self.started).as_micros() as u64 * 48 / 1000;
            let wall = wall - wall % 480;
            if wall > self.position {
                self.position = wall;
            }
            self.pending.clear();
        }
        self.last = Some((
            now,
            Duration::from_micros(pcm.len() as u64 * 1_000_000 / u64::from(self.rate)),
        ));
        match &mut self.resampler {
            Some(resampler) => resampler.push(pcm, &mut self.pending),
            None => self.pending.extend_from_slice(pcm),
        }
        let mut packets = Vec::new();
        while self.pending.len() >= self.frame {
            let frame: Vec<f32> = self.pending.drain(..self.frame).collect();
            if frame.iter().any(|sample| *sample != 0.0)
                && let Ok(packet) = self.opus.encode(&frame)
            {
                packets.push((packet, self.position));
            }
            self.position += 480;
        }
        packets
    }
}

/// The app's recordings to the PC while the phone records (the engine makes one then, and drops it after).
pub struct Sink {
    sender: AudioSender,
    encoder: Option<Encoder>,
    pub packets: u64,
    /// The last rate's encoder failed: said once.
    pub failed: Option<String>,
}

impl Sink {
    pub fn new(sender: AudioSender) -> Sink {
        Sink {
            sender,
            encoder: None,
            packets: 0,
            failed: None,
        }
    }

    /// `pcm` (mono, -1..1) at `rate` Hz, encoded and sent; an encoder made for that rate when it changes (a Bluetooth
    /// headset's microphone records at 16 kHz).
    pub fn push(&mut self, pcm: &[f32], rate: u32, now: Instant) {
        if self.encoder.as_ref().map(|encoder| encoder.rate) != Some(rate) {
            let started = self.encoder.as_ref().map_or(now, |encoder| encoder.started);
            match Encoder::new(rate, started) {
                Ok(mut encoder) => {
                    // The stream's time goes on where the last encoder's was.
                    if let Some(old) = &self.encoder {
                        encoder.position = old.position;
                    }
                    self.encoder = Some(encoder);
                }
                Err(error) => {
                    self.failed = Some(error);
                    self.encoder = None;
                    return;
                }
            }
        }
        let Some(encoder) = self.encoder.as_mut() else {
            return;
        };
        for (packet, time) in encoder.push(pcm, now) {
            self.packets += 1;
            self.sender.send(packet, time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm;

    fn tone(rate: u32, from: usize, count: usize) -> Vec<f32> {
        (from..from + count)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn the_phone_records_only_while_a_program_there_listens() {
        let start = Instant::now();
        let mut gate = Gate::default();
        assert!(!gate.record());
        gate.turn(true, start);
        // Asked: nothing recorded before the PC says who records.
        assert!(!gate.record());
        assert!(!gate.tick(start + Duration::from_secs(1)));
        let news = gate.said(Vec::new(), Vec::new());
        assert_eq!(news, News::default());
        assert!(!gate.record(), "nobody listens there");
        let news = gate.said(vec!["Zoom".into()], Vec::new());
        assert_eq!(news.heard, Some(vec!["Zoom".to_string()]));
        assert!(gate.record());
        // Another program joining is no news; all of them gone, the phone stops.
        assert_eq!(
            gate.said(vec!["Teams".into(), "Zoom".into()], Vec::new())
                .heard,
            None
        );
        assert!(gate.said(Vec::new(), Vec::new()).heard.is_none());
        assert!(!gate.record());
        // Its time to say never runs out once it said something.
        assert!(!gate.tick(start + Duration::from_secs(60)));
        assert!(!gate.record());
        // Off: nothing, whatever it says after.
        gate.turn(false, start);
        assert_eq!(gate.said(vec!["Zoom".into()], Vec::new()), News::default());
        assert!(!gate.record());
        // On again: still a PC that tells, so it waits for its word.
        gate.turn(true, start + Duration::from_secs(70));
        assert!(!gate.tick(start + Duration::from_secs(80)));
        assert!(!gate.record());
    }

    #[test]
    fn a_pc_that_never_says_who_records_gets_it_the_whole_time() {
        let start = Instant::now();
        let mut gate = Gate::default();
        gate.turn(true, start);
        assert!(!gate.tick(start + TELL_WITHIN - Duration::from_millis(1)));
        assert!(!gate.record());
        assert!(gate.tick(start + TELL_WITHIN));
        assert!(gate.record());
        assert!(!gate.tick(start + TELL_WITHIN * 2), "said once");
        // A word that comes late (a PC locked meanwhile) counts from then on.
        gate.said(Vec::new(), Vec::new());
        assert!(!gate.record());
        assert!(
            gate.said(vec![String::new()], Vec::new())
                .heard
                .is_some_and(|names| names.is_empty())
        );
        assert!(gate.record(), "a Mac says only that its microphone records");
    }

    #[test]
    fn programs_on_another_microphone_are_asked_once_to_restart() {
        let mut gate = Gate::default();
        gate.turn(true, Instant::now());
        let wechat = ("WeChat".to_string(), "Microphone (Realtek)".to_string());
        let news = gate.said(
            Vec::new(),
            vec![wechat.clone(), ("".into(), "Headset".into())],
        );
        assert_eq!(
            news.restart,
            Some((
                vec!["WeChat".to_string()],
                "Microphone (Realtek)".to_string()
            ))
        );
        assert_eq!(
            gate.said(Vec::new(), vec![wechat.clone()]).restart,
            None,
            "asked already"
        );
        let qq = ("QQ".to_string(), "Microphone (Realtek)".to_string());
        assert_eq!(
            gate.said(Vec::new(), vec![wechat, qq])
                .restart
                .map(|(names, _)| names),
            Some(vec!["QQ".into()])
        );
        // The event says it all.
        let event = gate.event(false, &News::default());
        assert_eq!(event["microphone"]["elsewhere"][1][0], "QQ");
        assert_eq!(event["microphone"]["as_default"], false);
        assert_eq!(event["microphone"]["record"], false);
        assert!(event["microphone"].get("restart").is_none());
    }

    #[test]
    fn a_pc_without_a_virtual_microphone_stops_it() {
        let start = Instant::now();
        let mut gate = Gate::default();
        assert!(
            !gate.notice("that PC has no virtual microphone (VB-CABLE, for example, gives it one)"),
            "off"
        );
        gate.turn(true, start);
        assert!(!gate.notice("screen 2 (2560x1440), picture 1920x1080"));
        assert!(
            gate.notice("that PC has no virtual microphone (VB-CABLE, for example, gives it one)")
        );
        assert!(
            !gate.tick(start + TELL_WITHIN),
            "refused: no time running out"
        );
        assert!(!gate.record());
        assert_eq!(
            gate.event(true, &News::default())["microphone"]["refused"],
            true
        );
        // Asked again (VB-CABLE put in meanwhile): tried again.
        gate.turn(true, start + Duration::from_secs(9));
        assert!(gate.tick(start + Duration::from_secs(9) + TELL_WITHIN));
        assert!(gate.record());
    }

    /// Packets decoded as the PC's player decodes them (48 kHz stereo, 10 ms at a time) give the tone back, at any
    /// rate the phone records at, and their times go 10 ms apart.
    #[test]
    fn the_recording_comes_out_as_10_ms_packets_at_any_rate() {
        for rate in [48_000u32, 16_000, 44_100, 8_000] {
            let start = Instant::now();
            let mut encoder = Encoder::new(rate, start).unwrap();
            let mut decoder = pcm::Decoder::new().unwrap();
            let mut packets = Vec::new();
            // 400 ms in chunks of 7 ms (a phone's own buffer size), as they come.
            let chunk = rate as usize * 7 / 1000;
            for (n, from) in (0..rate as usize * 4 / 10).step_by(chunk).enumerate() {
                let now = start + Duration::from_millis(7 * n as u64);
                packets.extend(encoder.push(&tone(rate, from, chunk), now));
            }
            assert!(packets.len() >= 38, "{rate} Hz: {} packets", packets.len());
            let mut peak = 0f32;
            for (i, (packet, time)) in packets.iter().enumerate() {
                assert_eq!(*time, 480 * i as u64, "{rate} Hz");
                let mut out = vec![0f32; pcm::MOST_SAMPLES * pcm::CHANNELS];
                assert_eq!(decoder.decode(packet, &mut out), Ok(480), "{rate} Hz");
                if i > 10 {
                    peak = out[..960].iter().fold(peak, |m, s| m.max(s.abs()));
                }
            }
            assert!(peak > 0.3 && peak < 0.7, "{rate} Hz: peak {peak}");
        }
    }

    #[test]
    fn after_a_gap_the_time_is_the_clocks() {
        let start = Instant::now();
        let mut encoder = Encoder::new(48_000, start).unwrap();
        let first = encoder.push(&tone(48_000, 0, 960), start);
        assert_eq!(
            first.iter().map(|(_, time)| *time).collect::<Vec<_>>(),
            vec![0, 480]
        );
        // Recording again 2 s later: its packets are 2 s on, not straight after.
        let later = encoder.push(&tone(48_000, 960, 480), start + Duration::from_secs(2));
        assert_eq!(later.len(), 1);
        assert_eq!(later[0].1, 96_000);
        // Silence is left out, its time kept.
        let quiet = encoder.push(&[0.0; 480], start + Duration::from_millis(2010));
        assert!(quiet.is_empty());
        let next = encoder.push(&tone(48_000, 0, 480), start + Duration::from_millis(2020));
        assert_eq!(next[0].1, 96_000 + 960);
        assert!(Encoder::new(4_000, start).is_err());
    }

    #[test]
    fn pieces_of_100_ms_follow_each_other() {
        // An iPhone's taps give about 100 ms at a time, a little late or early: one stream, nothing dropped.
        let start = Instant::now();
        let mut encoder = Encoder::new(44_100, start).unwrap();
        let mut times = Vec::new();
        for (i, late) in [0u64, 7, 0, 15, 3, 0, 9, 0, 0, 12].iter().enumerate() {
            let at = start + Duration::from_millis(100 * i as u64 + late);
            let piece = tone(44_100, 4_410 * i, 4_410);
            times.extend(encoder.push(&piece, at).into_iter().map(|(_, time)| time));
        }
        assert!(times.len() >= 98, "{}", times.len());
        assert!(
            times.windows(2).all(|pair| pair[1] == pair[0] + 480),
            "{times:?}"
        );
        // Stopped for a second: on the clock again.
        let after = encoder.push(
            &tone(44_100, 0, 4_410),
            start + Duration::from_millis(2_000),
        );
        assert!(after[0].1 >= 96_000 - 480, "{}", after[0].1);
    }

    #[test]
    fn straight_lines_make_44_1_khz_48() {
        let mut resampler = Resampler::new(44_100);
        let mut out = Vec::new();
        resampler.push(&vec![0.25; 44_100], &mut out);
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
        assert!(out[10..].iter().all(|sample| (*sample - 0.25).abs() < 1e-6));
    }
}
