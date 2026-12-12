//! This PC's game controllers played on that PC (the user's request, 2026-12-05: a controller attached to one Windows PC
//! plays on the other). Read about 250 times a second on a thread of their own (Windows: XInput; macOS: the
//! GameController framework, queqiao_input's gamecontroller.rs, read as XInput's), each change sent as
//! `Message::Gamepad` (the agent makes a virtual Xbox controller for each: queqiao_input's vigem.rs), a controller
//! unplugged as `Message::GamepadGone`. Only while a window of this viewer is in front: when another is, every
//! controller goes back to rest on that PC; back in front, each one goes on once it is at rest here (a button held while
//! switching windows would otherwise press on that PC). Up to as many as the agent takes (`Message::InputKinds`).
//! Linux has none yet: there [`PadThread::start`] gives none.

use queqiao_core::protocol::{GamepadState, MAX_GAMEPADS, Message};

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
const SLOTS: usize = MAX_GAMEPADS as usize;

/// XInput's own dead zones (XINPUT_GAMEPAD_LEFT_THUMB_DEADZONE and so on): within them a controller is at rest.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
const LEFT_STICK_REST: i32 = 7849;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
const RIGHT_STICK_REST: i32 = 8689;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
const TRIGGER_REST: u8 = 30;

/// No button down, the triggers and sticks within XInput's dead zones.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn at_rest(state: &GamepadState) -> bool {
    let within =
        |x: i16, y: i16, zone: i32| i32::from(x).abs() <= zone && i32::from(y).abs() <= zone;
    state.buttons == 0
        && state.left_trigger <= TRIGGER_REST
        && state.right_trigger <= TRIGGER_REST
        && within(state.left_x, state.left_y, LEFT_STICK_REST)
        && within(state.right_x, state.right_y, RIGHT_STICK_REST)
}

/// Which controller states go to that PC (no I/O: [`PadThread`] reads and sends).
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
#[derive(Default)]
pub(crate) struct Forwarder {
    /// What that PC's controller in each slot was last told (None: it has none there).
    sent: [Option<GamepadState>; SLOTS],
    /// Each slot's moves go on (false: waiting for the controller to be at rest, after the viewer was not in front).
    live: [bool; SLOTS],
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
impl Forwarder {
    /// The messages for this reading of the slots (None: no controller), with a window of the viewer `in_front` or
    /// not, for an agent that takes `limit` controllers.
    pub(crate) fn step(
        &mut self,
        readings: &[Option<GamepadState>; SLOTS],
        in_front: bool,
        limit: u8,
    ) -> Vec<Message> {
        let mut out = Vec::new();
        for (slot, reading) in readings
            .iter()
            .enumerate()
            .take(usize::from(limit).min(SLOTS))
        {
            let index = slot as u8;
            let Some(state) = reading else {
                self.live[slot] = false;
                if self.sent[slot].take().is_some() {
                    out.push(Message::GamepadGone(index));
                }
                continue;
            };
            if !in_front {
                self.live[slot] = false;
                // Let go on that PC: nothing stays pressed while the person is elsewhere.
                if self.sent[slot].is_some_and(|sent| sent != GamepadState::default()) {
                    self.sent[slot] = Some(GamepadState::default());
                    out.push(Message::Gamepad {
                        index,
                        state: GamepadState::default(),
                    });
                }
                continue;
            }
            if !self.live[slot] {
                if !at_rest(state) {
                    continue;
                }
                self.live[slot] = true;
            }
            if self.sent[slot] != Some(*state) {
                self.sent[slot] = Some(*state);
                out.push(Message::Gamepad {
                    index,
                    state: *state,
                });
            }
        }
        out
    }
}

/// This PC's controllers in their slots, as XInput's state.
#[cfg(windows)]
struct Controllers(queqiao_input::XInputPads);

#[cfg(windows)]
impl Controllers {
    fn load() -> Option<Controllers> {
        queqiao_input::XInputPads::load().map(Controllers)
    }

