//! Windows: a viewer's game controllers as a game sees them. Plays two controllers through `Gamepads` (vigem.rs:
//! virtual Xbox 360 controllers on ViGEmBus) and reads them back with XInput, as games read them: each new controller
//! must take an XInput slot of its own, every state sent must come back there exactly (buttons, triggers, sticks at
//! their ends), and a controller gone, or the session ended, must leave its slot. Prints how long a state takes to
//! reach XInput. Read with XInputGetStateEx, which shows the Guide button too. Controllers this PC has already are
//! left alone (their slots are skipped). Needs ViGEmBus; works over SSH too.
//! Usage: gamepad_probe. Last line: GAMEPAD_PASS, GAMEPAD_FAIL <why> or GAMEPAD_SKIP <why>.
//! `gamepad_probe --watch <seconds>`: plays nothing, only watches XInput meanwhile (the agent's side of a session whose
//! viewer runs `--gamepad-test`): every change of a slot printed, then whether queqiao_input::GAMEPAD_TEST's states
//! each showed in order (controller 1's in one slot, controller 2's in another) and both slots were free again at the
//! end. Last line: GAMEPAD_WATCH_PASS or GAMEPAD_WATCH_FAIL <why>.
//! On macOS, creates a controller through the Mac host backend, reads its input and removal through
//! Apple's GameController framework, and leaves controllers already connected to the Mac alone.

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    println!("GAMEPAD_SKIP requires Windows or macOS");
}

#[cfg(target_os = "macos")]
fn main() {
    if let Err(error) = mac_probe::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    println!("GAMEPAD_PASS");
}

#[cfg(target_os = "macos")]
mod mac_probe {
    use objc2::{msg_send, runtime::AnyClass};
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
    use queqiao_core::protocol::{GamepadState, MAX_GAMEPADS, gamepad};
    use queqiao_input::{GameControllers, Gamepads};
    use std::time::{Duration, Instant};

    fn wait_for<T>(
        reader: &mut GameControllers,
        mut reading: impl FnMut(&GameControllers) -> Option<T>,
        description: &str,
    ) -> Result<T, String> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            // SAFETY: this tool runs on the main thread and uses the framework's default mode.
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.025, false);
            reader.look();
            if let Some(value) = reading(reader) {
                return Ok(value);
            }
        }
        Err(format!(
            "GAMEPAD_FAIL GameController did not report {description}"
        ))
    }

    pub fn run() -> Result<(), String> {
        Gamepads::available().map_err(|why| format!("GAMEPAD_SKIP {why}"))?;
        let mut reader =
            GameControllers::load().ok_or("GAMEPAD_SKIP GameController unavailable")?;
        let class = AnyClass::get(c"GCController").ok_or("GAMEPAD_SKIP no GCController")?;
        // SAFETY: a documented class property on all macOS versions supported by the driver.
        unsafe {
            let _: () = msg_send![class, setShouldMonitorBackgroundEvents: true];
        }
        reader.look();
        let free: Vec<_> = (0..MAX_GAMEPADS)
            .filter(|&slot| reader.read(slot).is_none())
            .collect();
        if free.is_empty() {
            return Err("GAMEPAD_SKIP all four controller slots are in use".into());
        }
        let mut output = Gamepads::new();
        output.state(0, &GamepadState::default())?;
        let slot = wait_for(
            &mut reader,
            |r| free.iter().copied().find(|&s| r.read(s).is_some()),
            "connection",
        )?;
        let pressed = GamepadState {
            buttons: gamepad::A | gamepad::DPAD_RIGHT,
            left_y: i16::MAX,
            right_x: i16::MIN,
            right_trigger: u8::MAX,
            ..Default::default()
        };
        output.state(0, &pressed)?;
        wait_for(
            &mut reader,
            |r| {
                let s = r.read(slot)?;
                (s.buttons == pressed.buttons
                    && s.left_y > 30000
                    && s.right_x < -30000
                    && s.right_trigger > 240)
                    .then_some(())
            },
            "A, D-pad right, stick directions and right trigger",
        )?;
        output.state(0, &GamepadState::default())?;
        wait_for(
            &mut reader,
            |r| {
                let s = r.read(slot)?;
                (s.buttons == 0
                    && s.left_y.unsigned_abs() < 1024
                    && s.right_x.unsigned_abs() < 1024
                    && s.right_trigger < 8)
                    .then_some(())
            },
            "release",
        )?;
        output.gone(0);
        wait_for(
            &mut reader,
            |r| r.read(slot).is_none().then_some(()),
            "disconnection",
        )
    }
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--watch") {
        let seconds = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(30);
        match probe::watch(seconds) {
            Ok(()) => println!("GAMEPAD_WATCH_PASS"),
            Err(why) => println!("GAMEPAD_WATCH_FAIL {why}"),
        }
        return;
    }
    match probe::run() {
        Ok(()) => println!("GAMEPAD_PASS"),
        Err(why) => println!("{why}"),
    }
}

#[cfg(windows)]
mod probe {
    use std::time::{Duration, Instant};

