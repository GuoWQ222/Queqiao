//! Pointer moves to that PC, at most one each [`MOVE_GAP`] (the user, 2026-11-29: a window dragged fast on the test
//! laptop showed 9 to 18 frames a second). A mouse reports its position hundreds of times a second while it moves fast,
//! and each was sent: 12,231 moves in a 44 s session. The agent injected every one, about 2 ms each there, on the
//! thread that also takes and encodes the screen, which then had time for 10 to 18 frames a second.
//!
//! One move each 4 ms (250 a second) is more than any screen shows (60) and keeps the pointer's path. The latest
//! position waits for its turn and goes on the next pass when nothing newer came; any other input (a click, a key, the
//! wheel) sends it first, so a click lands where the pointer was. Relative moves (the game mouse) are added up the same
//! way. The agent leaves out moves waiting behind a later one too (its pointer.rs), for viewers before this. Tests:
//! QUEQIAO_FORCE=moves:all sends every move, as before.

use std::time::{Duration, Instant};

use queqiao_core::protocol::{InputEvent, Message};
use queqiao_display::WindowEvent;

pub(crate) const MOVE_GAP: Duration = Duration::from_millis(4);

pub(crate) struct MoveGate {
    on: bool,
    sent_at: Option<Instant>,
    /// The latest absolute position not sent yet.
    waiting: Option<(u16, u16)>,
    /// Relative moves added up and not sent yet.
    carry: (i32, i32),
    /// Moves left out, a later one sent in their place (the report).
    pub(crate) left_out: u32,
}

impl MoveGate {
    pub(crate) fn new() -> MoveGate {
        MoveGate {
            on: queqiao_core::forced("moves").as_deref() != Some("all"),
            sent_at: None,
            waiting: None,
            carry: (0, 0),
            left_out: 0,
        }
    }

    /// The messages to send now for `message` (none while a move waits its turn).
    pub(crate) fn send(&mut self, message: Message, now: Instant) -> Vec<Message> {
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
    pub(crate) fn due(&mut self, now: Instant) -> Vec<Message> {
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

/// Tests (--drag-test <seconds>): a window on that PC dragged by its title bar as a hand does it fast. The left button
/// goes down at ([`DRAG_FX`], [`DRAG_FY`]) of that screen, where scripts\drag_window.ps1 -Place puts a File Explorer
/// window's title bar. Then the pointer is flung left and right across the screen with a move each millisecond (as a
/// 1000 Hz mouse), for `seconds` from [`DRAG_AT`] after the first picture, and the button goes up.
pub(crate) struct DragTest {
    seconds: f64,
    started: Option<Instant>,
    moves: u32,
    done: bool,
}

pub(crate) const DRAG_FX: f64 = 0.5;
pub(crate) const DRAG_FY: f64 = 0.114;
/// How far left and right of the start the pointer goes (parts of the screen's width), and how long a swing takes.
const DRAG_REACH: f64 = 0.3;
const DRAG_PERIOD: f64 = 0.6;
/// After the first picture (the input test, if any, is over by then).
pub(crate) const DRAG_AT: Duration = Duration::from_secs(10);

impl DragTest {
    pub(crate) fn new(seconds: f64) -> DragTest {
        DragTest {
            seconds,
            started: None,
            moves: 0,
            done: false,
        }
    }

    /// The window events due now: the press, the moves since the last call (one a millisecond), the release.
    pub(crate) fn events(
        &mut self,
        since_first: Option<Duration>,
        picture: (u32, u32),
        window: (u32, u32),
        now: Instant,
    ) -> Vec<WindowEvent> {
        if self.done
            || picture.0 == 0
            || picture.1 == 0
            || !since_first.is_some_and(|at| at >= DRAG_AT)
        {
            return Vec::new();
        }
        let area = queqiao_display::fit(picture, window);
        let at = |fx: f64, fy: f64| WindowEvent::MouseMove {
            x: (f64::from(area.left) + fx * f64::from(area.right - area.left - 1)).round() as i32,
            y: (f64::from(area.top) + fy * f64::from(area.bottom - area.top - 1)).round() as i32,
        };
        let mut events = Vec::new();
        let started = match self.started {
            Some(started) => started,
            None => {
                events.push(at(DRAG_FX, DRAG_FY));
                events.push(WindowEvent::MouseButton {
                    button: 0,
                    down: true,
                });
                *self.started.insert(now)
            }
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f64();
        let due = (elapsed.min(self.seconds) * 1000.0) as u32;
        while self.moves < due {
            self.moves += 1;
            let t = f64::from(self.moves) / 1000.0;
            let fx = DRAG_FX + DRAG_REACH * (t * 2.0 * std::f64::consts::PI / DRAG_PERIOD).sin();
            events.push(at(fx, DRAG_FY));
        }
        if elapsed >= self.seconds {
            events.push(WindowEvent::MouseButton {
                button: 0,
                down: false,
            });
            self.done = true;
        }
        events
    }

    pub(crate) fn result(&self) -> String {
        format!(
            "drag test: {} moves in {:.0} s{}",
            self.moves,
            self.seconds,
            if self.done { "" } else { " (not finished)" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_core::protocol::MouseButton;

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

    #[test]
    fn a_drag_test_presses_moves_each_millisecond_and_releases() {
        let mut test = DragTest::new(0.5);
        let start = Instant::now();
        let picture = (2240, 1400);
        let window = (1280, 800);
        assert!(
            test.events(Some(Duration::from_secs(1)), picture, window, start)
                .is_empty()
        );
        let first = test.events(Some(DRAG_AT), picture, window, start);
        assert!(matches!(
            first[1],
            WindowEvent::MouseButton {
                button: 0,
                down: true
            }
        ));
        let middle = test.events(
            Some(DRAG_AT),
            picture,
            window,
            start + Duration::from_millis(100),
        );
        assert_eq!(middle.len(), 100);
        let last = test.events(
            Some(DRAG_AT),
            picture,
            window,
            start + Duration::from_secs(1),
        );
        assert!(matches!(
            last.last(),
            Some(WindowEvent::MouseButton {
                button: 0,
                down: false
            })
        ));
        assert_eq!(test.moves, 500);
        assert!(
            test.events(
                Some(DRAG_AT),
                picture,
                window,
                start + Duration::from_secs(2)
            )
            .is_empty()
        );
    }
}
