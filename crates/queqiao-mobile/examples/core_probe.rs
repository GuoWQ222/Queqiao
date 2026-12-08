//! The mobile core as the apps use it, on a desktop (scripts/run_mobile_core_probe.sh): logs in, waits for the device
//! in the list, connects, counts frames and sound packets, sends a click and typing, leaves the screen for a moment
//! (the app paused) and comes back, disconnects. With QQ_PROBE_SEND, QQ_PROBE_FETCH and QQ_PROBE_RECEIVED set, it also
//! sends a file as the Android app does (an open descriptor, under a name of its own), lists the PC's folder holding
//! QQ_PROBE_FETCH and fetches that file into QQ_PROBE_RECEIVED (the script compares both copies). With QQ_PROBE_VIDEO
//! it writes the pictures as they came into that file. With QQ_PROBE_DROP=<file>, once the device is listed it writes
//! "ready" there and waits while the script starts the server again (its connections end, as Android ends an app's in
//! the background): the core must log in again by itself and list the device again, then the session goes on as
//! always. With QQ_PROBE_RELAY, once pictures come it turns "always through a relay server" on as the app's Network
//! page does (2026-12-02: on phones the picture froze and the path stayed direct): the path must become relayed and
//! pictures go on through it. With QQ_PROBE_TOUCH, where that PC takes touch (its input kinds say so), the input is
//! followed by fingers as a phone's "Screen touch" sends them: two moved down together (a scroll), two spread (a
//! pinch), two turned (a rotation), each around the screen's middle. The events it got are printed as they come. With
//! QQ_PROBE_LOCK non-empty (never on CI: nobody there unlocks it), that PC is locked after the pause ("lock now"), then
//! three letters are typed at its lock screen and taken back with Backspace, never Return: the frame each step came
//! at is printed, for a test to look at the pictures after it (the lock screen, then its password field's dots).
//! With QQ_PROBE_MIC, the phone's microphone is turned on with the input: a 1 kHz tone (the agent's --mic-check listens
//! for it on its virtual microphone) is recorded in 10 ms steps on the clock while the core's "microphone" event says
//! to record (a program there records from it); it must have recorded.
//! With QQ_PROBE_LEFT (scripts/run_session_end_probe.sh), the probe's run before was killed during its session: that PC
//! must still list this device as its controller, and the probe ends that session first (as the Android app does when
//! it starts again), then connects as always.
//! Usage: core_probe <folder> <server> <pin> <user> <password> <device name, or help:<help ID>:<code>> [seconds, default 10]
//! Prints CORE_PROBE_PASS frames=N keyframes=K audio=A or CORE_PROBE_FAIL <why>.