    use queqiao_core::protocol::{GamepadState, gamepad};
    use queqiao_input::Gamepads;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::core::{PCSTR, w};

    /// XINPUT_STATE.
    #[repr(C)]
    #[derive(Default)]
    struct XInputState {
        packet: u32,
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        left_x: i16,
        left_y: i16,
        right_x: i16,
        right_y: i16,
    }

    type GetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

    struct XInput(GetState);

    impl XInput {
        fn load() -> Result<XInput, String> {
            let library = unsafe { LoadLibraryW(w!("xinput1_4.dll")) }
                .map_err(|e| format!("GAMEPAD_SKIP no XInput: {}", e.message()))?;
            // XInputGetStateEx (ordinal 100): XInputGetState with the Guide button, which the documented one hides.
            let function = unsafe { GetProcAddress(library, PCSTR(100 as *const u8)) }
                .ok_or("GAMEPAD_SKIP no XInputGetStateEx")?;
            Ok(XInput(unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, GetState>(function)
            }))
        }

        /// Slot `slot`'s state, if a controller is there.
        fn state(&self, slot: u32) -> Option<GamepadState> {
            let mut state = XInputState::default();
            if unsafe { (self.0)(slot, &mut state) } != 0 {
                return None;
            }
            Some(GamepadState {
                buttons: state.buttons,
                left_trigger: state.left_trigger,
                right_trigger: state.right_trigger,
                left_x: state.left_x,
                left_y: state.left_y,
                right_x: state.right_x,
                right_y: state.right_y,
            })
        }

        fn connected(&self) -> Vec<u32> {
            (0..4).filter(|&slot| self.state(slot).is_some()).collect()
        }