    /// Reads the slots below `limit`: those with a controller every time, the empty ones only when `look` (asking one
    /// takes a while).
    fn read(&mut self, readings: &mut [Option<GamepadState>; SLOTS], limit: u8, look: bool) {
        for (slot, reading) in readings.iter_mut().enumerate().take(usize::from(limit)) {
            if reading.is_some() || look {
                *reading = self.0.read(slot as u8);
            }
        }
    }
}

/// This Mac's controllers in their slots, as XInput's state (the framework's objects stay on the thread that made them).
#[cfg(target_os = "macos")]
struct Controllers(queqiao_input::GameControllers);

#[cfg(target_os = "macos")]
impl Controllers {
    fn load() -> Option<Controllers> {
        queqiao_input::GameControllers::load().map(Controllers)
    }

    /// Reads the slots below `limit`, after finding the controllers connected and gone since when `look`.
    fn read(&mut self, readings: &mut [Option<GamepadState>; SLOTS], limit: u8, look: bool) {
        if look {
            self.0.look();
        }
        for (slot, reading) in readings.iter_mut().enumerate().take(usize::from(limit)) {
            *reading = self.0.read(slot as u8);
        }
    }
}

/// The thread that reads this PC's controllers and sends them.
pub(crate) struct PadThread {
    #[cfg(any(windows, target_os = "macos"))]
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(windows, target_os = "macos"))]
    handle: Option<std::thread::JoinHandle<u32>>,
}

impl PadThread {
    /// Starts reading for an agent that takes `limit` controllers, sending through `sender`; None where this PC cannot
    /// read its controllers (no XInput, or Linux).
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn start(sender: queqiao_transport::TrackSender, limit: u8) -> Option<PadThread> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        const READ_EVERY: Duration = Duration::from_millis(4);
        /// New controllers are looked for this seldom (Windows: asking an empty slot takes a while).
        const LOOK_FOR_NEW: Duration = Duration::from_secs(1);

        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let limit = limit.min(MAX_GAMEPADS);
        // The controllers are loaded on the thread (macOS: its objects are its own); it says whether they could be.
        let (loaded, has_loaded) = std::sync::mpsc::sync_channel(1);
        let handle = std::thread::Builder::new()
            .name("game controllers".into())
            .spawn(move || {
                let Some(mut pads) = Controllers::load() else {
                    let _ = loaded.send(false);
                    return 0;
                };
                let _ = loaded.send(true);
                let mut forwarder = Forwarder::default();
                let mut readings: [Option<GamepadState>; SLOTS] = [None; SLOTS];
                let mut next_look = Instant::now();
                let mut sent = 0u32;
                while !stopped.load(Ordering::Relaxed) {
                    let look = Instant::now() >= next_look;
                    if look {
                        next_look = Instant::now() + LOOK_FOR_NEW;
                    }
                    pads.read(&mut readings, limit, look);
                    let in_front = queqiao_input::foreground_is_ours();
                    for message in forwarder.step(&readings, in_front, limit) {
                        sender.send_data(message.encode());
                        sent += 1;
                    }
                    std::thread::sleep(READ_EVERY);
                }
                // A live session can stop forwarding without disconnecting (viewing mode).
                for message in forwarder.step(&[None; SLOTS], false, limit) {
                    sender.send_data(message.encode());
                    sent += 1;
                }
                sent
            })
            .ok()?;
        if !has_loaded.recv().unwrap_or(false) {
            let _ = handle.join();
            return None;
        }
        Some(PadThread {
            stop,
            handle: Some(handle),
        })
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub(crate) fn start(_sender: queqiao_transport::TrackSender, _limit: u8) -> Option<PadThread> {
        None
    }

    /// Stops reading: how many messages went.
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn stop(mut self) -> u32 {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.handle
            .take()
            .and_then(|handle| handle.join().ok())
            .unwrap_or(0)
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub(crate) fn stop(self) -> u32 {
        0
    }
}

/// A session that ends another way (an error) stops the thread too.
#[cfg(any(windows, target_os = "macos"))]
impl Drop for PadThread {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_core::protocol::gamepad;

    fn pressed(buttons: u16) -> GamepadState {
        GamepadState {
            buttons,
            ..GamepadState::default()
        }
    }