use queqiao_core::protocol::VideoCodec;
use queqiao_mobile::Core;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 7 {
        println!(
            "usage: core_probe <folder> <server> <pin> <user> <password> <device name> [seconds]"
        );
        return;
    }
    let seconds: u64 = args.get(7).and_then(|s| s.parse().ok()).unwrap_or(10);
    let core = Core::start(&args[1], "core probe");
    // Files both ways (the script compares the copies): sent by descriptor, fetched after listing its folder.
    let send_path = std::env::var("QQ_PROBE_SEND").ok();
    let fetch_path = std::env::var("QQ_PROBE_FETCH").ok();
    if let Ok(received) = std::env::var("QQ_PROBE_RECEIVED") {
        core.command(&json!({ "files_folder": received }).to_string());
    }
    let events = |core: &Core, until: Instant, done: &mut dyn FnMut(&Value) -> bool| -> bool {
        while Instant::now() < until {
            if let Some(event) = core.next_event(Duration::from_millis(100)) {
                println!("event: {event}");
                if let Ok(value) = serde_json::from_str::<Value>(&event)
                    && done(&value)
                {
                    return true;
                }
            }
        }
        false
    };
    core.command(&json!({"login": {"server": args[2], "pin": args[3], "user": args[4], "password": args[5]}}).to_string());
    // "help:<help ID>:<code>" instead of a device name: helping another account's PC with its help ID and code.
    let help = args[6].strip_prefix("help:").map(|rest| {
        let (id, code) = rest.split_once(':').unwrap_or((rest, ""));
        (id.to_string(), code.to_string())
    });
    let mut device_id = String::new();
    let mut controller = String::new();
    let listed = help.is_some()
        || events(
            &core,
            Instant::now() + Duration::from_secs(20),
            &mut |value| {
                if let Some(Value::Array(list)) = value.get("devices") {
                    for device in list {
                        if device["name"] == args[6] && device["online"] == true {
                            device_id = device["id"].as_str().unwrap_or("").to_string();
                            controller = device["controlled_by"].as_str().unwrap_or("").to_string();
                            return true;
                        }
                    }
                }
                false
            },
        );
    if !listed {
        println!("CORE_PROBE_FAIL the device was not listed online");
        return;
    }
    // The account's connection ended while the app was idle (2026-12-02: "not logged in" until the app was started
    // again): logged in again by itself, the device listed again, before the session.
    if let Ok(marker) = std::env::var("QQ_PROBE_DROP")
        && help.is_none()
    {
        let _ = std::fs::write(&marker, "ready");
        let (mut lost, mut again) = (false, false);
        let back = events(
            &core,
            Instant::now() + Duration::from_secs(45),
            &mut |value| {
                if value
                    .get("error")
                    .is_some_and(|error| error["what"] == "server")
                {
                    lost = true;
                }
                if lost && value.get("logged_in").is_some() {
                    again = true;
                }
                if again && let Some(Value::Array(list)) = value.get("devices") {
                    for device in list {
                        if device["name"] == args[6] && device["online"] == true {
                            device_id = device["id"].as_str().unwrap_or("").to_string();
                            return true;
                        }
                    }
                }
                false
            },
        );
        if !back {
            println!(
                "CORE_PROBE_FAIL not logged in again after the connection ended (lost: {lost}, logged in again: {again})"
            );
            return;
        }
        println!(
            "probe: logged in again by itself after the connection ended, the device listed again"
        );
    }
    // QQ_PROBE_LEFT: the probe's run before was killed during its session (as a phone's app swiped away is on MIUI,
    // 2026-12-07): that PC must still say this device controls it, and the session is ended from here as the Android app
    // ends it when it starts again (end_control); then the session as always.
    if std::env::var_os("QQ_PROBE_LEFT").is_some() && help.is_none() {
        if controller != "core probe" {
            println!(
                "CORE_PROBE_FAIL that PC does not show the session left behind (controlled by \"{controller}\")"
            );
            return;
        }
        let asked = Instant::now();
        core.command(&json!({ "end_control": device_id }).to_string());
        let ended = events(
            &core,
            Instant::now() + Duration::from_secs(20),
            &mut |value| {
                value
                    .get("devices")
                    .and_then(Value::as_array)
                    .and_then(|list| {
                        list.iter()
                            .find(|device| device["id"] == device_id.as_str())
                    })
                    .is_some_and(|device| device["controlled_by"] == "")
            },
        );
        if !ended {
            println!("CORE_PROBE_FAIL the session left behind was not ended within 20 s");
            return;
        }
        println!(
            "probe: the session left behind ended {} ms after asking",
            asked.elapsed().as_millis()
        );
    }
    match &help {
        Some((id, code)) => {
            core.command(&json!({"help": {"id": id, "code": code}}).to_string());
        }
        None => {
            core.command(&json!({"connect": {"device": device_id}}).to_string());
        }
    }
    let mut figures = 0;
    let started = Instant::now();
    let (mut frames, mut keyframes, mut audio, mut bytes) = (0u64, 0u64, 0u64, 0usize);
    let mut sent_input = false;
    // The app leaving the phone's screen halfway (not when helping): paused for PAUSE, then back; a keyframe must come
    // within KEYFRAME_AFTER_RESUME of coming back (the agent's report says it paused: the script checks).
    const PAUSE: Duration = Duration::from_millis(2500);
    const KEYFRAME_AFTER_RESUME: Duration = Duration::from_secs(2);
    let (mut paused_at, mut resumed_at, mut keyframe_after_resume) =
        (None::<Instant>, None::<Instant>, None);
    let mut frames_while_paused = 0u64;
    let files_test = !args[6].starts_with("help:") && send_path.is_some() && fetch_path.is_some();
    // QQ_PROBE_VIDEO: the pictures as they came (H.264 or H.265, Annex B), for a test to decode one into an image.
    let mut video =
        std::env::var_os("QQ_PROBE_VIDEO").and_then(|path| std::fs::File::create(path).ok());
    let (mut files_started, mut listed, mut files_done) = (false, false, false);
    let mut last_transfers = Value::Null;
    // QQ_PROBE_RELAY: "always through a relay server" turned on during the session; when the relayed path came, and the
    // pictures after it.
    let relay_test = std::env::var_os("QQ_PROBE_RELAY").is_some() && help.is_none();
    let (mut relay_at, mut relayed_after, mut relay_now) =
        (None::<Instant>, None::<Duration>, None::<bool>);
    let mut frames_relayed = 0u64;
    // QQ_PROBE_TOUCH: the fingers' steps (when after the start, the fingers then), sent from TOUCH_AFTER after the
    // input where that PC takes touch.
    const TOUCH_AFTER: Duration = Duration::from_millis(1500);
    let touch_test = std::env::var_os("QQ_PROBE_TOUCH").is_some() && help.is_none();
    let (mut touch_taken, mut touch_from, mut touch_step) = (false, None::<Instant>, 0usize);
    let touch_steps = touch_plan();
    // QQ_PROBE_LOCK: when "lock now" was sent (3 s after the pause ended), its steps done, the frames after it.
    const TYPE_AT_LOCK: Duration = Duration::from_secs(5);
    const CLEAR_AT_LOCK: Duration = Duration::from_secs(9);
    let lock_test = std::env::var("QQ_PROBE_LOCK").is_ok_and(|v| !v.is_empty()) && help.is_none();
    // QQ_PROBE_MIC: the microphone asked for (when), recording (since when, the samples recorded), what that PC said.
    let mic_test = std::env::var_os("QQ_PROBE_MIC").is_some() && help.is_none();
    let (mut mic_asked, mut mic_from, mut mic_samples) = (None::<Instant>, None::<Instant>, 0u64);
    // The samples recorded since recording last began.
    let mut mic_run = 0u64;
    let (mut mic_first_after, mut mic_last_event) = (None::<Duration>, Value::Null);
    let (mut lock_at, mut lock_step, mut frames_after_lock) = (None::<Instant>, 0u8, 0u64);
    while started.elapsed() < Duration::from_secs(seconds) {
        if files_test && sent_input && !files_started {
            files_started = true;
            start_files(&core, send_path.as_deref(), fetch_path.as_deref());
        }
        if help.is_none()
            && sent_input
            && paused_at.is_none()
            && started.elapsed() >= Duration::from_secs(seconds / 2)
        {
            core.command(&json!({"pause": {"paused": true, "sound": true}}).to_string());
            paused_at = Some(Instant::now());
        }
        if let (Some(at), None) = (paused_at, resumed_at)
            && at.elapsed() >= PAUSE
        {
            core.command(&json!({"pause": {"paused": false, "sound": true}}).to_string());
            resumed_at = Some(Instant::now());
        }
        if lock_test
            && lock_at.is_none()
            && resumed_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(3))
        {
            core.command(&json!({"command": "lock"}).to_string());
            println!("probe: lock now sent at frame {frames}");
            lock_at = Some(Instant::now());
        }
        if let Some(at) = lock_at {
            // A, B and C (scancodes), then three Backspaces: what the password field shows, then takes back.
            let step = match lock_step {
                0 if at.elapsed() >= TYPE_AT_LOCK => Some(([0x1e, 0x30, 0x2e], "typed A, B and C")),
                1 if at.elapsed() >= CLEAR_AT_LOCK => {
                    Some(([0x0e, 0x0e, 0x0e], "took them back with Backspace"))
                }
                _ => None,
            };
            if let Some((scancodes, what)) = step {
                for scancode in scancodes {
                    for down in [true, false] {
                        core.command(
                            &json!({"key": {"scancode": scancode, "extended": false, "down": down}})
                                .to_string(),
                        );
                    }
                }
                println!("probe: at the lock screen: {what} at frame {frames}");
                lock_step += 1;
            }
        }
        if relay_test && sent_input && relay_at.is_none() && frames > 20 {
            println!("probe: always through a relay server: on");
            core.command(&json!({"relay": {"always": true, "server": ""}}).to_string());
            relay_at = Some(Instant::now());
        }
        while let Some(event) = core.next_event(Duration::ZERO) {
            println!("event: {event}");
            if event.contains("\"stats\"")
                && event.contains("\"rtt_ms\":")
                && !event.contains("\"rtt_ms\":null")
            {
                figures += 1;
            }
            if event.contains("\"error\"") && help.is_some() {
                println!("CORE_PROBE_FAIL help: {event}");
                return;
            }
            if event.contains("\"failed\"") && !event.contains("\"transfers\"") {
                println!("CORE_PROBE_FAIL the session failed");
                return;
            }
            let value: Value = serde_json::from_str(&event).unwrap_or(Value::Null);
            if let Some(microphone) = value.get("microphone") {
                if microphone["record"] == true && mic_from.is_none() {
                    mic_from = Some(Instant::now());
                    mic_run = 0;
                    if let Some(asked) = mic_asked {
                        mic_first_after.get_or_insert(asked.elapsed());
                    }
                } else if microphone["record"] != true {
                    mic_from = None;
                }
                mic_last_event = microphone.clone();
            }
            if value["input_kinds"]["touch"] == true {
                touch_taken = true;
            }
            if let Some(choice) = value.get("relay_choice") {
                relay_now = Some(choice["now"] == true);
            }
            if let Some(at) = relay_at
                && relayed_after.is_none()
                && value["session"]["state"] == "path"
                && value["session"]["relayed"] == true
            {
                relayed_after = Some(at.elapsed());
            }
            if let Some(problem) = value.get("files_problem") {
                println!("CORE_PROBE_FAIL files: {problem}");
                return;
            }
            // The PC's folder listed: the file to fetch is in it, then fetched.
            if let (Some(listing), Some(path)) = (value.get("listing"), fetch_path.as_deref())
                && !listed
            {
                let name = std::path::Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let found = listing["entries"]
                    .as_array()
                    .is_some_and(|entries| entries.iter().any(|e| e["name"] == name.as_str()));
                if !found {
                    println!("CORE_PROBE_FAIL files: {name} not in the listing {listing}");
                    return;
                }
                listed = true;
                core.command(&json!({"fetch": {"paths": [path]}}).to_string());
            }
            if let Some(jobs) = value.get("transfers").and_then(Value::as_array)
                && !jobs.is_empty()
            {
                files_done = jobs.len() == 2 && jobs.iter().all(|job| job["state"] == "done");
                last_transfers = Value::Array(jobs.clone());
            }
        }
        if let Some(frame) = core.next_frame(Duration::from_millis(20)) {
            frames += 1;
            if lock_at.is_some() {
                frames_after_lock += 1;
            }
            if relayed_after.is_some() {
                frames_relayed += 1;
            }
            bytes += frame.data.len();
            if let Some(file) = video.as_mut() {
                let _ = std::io::Write::write_all(file, &frame.data);
            }
            if keyframe(frame.codec, &frame.data) {
                keyframes += 1;
                if let Some(at) = resumed_at
                    && keyframe_after_resume.is_none()
                {
                    keyframe_after_resume = Some(at.elapsed());
                }
            }
            if paused_at.is_some_and(|at| at.elapsed() > Duration::from_millis(300))
                && resumed_at.is_none()
            {
                frames_while_paused += 1;
            }
        }
        while core.next_audio(Duration::ZERO).is_some() {
            audio += 1;
        }
        // The phone's microphone: the tone's samples due on the clock since recording began, 10 ms at a time.
        if let Some(from) = mic_from {
            let due = from.elapsed().as_micros() as u64 * 48 / 1000;
            while mic_run + 480 <= due {
                let tone: Vec<f32> = (mic_run..mic_run + 480)
                    .map(|i| {
                        0.3 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin()
                    })
                    .collect();
                if !core.microphone_pcm(&tone, 48_000) {
                    break;
                }
                mic_run += 480;
                mic_samples += 480;
            }
        }
        if frames > 10 && !sent_input {
            sent_input = true;
            for command in [
                json!({"move": {"x": 0.5, "y": 0.5}}),
                json!({"button": {"button": "left", "down": true}}),
                json!({"button": {"button": "left", "down": false}}),
                json!({"wheel": {"delta": -120}}),
                json!({"key": {"scancode": 0x10, "extended": false, "down": true}}),
                json!({"key": {"scancode": 0x10, "extended": false, "down": false}}),
                json!({"text": "typed 中文 é\n"}),
            ] {
                core.command(&command.to_string());
            }
            if touch_test {
                touch_from = Some(Instant::now() + TOUCH_AFTER);
            }
            if mic_test {
                println!("probe: the phone's microphone on");
                core.command(&json!({ "microphone": true }).to_string());
                mic_asked = Some(Instant::now());
            }
        }
        if touch_taken && let Some(from) = touch_from {
            while let Some((after, fingers)) = touch_steps.get(touch_step)
                && Instant::now() >= from + *after
            {
                if touch_step == 0 {
                    println!("probe: fingers on that PC's screen");
                }
                core.command(&json!({"touch": {"points": fingers}}).to_string());
                touch_step += 1;
            }
        }
    }
    core.command(&json!({"disconnect": {}}).to_string());
    events(
        &core,
        Instant::now() + Duration::from_secs(5),
        &mut |value| value.get("session").and_then(|s| s.get("state")) == Some(&json!("ended")),
    );
    println!(
        "{frames} frames ({:.2} MB), {keyframes} keyframes, {audio} sound packets",
        bytes as f64 / 1e6
    );
    if figures == 0 {
        println!("CORE_PROBE_FAIL no figures with a round trip came");
        return;
    }
    println!("{figures} seconds of figures with a round trip");
    if lock_test {
        match lock_at {
            Some(_) => println!(
                "probe: lock test: {frames_after_lock} frames after lock now, {lock_step} of 2 steps at the lock screen"
            ),
            None => println!("probe: lock test: lock now was not sent (no pause came)"),
        }
    }
    if files_test {
        if !files_done {
            println!("CORE_PROBE_FAIL files: not both done: {last_transfers}");
            return;
        }
        let summary: Vec<String> = last_transfers
            .as_array()
            .into_iter()
            .flatten()
            .map(|job| {
                let way = if job["sending"] == true {
                    "sent"
                } else {
                    "fetched"
                };
                format!("{way} {} ({} bytes)", job["name"], job["bytes_done"])
            })
            .collect();
        println!("files: {}", summary.join(", "));
    }
    if resumed_at.is_some() {
        println!(
            "paused {} ms: {frames_while_paused} frames meanwhile, a keyframe {} after coming back",
            PAUSE.as_millis(),
            keyframe_after_resume.map_or("never".to_string(), |d| format!("{} ms", d.as_millis()))
        );
        if frames_while_paused > 0 {
            println!("CORE_PROBE_FAIL {frames_while_paused} frames came while paused");
            return;
        }
        if !keyframe_after_resume.is_some_and(|d| d <= KEYFRAME_AFTER_RESUME) {
            println!(
                "CORE_PROBE_FAIL no keyframe within {} ms of coming back",
                KEYFRAME_AFTER_RESUME.as_millis()
            );
            return;
        }
    }
    if relay_test {
        println!(
            "relay switch: said to reach this session {}, the path relayed {}, {frames_relayed} frames through the relay",
            relay_now.map_or("never".to_string(), |now| now.to_string()),
            relayed_after.map_or("never".to_string(), |d| format!(
                "after {} ms",
                d.as_millis()
            ))
        );
        if relay_at.is_none() || relayed_after.is_none() || frames_relayed < 30 {
            println!("CORE_PROBE_FAIL relay switch");
            return;
        }
    }
    if mic_test {
        println!(
            "microphone: recorded {} ms, from {} after it was asked; that PC said {mic_last_event}",
            mic_samples / 48,
            mic_first_after.map_or("never".to_string(), |d| format!("{} ms", d.as_millis()))
        );
        if mic_samples < 48 * 2000 {
            println!("CORE_PROBE_FAIL microphone: less than 2 s recorded");
            return;
        }
    }
    if frames >= 30 && keyframes >= 1 {
        println!("CORE_PROBE_PASS frames={frames} keyframes={keyframes} audio={audio}");
    } else {
        println!("CORE_PROBE_FAIL frames={frames} keyframes={keyframes}");
    }
}

