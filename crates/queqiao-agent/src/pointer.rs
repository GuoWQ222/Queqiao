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

use queqiao_core::protocol::{InputEvent, is_pointer_delta, is_pointer_move};

pub(crate) struct Moves {
    on: bool,
    /// Relative moves added up and not injected yet.
    carry: (i32, i32),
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
                self.carry.0 += i32::from(dx);
                self.carry.1 += i32::from(dy);
                if next.is_some_and(is_pointer_delta) {
                    self.skipped += 1;
                    return None;
                }
                // At most what one move holds; the rest goes with the next one.
                let clamp = |value: i32| value.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                let (dx, dy) = (clamp(self.carry.0), clamp(self.carry.1));
                self.carry.0 -= dx;
                self.carry.1 -= dy;
                Some(InputEvent::MouseDelta {
                    dx: dx as i16,
                    dy: dy as i16,
                })
            }
            other => Some(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_core::protocol::{Message, MouseButton};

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
        // More than one move holds: the rest goes with the next.
        assert_eq!(
            moves.take(by(30_000, 0), Some(&encoded(by(30_000, 0)))),
            None
        );
        assert_eq!(moves.take(by(30_000, 0), None), Some(by(i16::MAX, 0)));
        assert_eq!(moves.take(by(1, 0), None), Some(by(27_234, 0)));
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
