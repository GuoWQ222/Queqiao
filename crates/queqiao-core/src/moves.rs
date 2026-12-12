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
    waiting: Option<Message>,
    /// Relative moves added up and not sent yet.
    carry: (i16, i16),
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
            Message::Input(InputEvent::MouseMove { .. })
            | Message::TrackInput {
                event: InputEvent::MouseMove { .. },
                ..
            } => {
                // A pending relative move must precede this absolute position.
                if self.carry != (0, 0) {
                    let sent = self.flush(now);
                    self.waiting = Some(message);
                    return sent;
                }
                if self.waiting.replace(message).is_some() {
                    self.left_out += 1;
                }
                self.due(now)
            }
            Message::Input(InputEvent::MouseDelta { dx, dy }) => {
                // Flush at a mode change or before adding a delta that would not
                // fit in one event. No part of a drag may outlive its release.
                if self.waiting.is_none()
                    && let Some(sum) = self
                        .carry
                        .0
                        .checked_add(dx)
                        .zip(self.carry.1.checked_add(dy))
                {
                    if self.carry != (0, 0) {
                        self.left_out += 1;
                    }
                    self.carry = sum;
                    self.due(now)
                } else {
                    let sent = self.flush(now);
                    self.carry = (dx, dy);
                    sent
                }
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
            let (dx, dy) = std::mem::take(&mut self.carry);
            out.push(Message::Input(InputEvent::MouseDelta { dx, dy }));
        } else if let Some(motion) = self.waiting.take() {
            out.push(motion);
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
    fn cross_screen_drag_flushes_the_latest_destination_before_release() {
        let start = Instant::now();
        let mut gate = gate();
        let track_move = Message::TrackInput {
            track: 2,
            event: InputEvent::MouseMove { x: 10, y: 12 },
        };
        let release = InputEvent::MouseButton {
            button: MouseButton::Left,
            down: false,
        };
        for (origin, destination, up) in [
            (at(1), track_move.clone(), Message::Input(release)),
            (
                track_move,
                at(2),
                Message::TrackInput {
                    track: 2,
                    event: release,
                },
            ),
        ] {
            assert!(gate.send(origin, start + MOVE_GAP).len() <= 1);
            assert!(gate.send(destination.clone(), start + MOVE_GAP).is_empty());
            assert_eq!(gate.send(up.clone(), start + MOVE_GAP), [destination, up]);
        }
    }

    #[test]
    fn mixed_motion_precedes_release_in_arrival_order() {
        let start = Instant::now();
        let relative = Message::Input(InputEvent::MouseDelta { dx: 3, dy: -2 });
        let up = Message::Input(InputEvent::MouseButton {
            button: MouseButton::Left,
            down: false,
        });
        for pair in [[at(2), relative.clone()], [relative, at(2)]] {
            let mut gate = gate();
            assert_eq!(gate.send(at(1), start), [at(1)]);
            let mut sent = Vec::new();
            for message in &pair {
                sent.extend(gate.send(message.clone(), start));
            }
            sent.extend(gate.send(up.clone(), start));
            assert_eq!(sent, [pair[0].clone(), pair[1].clone(), up.clone()]);
            assert!(gate.due(start + MOVE_GAP).is_empty());
        }
    }

    #[test]
    fn large_motion_finishes_before_release() {
        let now = Instant::now();
        let mut gate = gate();
        let by = Message::Input(InputEvent::MouseDelta {
            dx: 30_000,
            dy: -30_000,
        });
        let up = Message::Input(InputEvent::MouseButton {
            button: MouseButton::Left,
            down: false,
        });
        gate.send(at(1), now);
        let mut sent = gate.send(by.clone(), now);
        sent.extend(gate.send(by.clone(), now));
        sent.extend(gate.send(up.clone(), now));
        assert_eq!(sent, [by.clone(), by, up]);
        assert!(gate.due(now + MOVE_GAP).is_empty());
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
