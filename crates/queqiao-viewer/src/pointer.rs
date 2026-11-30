//! Pointer moves to that PC: at most one each 4 ms, by `MoveGate` (queqiao_core::moves, shared with the phone apps'
//! core since 2026-11-29; why: see there). And the drag test.

use std::time::{Duration, Instant};

use queqiao_display::WindowEvent;

pub(crate) use queqiao_core::moves::MoveGate;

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
