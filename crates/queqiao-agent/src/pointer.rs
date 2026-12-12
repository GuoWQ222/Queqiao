//! Pointer moves from the viewer, coalesced (the user, 2026-11-29: a window dragged fast from the PC showed 9 to 18
//! frames a second on the test laptop). A fast drag sends hundreds of moves a second: 12,231 in a 44 s session. Each
//! one injected cost about 2 ms there (SendInput, measured), on the thread that also captures and encodes, so the
//! session spent most of its time injecting and took the screen only 10 to 18 times a second. A drag moved by the
//! laptop itself, with no moves injected, kept 60.
//!
//! An absolute move followed by another one already waiting is skipped: where the pointer ends is what counts, as
//! Windows itself keeps only the last of the moves a program has not read yet. Relative moves (the game mouse) are
//! added up and injected as one. Clicks, the wheel and keys keep their place, after every move before them. Tests:
//! QUEQIAO_FORCE=moves:all injects every move, as before.

use queqiao_core::protocol::{InputEvent, Message, is_pointer_delta, is_pointer_move};

pub(crate) struct Moves {
    on: bool,
    /// Relative moves added up and not injected yet.
    carry: (i16, i16),
    /// Moves left out (the report).
    pub(crate) skipped: u32,
}

impl Moves {
    pub(crate) fn new() -> Moves {
        Moves {
            on: queqiao_core::forced("moves").as_deref() != Some("all"),
            carry: (0, 0),
            skipped: 0,
        }
    }

    /// `event` as it is to be injected now, or none when the message waiting after it (`next`, encoded) makes it
    /// unnecessary.
    pub(crate) fn take(&mut self, event: InputEvent, next: Option<&[u8]>) -> Option<InputEvent> {
        if !self.on {
            return Some(event);
        }
        match event {
            InputEvent::MouseMove { .. } if next.is_some_and(is_pointer_move) => {
                self.skipped += 1;
                None
            }
            InputEvent::MouseDelta { dx, dy } => {
                // Combine only when the next event really can hold both moves.
                // A pending delta must never leak past a later mouse release.
                let dx = self.carry.0.saturating_add(dx);
                let dy = self.carry.1.saturating_add(dy);
                if let Some(bytes) = next.filter(|bytes| is_pointer_delta(bytes))
                    && let Some(Message::Input(InputEvent::MouseDelta {
                        dx: next_x,
                        dy: next_y,
                    })) = Message::decode(bytes)
                    && dx.checked_add(next_x).is_some()
                    && dy.checked_add(next_y).is_some()
                {
                    self.carry = (dx, dy);
                    self.skipped += 1;
                    return None;
                }
                self.carry = (0, 0);
                Some(InputEvent::MouseDelta { dx, dy })
            }
            other => Some(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_core::protocol::MouseButton;

    fn encoded(event: InputEvent) -> Vec<u8> {
        Message::Input(event).encode()
    }

    #[test]
    fn only_the_last_of_moves_waiting_is_injected_and_clicks_keep_their_place() {
        let mut moves = Moves {
            on: true,
            carry: (0, 0),
            skipped: 0,
        };
        let at = |x| InputEvent::MouseMove { x, y: 100 };
        let click = InputEvent::MouseButton {
            button: MouseButton::Left,
            down: true,
        };
        // Three moves then a click: the first two are left out, the third and the click go.
        assert_eq!(moves.take(at(1), Some(&encoded(at(2)))), None);
        assert_eq!(moves.take(at(2), Some(&encoded(at(3)))), None);
        assert_eq!(moves.take(at(3), Some(&encoded(click))), Some(at(3)));
        assert_eq!(moves.take(click, None), Some(click));
        // The last move of a pass (nothing after it) goes.
        assert_eq!(moves.take(at(4), None), Some(at(4)));
        assert_eq!(moves.skipped, 2);
    }

    #[test]
    fn relative_moves_are_added_up() {
        let mut moves = Moves {
            on: true,
            carry: (0, 0),
            skipped: 0,
        };
        let by = |dx, dy| InputEvent::MouseDelta { dx, dy };
        assert_eq!(moves.take(by(3, -1), Some(&encoded(by(4, 2)))), None);
        assert_eq!(moves.take(by(4, 2), None), Some(by(7, 1)));
        // Split at the original event boundary and leave nothing for a later drag.
        assert_eq!(
            moves.take(by(30_000, 0), Some(&encoded(by(30_000, 0)))),
            Some(by(30_000, 0))
        );
        assert_eq!(moves.take(by(30_000, 0), None), Some(by(30_000, 0)));
        assert_eq!(moves.take(by(1, 0), None), Some(by(1, 0)));
    }

    #[test]
    fn large_motion_does_not_carry_into_the_next_drag() {
        let mut moves = Moves {
            on: true,
            carry: (0, 0),
            skipped: 0,
        };
        let by = InputEvent::MouseDelta {
            dx: 30_000,
            dy: -30_000,
        };
        let release = InputEvent::MouseButton {
            button: MouseButton::Left,
            down: false,
        };
        let first = moves.take(by, Some(&encoded(by)));
        let second = moves.take(by, Some(&encoded(release)));
        assert_eq!([first, second], [Some(by), Some(by)]);
        assert_eq!(moves.take(release, None), Some(release));
        let next = InputEvent::MouseDelta { dx: 1, dy: 1 };
        assert_eq!(moves.take(next, None), Some(next));
    }

    #[test]
    fn drag_order_survives_both_move_queues_and_the_wire() {
        use queqiao_core::moves::{MOVE_GAP, MoveGate};
        use std::time::Instant;

        let at = |x| InputEvent::MouseMove { x, y: 7 };
        let by = |dx, dy| InputEvent::MouseDelta { dx, dy };
        let button = |down| InputEvent::MouseButton {
            button: MouseButton::Left,
            down,
        };
        // Only one axis overflows. Neither queue may split the other axis off
        // or carry part of the first drag past its release into the second.
        for (large, step) in [
            (by(i16::MAX, 3), by(1, -1)),
            (by(i16::MIN, 3), by(-1, 1)),
            (by(3, i16::MAX), by(-1, 1)),
            (by(3, i16::MIN), by(1, -1)),
        ] {
            let down = button(true);
            let up = button(false);
            let events = [at(1), down, at(2), large, step, up, down, step, at(3), up];
            let now = Instant::now();
            let mut sender = MoveGate::new();
            let wire: Vec<_> = events
                .into_iter()
                .flat_map(|event| sender.send(Message::Input(event), now))
                .map(|message| message.encode())
                .collect();
            assert!(sender.due(now + MOVE_GAP).is_empty());

            let mut receiver = Moves::new();
            let mut injected = Vec::new();
            for (i, bytes) in wire.iter().enumerate() {
                let Some(Message::Input(event)) = Message::decode(bytes) else {
                    panic!("expected an input message");
                };
                if let Some(event) = receiver.take(event, wire.get(i + 1).map(Vec::as_slice)) {
                    injected.push(event);
                }
            }
            assert_eq!(injected, events);
        }
    }

    #[test]
    fn every_move_goes_when_turned_off() {
        let mut moves = Moves {
            on: false,
            carry: (0, 0),
            skipped: 0,
        };
        let at = InputEvent::MouseMove { x: 5, y: 5 };
        assert_eq!(moves.take(at, Some(&encoded(at))), Some(at));
    }
}