        /// The first slot outside `skip` showing `wanted` within `within`, and how long it took.
        fn wait_for(
            &self,
            skip: &[u32],
            wanted: &GamepadState,
            within: Duration,
        ) -> Option<(u32, Duration)> {
            let started = Instant::now();
            while started.elapsed() < within {
                for slot in (0..4).filter(|slot| !skip.contains(slot)) {
                    if self.state(slot).as_ref() == Some(wanted) {
                        return Some((slot, started.elapsed()));
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        }

        fn wait_gone(&self, slot: u32, within: Duration) -> bool {
            let started = Instant::now();
            while started.elapsed() < within {
                if self.state(slot).is_none() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        }
    }

    /// Controller `index` played with `state` until it shows in an XInput slot outside `skip` (at most 40 s: a
    /// controller Windows has not seen before gets its driver set up first). Sent again every 250 ms meanwhile: the
    /// same state, nothing new for the bus, but the worker's errors come back with it.
    fn appear(
        xinput: &XInput,
        pads: &mut Gamepads,
        index: u8,
        state: &GamepadState,
        skip: &[u32],
    ) -> Result<u32, String> {
        let started = Instant::now();
        pads.state(index, state)
            .map_err(|e| format!("GAMEPAD_FAIL state: {e}"))?;
        while started.elapsed() < Duration::from_secs(40) {
            if let Some((slot, _)) = xinput.wait_for(skip, state, Duration::from_millis(250)) {
                println!(
                    "controller {} in XInput slot {slot} after {:.0} ms",
                    index + 1,
                    started.elapsed().as_secs_f64() * 1e3
                );
                return Ok(slot);
            }
            // The same state again: nothing new for the bus, but the worker's errors come with it.
            pads.state(index, state)
                .map_err(|e| format!("GAMEPAD_FAIL state: {e}"))?;
        }
        Err(format!(
            "GAMEPAD_FAIL controller {} did not show in XInput within 40 s; slots: {:?}",
            index + 1,
            (0..4).map(|slot| xinput.state(slot)).collect::<Vec<_>>()
        ))
    }

    /// `--watch`: see the file's comment.
    pub fn watch(seconds: u64) -> Result<(), String> {
        let xinput = XInput::load().map_err(|e| e.replace("GAMEPAD_SKIP ", ""))?;
        let already = xinput.connected();
        println!("watching XInput for {seconds} s; slots in use before: {already:?}");
        let started = Instant::now();
        let mut last: [Option<GamepadState>; 4] = [None; 4];
        let mut seen: [Vec<GamepadState>; 4] = Default::default();
        while started.elapsed() < Duration::from_secs(seconds) {
            for slot in (0..4u32).filter(|slot| !already.contains(slot)) {
                let now = xinput.state(slot);
                let i = slot as usize;
                if now != last[i] {
                    println!(
                        "{:8.3} s slot {slot}: {}",
                        started.elapsed().as_secs_f64(),
                        now.map_or("free".to_string(), |state| format!("{state:?}"))
                    );
                    seen[i].extend(now);
                    last[i] = now;
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Each controller's test states in order, in a slot of its own.
        let mut slots = Vec::new();
        for controller in 0..2u8 {
            let wanted: Vec<GamepadState> = queqiao_input::GAMEPAD_TEST
                .iter()
                .filter(|(index, _)| *index == controller)
                .map(|(_, state)| *state)
                .collect();
            let in_order = |states: &Vec<GamepadState>| {
                let mut rest = states.iter();
                wanted.iter().all(|state| rest.any(|seen| seen == state))
            };
            let slot = (0..4)
                .filter(|slot| !slots.contains(slot))
                .find(|&slot| in_order(&seen[slot]))
                .ok_or_else(|| {
                    format!(
                        "controller {}'s {} states did not all show in one slot, in order",
                        controller + 1,
                        wanted.len()
                    )
                })?;
            println!(
                "controller {}: its {} states showed in order in slot {slot}",
                controller + 1,
                wanted.len()
            );
            slots.push(slot);
        }
        if let Some(slot) = slots.iter().find(|&&slot| last[slot].is_some()) {
            return Err(format!(
                "slot {slot} still taken at the end (its controller went)"
            ));
        }
        println!("both slots free at the end");
        Ok(())
    }

    pub fn run() -> Result<(), String> {
        let xinput = XInput::load()?;
        match Gamepads::available() {
            Ok(most) => println!("available: up to {most}"),
            Err(why) => return Err(format!("GAMEPAD_SKIP {why}")),
        }
        let already = xinput.connected();
        println!("XInput slots in use before: {already:?}");
        if already.len() > 2 {
            return Err("GAMEPAD_SKIP fewer than two XInput slots free".into());
        }
        let first = GamepadState {
            buttons: gamepad::A | gamepad::LEFT_SHOULDER,
            left_trigger: 0,
            right_trigger: 200,
            left_x: 12000,
            left_y: -8000,
            right_x: 0,
            right_y: 32767,
        };
        let mut pads = Gamepads::new();
        let slot = appear(&xinput, &mut pads, 0, &first, &already)?;
        // States one after another: each must arrive exactly, and quickly.
        let states = [
            GamepadState {
                buttons: gamepad::B | gamepad::DPAD_UP | gamepad::START,
                left_trigger: 255,
                right_trigger: 0,
                left_x: -32768,
                left_y: 32767,
                right_x: -32768,
                right_y: -32768,
            },
            GamepadState {
                buttons: gamepad::X
                    | gamepad::Y
                    | gamepad::DPAD_LEFT
                    | gamepad::RIGHT_THUMB
                    | gamepad::BACK,
                left_trigger: 1,
                right_trigger: 128,
                left_x: 1,
                left_y: -1,
                right_x: 32767,
                right_y: 0,
            },
            GamepadState::default(),
        ];
        let mut times = Vec::new();
        for round in 0..30 {
            let state = &states[round % states.len()];
            let sent = Instant::now();
            pads.state(0, state)
                .map_err(|e| format!("GAMEPAD_FAIL state: {e}"))?;
            let others: Vec<u32> = (0..4).filter(|&other| other != slot).collect();
            xinput
                .wait_for(&others, state, Duration::from_secs(2))
                .ok_or_else(|| {
                    format!(
                        "GAMEPAD_FAIL state {round} did not arrive: XInput shows {:?}",
                        xinput.state(slot)
                    )
                })?;
            times.push(sent.elapsed());
        }
        times.sort();
        println!(
            "30 states arrived exactly; to XInput: median {:.2} ms, slowest {:.2} ms",
            times[times.len() / 2].as_secs_f64() * 1e3,
            times[times.len() - 1].as_secs_f64() * 1e3
        );
        // A second controller takes a slot of its own.
        let second = GamepadState {
            buttons: gamepad::GUIDE | gamepad::RIGHT_SHOULDER,
            left_trigger: 77,
            right_trigger: 33,
            left_x: -5,
            left_y: 5,
            right_x: 100,
            right_y: -100,
        };
        let mut taken = already.clone();
        taken.push(slot);
        let other = appear(&xinput, &mut pads, 1, &second, &taken)?;
        if xinput.state(slot).as_ref() != Some(&states[2]) {
            return Err("GAMEPAD_FAIL controller 1 changed when controller 2 came".into());
        }
        // Controller 1 goes: its slot is free, controller 2 stays.
        pads.gone(0);
        if !xinput.wait_gone(slot, Duration::from_secs(5)) {
            return Err(format!(
                "GAMEPAD_FAIL slot {slot} still taken 5 s after controller 1 went"
            ));
        }
        if xinput.state(other).as_ref() != Some(&second) {
            return Err("GAMEPAD_FAIL controller 2 changed when controller 1 went".into());
        }
        println!("controller 1 gone: slot {slot} free, controller 2 unchanged");
        // Back again: a new controller.
        let mut taken = already.clone();
        taken.push(other);
        let again = appear(&xinput, &mut pads, 0, &first, &taken)?;
        // The session ends: both go.
        drop(pads);
        for gone in [again, other] {
            if !xinput.wait_gone(gone, Duration::from_secs(5)) {
                return Err(format!(
                    "GAMEPAD_FAIL slot {gone} still taken 5 s after the end"
                ));
            }
        }
        println!("session ended: slots {again} and {other} free");
        if xinput.connected() != already {
            return Err(format!(
                "GAMEPAD_FAIL slots in use after: {:?}, before: {already:?}",
                xinput.connected()
            ));
        }
        Ok(())
    }
}
