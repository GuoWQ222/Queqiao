//! The macOS sound check for a CI runner or a test Mac. It lists the outputs, mutes the default one and puts it back,
//! then plays a 1 kHz tone into an output while capturing the Mac's sound (ScreenCaptureKit), and says what each part
//! did: whether the output plays at all (frames its device asked for), whether the capture stream gives pictures and
//! sound buffers, their format, how many frames were taken and how many were not silent, and why buffers were not
//! taken. That is done with this process's tone into the default output, with another program's (afplay) into it,
//! and with this process's tone into the virtual microphone's feed when its driver is installed (an output whose
//! clock always runs). Last, the capture as a session does it (Opus packets), with the tone in the output that was
//! heard.
//!
//! Permissions: Screen & System Audio Recording for the capture.
//! Usage: mac_sound_probe. Last line: MAC_SOUND_PASS, MAC_SOUND_FAIL <what> or MAC_SOUND_SKIP <why>.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    let outputs = queqiao_audio::render_devices();
    println!("outputs: {outputs:?}");
    if outputs.is_empty() {
        println!("MAC_SOUND_SKIP no sound output on this machine");
        return;
    }
    let mut failures = Vec::new();
    match queqiao_audio::set_mute(None, true) {
        Ok(before) => {
            let back = queqiao_audio::set_mute(None, before);
            println!("default output muted (it was muted before: {before}); put back: {back:?}");
            if back != Ok(true) {
                failures.push("the mute was not put back".to_string());
            }
        }
        Err(error) => println!("mute: {error}"),
    }
    let verdict = check_capture(&mut failures);
    println!("{verdict}");
    if verdict.starts_with("MAC_SOUND_FAIL") {
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn check_capture(failures: &mut Vec<String>) -> String {
    let count = session_capture(Play::Own(None));
    if count < 100 {
        failures.push(format!("only {count} packets of the sound"));
    }
    verdict(failures)
}

#[cfg(target_os = "macos")]
fn check_capture(failures: &mut Vec<String>) -> String {
    use queqiao_audio::{MICROPHONE_FEED_UID, mac_default_output, mac_sound_round};
    let seconds = Duration::from_secs(3);
    println!("default output: {}", mac_default_output());
    // (what played, where, whether this process played it, what the stream saw)
    let mut rounds = vec![(
        "this process's tone",
        mac_sound_round(None, true, seconds),
        true,
    )];
    // Another program's sound (afplay, a command-line player) into the default output.
    let wav = std::env::temp_dir().join("queqiao_probe_tone.wav");
    if std::fs::write(&wav, tone_wav(4.0)).is_ok()
        && let Ok(mut player) = std::process::Command::new("/usr/bin/afplay")
            .arg(&wav)
            .spawn()
    {
        let round = mac_sound_round(None, false, seconds);
        let _ = player.kill();
        let _ = player.wait();
        rounds.push(("afplay's tone", round, false));
    }
    if queqiao_audio::virtual_microphone().is_some() {
        rounds.push((
            "this process's tone",
            mac_sound_round(Some(MICROPHONE_FEED_UID), true, seconds),
            true,
        ));
    }
    let mut heard_in: Option<Play> = None;
    let mut reasons = Vec::new();
    let mut not_allowed = true;
    let mut plays = false;
    for (what, round, from_here) in &rounds {
        plays |= round.pulled > 0;
        let diagnosis = match &round.capture {
            Err(error) => {
                not_allowed &= error.contains("permission");
                format!("the capture did not open: {error}")
            }
            Ok(counts) => {
                not_allowed = false;
                println!(
                    "  capture: {} pictures, {} sound buffers, {} frames taken ({} not silent), format {:?}, read through {:?}, last not taken: {:?}, stopped: {:?}, own sound in it: {}",
                    counts.pictures,
                    counts.sounds,
                    counts.frames,
                    counts.loud,
                    counts.format,
                    counts.path,
                    counts.skipped,
                    counts.stopped,
                    counts.includes_own
                );
                if *from_here && round.pulled == 0 {
                    "the output does not play (its device asked for nothing): nothing to capture"
                        .into()
                } else if counts.pictures == 0 && counts.sounds == 0 {
                    "the capture stream gave nothing at all (it did not run)".into()
                } else if counts.sounds == 0 {
                    "the capture stream runs (pictures came) but gave no sound buffers".into()
                } else if counts.frames == 0 {
                    format!(
                        "sound buffers came, none taken: {}",
                        counts.skipped.clone().unwrap_or_default()
                    )
                } else if counts.loud == 0 {
                    "sound came, all of it silence (the tone not in it)".into()
                } else {
                    heard_in.get_or_insert(if *from_here {
                        let output = &round.output;
                        Play::Own((output != "the default output").then(|| output.clone()))
                    } else {
                        Play::Afplay(wav.clone())
                    });
                    "the tone heard".into()
                }
            }
        };
        println!(
            "{what} into {}: the output asked for {} frames; {diagnosis}",
            round.output, round.pulled
        );
        reasons.push(format!("{what} into {}: {diagnosis}", round.output));
    }
    let result = match heard_in {
        Some(play) => {
            // The capture as a session does it, with the tone from where the stream heard it.
            let count = session_capture(play);
            if count < 100 {
                failures.push(format!("only {count} packets of the Mac's sound"));
            }
            verdict(failures)
        }
        None if not_allowed => {
            "MAC_SOUND_SKIP no Screen & System Audio Recording permission for this process".into()
        }
        None if !plays => {
            "MAC_SOUND_SKIP no output here plays (a machine without a working sound device), so there is no sound to capture; install the virtual microphone and run again".into()
        }
        None => {
            failures.extend(reasons);
            verdict(failures)
        }
    };
    let _ = std::fs::remove_file(&wav);
    result
}

/// A WAV file of the test tone: 48 kHz, 16-bit stereo, `seconds` long.
#[cfg(target_os = "macos")]
fn tone_wav(seconds: f32) -> Vec<u8> {
    let frames = (48_000.0 * seconds) as u32;
    let data = frames * 4;
    let mut wav = Vec::with_capacity(44 + data as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    for value in [1u16, 2] {
        wav.extend_from_slice(&value.to_le_bytes());
    }
    for value in [48_000u32, 48_000 * 4] {
        wav.extend_from_slice(&value.to_le_bytes());
    }
    for value in [4u16, 16] {
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    let step = 2.0 * std::f32::consts::PI * queqiao_audio::TEST_TONE_HZ / 48_000.0;
    for frame in 0..frames {
        let value = ((frame as f32 * step).sin() * 0.25 * f32::from(i16::MAX)) as i16;
        wav.extend_from_slice(&value.to_le_bytes());
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav
}

/// Where the test tone plays from during the session's capture.
enum Play {
    /// This process, into an output (None: the default).
    Own(Option<String>),
    /// afplay playing this file (another program).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Afplay(std::path::PathBuf),
}

/// Opus packets a session's capture sends in 3 s while the test tone plays.
fn session_capture(play: Play) -> u64 {
    let (tone, mut player, from) = match &play {
        Play::Own(output) => (
            Some(queqiao_audio::Tone::start(
                output.clone(),
                queqiao_audio::TEST_TONE_HZ,
            )),
            None,
            format!(
                "this process into {}",
                output.as_deref().unwrap_or("the default output")
            ),
        ),
        Play::Afplay(wav) => (
            None,
            std::process::Command::new("/usr/bin/afplay")
                .arg(wav)
                .spawn()
                .ok(),
            "afplay".to_string(),
        ),
    };
    if let Some(Err(error)) = &tone {
        println!("the tone did not start: {error}");
    }
    let packets = Arc::new(Mutex::new(0u64));
    let counted = packets.clone();
    let capture = queqiao_audio::Capture::start(
        None,
        Box::new(move |_packet, _time| {
            if let Ok(mut count) = counted.lock() {
                *count += 1;
            }
        }),
    );
    let until = Instant::now() + Duration::from_secs(4);
    let mut notes = Vec::new();
    while Instant::now() < until {
        notes.extend(capture.notes());
        std::thread::sleep(Duration::from_millis(100));
    }
    notes.extend(capture.notes());
    let stats = capture.stats();
    drop(capture);
    drop(tone);
    if let Some(player) = player.as_mut() {
        let _ = player.kill();
        let _ = player.wait();
    }
    for note in &notes {
        println!("{note}");
    }
    let count = packets.lock().map(|count| *count).unwrap_or(0);
    println!(
        "session capture from \"{}\" (tone from {from}): {count} packets, {} silent frames",
        stats.device, stats.silent
    );
    count
}

fn verdict(failures: &[String]) -> String {
    if failures.is_empty() {
        "MAC_SOUND_PASS".into()
    } else {
        format!("MAC_SOUND_FAIL {}", failures.join("; "))
    }
}