    #[test]
    fn changes_go_while_in_front_and_a_controller_unplugged_goes() {
        let mut f = Forwarder::default();
        let rest = GamepadState::default();
        // A controller in slot 0 at rest: that PC gets one.
        let out = f.step(&[Some(rest), None, None, None], true, 4);
        assert_eq!(
            out,
            vec![Message::Gamepad {
                index: 0,
                state: rest
            }]
        );
        // Nothing changed: nothing sent.
        assert!(f.step(&[Some(rest), None, None, None], true, 4).is_empty());
        // A pressed, then let go.
        let a = pressed(gamepad::A);
        assert_eq!(
            f.step(&[Some(a), None, None, None], true, 4),
            vec![Message::Gamepad { index: 0, state: a }]
        );
        assert_eq!(
            f.step(&[Some(rest), None, None, None], true, 4),
            vec![Message::Gamepad {
                index: 0,
                state: rest
            }]
        );
        // Unplugged: gone there, once.
        assert_eq!(
            f.step(&[None, None, None, None], true, 4),
            vec![Message::GamepadGone(0)]
        );
        assert!(f.step(&[None, None, None, None], true, 4).is_empty());
    }

    #[test]
    fn another_window_in_front_lets_go_and_coming_back_waits_for_rest() {
        let mut f = Forwarder::default();
        let rest = GamepadState::default();
        let a = pressed(gamepad::A);
        let pushed = GamepadState {
            left_x: 30000,
            ..GamepadState::default()
        };
        f.step(&[Some(rest), None, None, None], true, 4);
        f.step(&[Some(a), None, None, None], true, 4);
        // Another window in front while A is held: let go there.
        assert_eq!(
            f.step(&[Some(a), None, None, None], false, 4),
            vec![Message::Gamepad {
                index: 0,
                state: rest
            }]
        );
        assert!(
            f.step(&[Some(pushed), None, None, None], false, 4)
                .is_empty()
        );
        // Back in front with the stick still pushed: nothing until it is at rest.
        assert!(
            f.step(&[Some(pushed), None, None, None], true, 4)
                .is_empty()
        );
        assert!(f.step(&[Some(a), None, None, None], true, 4).is_empty());
        // At rest (a little off centre, within the dead zone): it goes on.
        let nearly = GamepadState {
            left_x: 2000,
            right_trigger: 10,
            ..GamepadState::default()
        };
        assert_eq!(
            f.step(&[Some(nearly), None, None, None], true, 4),
            vec![Message::Gamepad {
                index: 0,
                state: nearly
            }]
        );
        assert_eq!(
            f.step(&[Some(a), None, None, None], true, 4),
            vec![Message::Gamepad { index: 0, state: a }]
        );
    }

    #[test]
    fn a_controller_found_with_a_button_held_waits_and_slots_past_the_limit_are_left_out() {
        let mut f = Forwarder::default();
        let b = pressed(gamepad::B);
        let rest = GamepadState::default();
        // Found in front with B held: not yet.
        assert!(f.step(&[Some(b), None, None, None], true, 4).is_empty());
        assert_eq!(
            f.step(&[Some(rest), None, None, None], true, 4),
            vec![Message::Gamepad {
                index: 0,
                state: rest
            }]
        );
        // An agent that takes two: slot 2's controller is not sent.
        let mut g = Forwarder::default();
        let out = g.step(&[Some(rest), None, Some(rest), None], true, 2);
        assert_eq!(
            out,
            vec![Message::Gamepad {
                index: 0,
                state: rest
            }]
        );
        // Found while another window is in front: nothing until in front (and at rest).
        let mut h = Forwarder::default();
        assert!(h.step(&[Some(rest), None, None, None], false, 4).is_empty());
        assert_eq!(h.step(&[Some(rest), None, None, None], true, 4).len(), 1);
    }

    #[test]
    fn rest_is_within_xinputs_dead_zones() {
        assert!(at_rest(&GamepadState::default()));
        assert!(at_rest(&GamepadState {
            left_x: -7849,
            right_y: 8689,
            left_trigger: 30,
            ..GamepadState::default()
        }));
        assert!(!at_rest(&GamepadState {
            left_y: 7850,
            ..GamepadState::default()
        }));
        assert!(!at_rest(&GamepadState {
            right_trigger: 31,
            ..GamepadState::default()
        }));
        assert!(!at_rest(&pressed(gamepad::GUIDE)));
    }
}
