//! Pointer moves to the controlled PC, at most one each [`MOVE_GAP`] (the user, 2026-11-29: a window dragged fast on
//! the test laptop showed 9 to 18 frames a second). A mouse or a phone's touch screen reports its position hundreds of
//! times a second while it moves fast, and each was sent: 12,231 moves in a 44 s session. The agent injected every
//! one, about 2 ms each there, on the thread that also takes and encodes the screen, which then had time for 10 to 18
//! frames a second.
//!
//! One move each 4 ms (250 a second) is more than any screen shows (60, 120 on fast phones) and keeps the pointer's
//! path. The latest position waits for its turn and goes on the next pass when nothing newer came; any other input
//! (a click, a key, the wheel) sends it first, so a click lands where the pointer was. Relative moves (the game mouse)
//! are added up the same way. The agent leaves out moves waiting behind a later one too (its pointer.rs), for viewers
//! before this. Used by the desktop viewer and the phone apps' core. Tests: QUEQIAO_FORCE=moves:all sends every
//! move, as before.

use std::time::{Duration, Instant};

use crate::protocol::{InputEvent, Message};

pub const MOVE_GAP: Duration = Duration::from_millis(4);

pub struct MoveGate {
    on: bool,
    sent_at: Option<Instant>,
    /// The latest absolute position not sent yet.
    waiting: Option<(u16, u16)>,
    /// Relative moves added up and not sent yet.
    carry: (i32, i32),
    /// Moves left out, a later one sent in their place (the report).
    pub left_out: u32,
}

impl MoveGate {
    pub fn new() -> MoveGate {
        MoveGate {
            on: crate::forced("moves").as_deref() != Some("all"),
            sent_at: None,
            waiting: None,
            carry: (0, 0),
            left_out: 0,
        }
    }

    /// The messages to send now for `message` (none while a move waits its turn).
    pub fn send(&mut self, message: Message, now: Instant) -> Vec<Message> {
        if !self.on {
            return vec![message];
        }
        match message {
            Message::Input(InputEvent::MouseMove { x, y }) => {
                if self.waiting.replace((x, y)).is_some() {
                    self.left_out += 1;
                }
                self.due(now)
            }
            Message::Input(InputEvent::MouseDelta { dx, dy }) => {
                if self.carry != (0, 0) {
                    self.left_out += 1;
                }
                self.carry.0 += i32::from(dx);
                self.carry.1 += i32::from(dy);
                self.due(now)
            }
            other => {
                let mut out = self.flush(now);
                out.push(other);
                out
            }
        }
    }

    /// What waits, once its turn has come (each pass of the session, so the last position of a move goes even when no
    /// other follows).
    pub fn due(&mut self, now: Instant) -> Vec<Message> {
        if self
            .sent_at
            .is_some_and(|at| now.saturating_duration_since(at) < MOVE_GAP)
        {
            return Vec::new();
        }
        self.flush(now)
    }

    fn flush(&mut self, now: Instant) -> Vec<Message> {
        let mut out = Vec::new();
        if self.carry != (0, 0) {
            // At most what one move holds; the rest goes with the next.
            let clamp = |value: i32| value.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
            let (dx, dy) = (clamp(self.carry.0), clamp(self.carry.1));
            self.carry.0 -= dx;
            self.carry.1 -= dy;
            out.push(Message::Input(InputEvent::MouseDelta {
                dx: dx as i16,
                dy: dy as i16,
            }));
        }
        if let Some((x, y)) = self.waiting.take() {
            out.push(Message::Input(InputEvent::MouseMove { x, y }));
        }
        if !out.is_empty() {
            self.sent_at = Some(now);
        }
        out
    }
}

impl Default for MoveGate {
    fn default() -> Self {
        MoveGate::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::MouseButton;

    fn gate() -> MoveGate {
        MoveGate {
            on: true,
            sent_at: None,
            waiting: None,
            carry: (0, 0),
            left_out: 0,
        }
    }

    fn at(x: u16) -> Message {
        Message::Input(InputEvent::MouseMove { x, y: 7 })
    }

    #[test]
    fn one_move_goes_each_gap_the_latest_and_a_click_sends_it_first() {
        let mut gate = gate();
        let start = Instant::now();
        let later = |ms: u64| start + Duration::from_millis(ms);
        // The first goes at once; those within the gap wait, the latest replacing the one before.
        assert_eq!(gate.send(at(1), start), [at(1)]);
        assert!(gate.send(at(2), later(1)).is_empty());
        assert!(gate.send(at(3), later(2)).is_empty());
        assert!(gate.due(later(3)).is_empty());
        // Its turn: the latest only.
        assert_eq!(gate.due(later(4)), [at(3)]);
        assert_eq!(gate.left_out, 1);
        // A click within the gap sends the waiting move first, then itself.
        assert!(gate.send(at(4), later(5)).is_empty());
        let click = Message::Input(InputEvent::MouseButton {
            button: MouseButton::Left,
            down: true,
        });
        assert_eq!(gate.send(click.clone(), later(6)), [at(4), click]);
        // A thousand moves in a second: about 250 go.
        let mut gate = MoveGate::new();
        gate.on = true;
        let sent: usize = (0..1000u64)
            .map(|ms| {
                gate.send(at(ms as u16), start + Duration::from_millis(ms))
                    .len()
            })
            .sum();
        assert!((240..=260).contains(&sent), "{sent}");
    }

    #[test]
    fn relative_moves_are_added_up() {
        let mut gate = gate();
        let start = Instant::now();
        let by = |dx, dy| Message::Input(InputEvent::MouseDelta { dx, dy });
        assert_eq!(gate.send(by(1, 1), start), [by(1, 1)]);
        assert!(
            gate.send(by(2, -1), start + Duration::from_millis(1))
                .is_empty()
        );
        assert!(
            gate.send(by(3, 0), start + Duration::from_millis(2))
                .is_empty()
        );
        assert_eq!(gate.due(start + Duration::from_millis(4)), [by(5, -1)]);
    }
}
