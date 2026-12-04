//! Windows: a viewer's game controllers as a game sees them. Plays two controllers through `Gamepads` (vigem.rs:
//! virtual Xbox 360 controllers on ViGEmBus) and reads them back with XInput, as games read them: each new controller
//! must take an XInput slot of its own, every state sent must come back there exactly (buttons, triggers, sticks at
//! their ends), and a controller gone, or the session ended, must leave its slot. Prints how long a state takes to
//! reach XInput. Read with XInputGetStateEx, which shows the Guide button too. Controllers this PC has already are
//! left alone (their slots are skipped). Needs ViGEmBus; works over SSH too.
//! Usage: gamepad_probe. Last line: GAMEPAD_PASS, GAMEPAD_FAIL <why> or GAMEPAD_SKIP <why>.

#[cfg(not(windows))]
fn main() {
    println!("GAMEPAD_SKIP Windows only");
}

#[cfg(windows)]
fn main() {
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