/// Sends `send` as the Android app does (an open descriptor the core takes, under a name of its own) and lists the
/// PC's folder holding `fetch` (fetched when the listing comes).
fn start_files(core: &Core, send: Option<&str>, fetch: Option<&str>) {
    // Elsewhere (a Windows build of the probe) a file is not handed over as a descriptor: not sent.
    #[cfg(not(unix))]
    if let Some(path) = send {
        println!("files: {path} not sent (descriptors are the Android app's way, Unix only)");
    }
    #[cfg(unix)]
    if let Some(path) = send {
        use std::os::fd::IntoRawFd;
        match std::fs::File::open(path) {
            Ok(file) => {
                let fd = file.into_raw_fd();
                core.command(
                    &json!({"send_files": {"files": [{"fd": fd, "name": "phone_upload.bin"}], "folder": ""}})
                        .to_string(),
                );
            }
            Err(error) => println!("CORE_PROBE_FAIL files: {path}: {error}"),
        }
    }
    if let Some(folder) = fetch.and_then(|path| std::path::Path::new(path).parent()) {
        core.command(&json!({ "list_folder": folder.to_string_lossy() }).to_string());
    }
}

/// Whether an Annex B frame holds an IDR slice (H.264 type 5, H.265 types 16-21) or parameter sets.
/// QQ_PROBE_TOUCH's fingers, each step when (after the first) and the fingers then ([id, x, y], 0..1 across the
/// screen): two moved down together, two spread, two turned by 40 degrees (on a 16:9 screen), lifted between them.
fn touch_plan() -> Vec<(Duration, Value)> {
    let mut steps = Vec::new();
    let mut step = |ms: u64, fingers: Value| steps.push((Duration::from_millis(ms), fingers));
    for i in 0..=10u32 {
        let y = 0.40 + 0.02 * f64::from(i);
        step(30 * u64::from(i), json!([[0, 0.45, y], [1, 0.55, y]]));
    }
    step(360, json!([]));
    for i in 0..=10u32 {
        let half = 0.05 + 0.01 * f64::from(i);
        step(
            600 + 30 * u64::from(i),
            json!([[2, 0.5 - half, 0.5], [3, 0.5 + half, 0.5]]),
        );
    }
    step(960, json!([]));
    for i in 0..=10u32 {
        let (sin, cos) = (4.0 * f64::from(i)).to_radians().sin_cos();
        // The second finger up and the first down: counterclockwise as seen.
        let (dx, dy) = (0.1 * cos, 0.1 * sin * 16.0 / 9.0);
        step(
            1200 + 30 * u64::from(i),
            json!([[4, 0.5 - dx, 0.5 + dy], [5, 0.5 + dx, 0.5 - dy]]),
        );
    }
    step(1560, json!([]));
    steps
}

fn keyframe(codec: VideoCodec, data: &[u8]) -> bool {
    // By the frame's own codec: an H.264 slice's header byte (0x41, VideoToolbox's ordinary frames) reads as an H.265
    // parameter set (type 32), so one test for both counted every frame of a Mac's stream as a keyframe.
    data.windows(4).any(|w| {
        w[0] == 0 && w[1] == 0 && w[2] == 1 && {
            let h264 = w[3] & 0x1F;
            let h265 = (w[3] >> 1) & 0x3F;
            match codec {
                VideoCodec::H264 => h264 == 5 || h264 == 7,
                VideoCodec::H265 => (16..=21).contains(&h265) || h265 == 32,
                // A sequence header OBU (type 1) opens an AV1 keyframe.
                VideoCodec::Av1 => false,
            }
        }
    }) || (codec == VideoCodec::Av1 && data.first().is_some_and(|byte| (byte >> 3) & 0x0F == 1))
}
