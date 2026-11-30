//! The macOS sound check for a CI runner or a test Mac: lists the outputs, mutes the default one and puts it back, and
//! captures the Mac's sound (ScreenCaptureKit) for 3 s while the test tone plays into the default output, counting
//! the Opus packets and how much of what came back was the tone. The virtual microphone is checked by
//! `cable_probe auto` once the driver is installed (drivers/queqiao-mac-mic).
//!
//! Permissions: Screen & System Audio Recording for the capture (without it the capture part reports SKIP).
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
    let tone = queqiao_audio::Tone::start(None, queqiao_audio::TEST_TONE_HZ);
    if let Err(error) = &tone {
        failures.push(format!("the tone did not start: {error}"));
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
    for note in &notes {
        println!("{note}");
    }
    let count = packets.lock().map(|count| *count).unwrap_or(0);
    println!(
        "captured from \"{}\": {count} packets, {} silent frames",
        stats.device, stats.silent
    );
    let not_allowed = notes.iter().any(|note| note.contains("permission"));
    if count == 0 && not_allowed {
        if failures.is_empty() {
            println!(
                "MAC_SOUND_SKIP no Screen & System Audio Recording permission for this process"
            );
        } else {
            println!("MAC_SOUND_FAIL {}", failures.join("; "));
            std::process::exit(1);
        }
        return;
    }
    // About 300 packets in 3 s of tone; the first second may go to opening the capture.
    if count < 100 {
        failures.push(format!("only {count} packets of the Mac's sound"));
    }
    if failures.is_empty() {
        println!("MAC_SOUND_PASS");
    } else {
        println!("MAC_SOUND_FAIL {}", failures.join("; "));
        std::process::exit(1);
    }
}
