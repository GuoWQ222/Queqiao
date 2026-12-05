//! A viewer's fingers on a Mac (`Message::Touch`: a phone's "Screen touch"), which has no touch screen of its own: they
//! do what a Mac's mouse and trackpad do there (touch_mac.rs posts it).
//!
//! - One finger is the pointer, as [`TouchAsMouse`]: it moves the pointer where it is, a tap clicks there, a finger
//!   that moves drags. Held still for [`HOLD`] it clicks the right button instead (the context menu), as a touch
//!   screen's press and hold.
//! - Two fingers (the second down before the first dragged) are a trackpad's: moved together they scroll, the content
//!   following them, with the trackpad's phases (lists bounce at their ends); spread or pinched they zoom (the magnify
//!   gesture); turned they rotate. Whichever is clear first goes on until a finger lifts; as it begins the pointer goes
//!   between the fingers, so what is under them scrolls, zooms or turns. Lifted soon without any of them, they click
//!   the right button (a trackpad's two-finger click).
//! - A third finger is not followed. One of the two lifted ends what they did: nothing more until every finger is up.
//! - A touch the viewer took back (`cancel`) ends everything clicking nothing, a gesture cancelled.
//!
//! Positions are taken in points on the shown screen (the fingers' 0..=65535 across it, times its size), so a pinch
//! and a turn are measured as the person sees them.

use std::time::{Duration, Instant};

use queqiao_core::protocol::{InputEvent, MouseButton, TouchPoint};

use crate::TouchAsMouse;

/// How long one finger held still clicks the right button.
pub const HOLD: Duration = Duration::from_millis(700);
/// Two fingers lifted within this of the second coming down, having done nothing else, click the right button.
pub const TWO_FINGER_TAP: Duration = Duration::from_millis(500);
/// Two fingers whose distance changed by this fraction pinch.
const PINCH: f64 = 0.1;
/// Two fingers turned by this many degrees rotate.
const TURN: f64 = 15.0;
/// How far two fingers move together before they scroll: as far as one finger before it drags (touch_mouse.rs'
/// `SLOP`), 1/64 of the screen.
const MOVE: f64 = 1.0 / 64.0;

/// A gesture's phase, as a trackpad's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Began,
    Changed,
    Ended,
    Cancelled,
}

/// What the fingers do on the Mac.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchAction {
    /// A mouse event (positions 0..=65535 across the screen, as the viewer's).
    Input(InputEvent),
    /// Two fingers moved together this far (points; right and down positive): the content follows them.
    Scroll { dx: f64, dy: f64, phase: Phase },
    /// Spread (positive) or pinched: the fraction the content's scale grows by since the last one (AppKit's
    /// magnification).
    Magnify { by: f64, phase: Phase },
    /// Turned this many degrees since the last one, counterclockwise positive (AppKit's rotation).
    Rotate { degrees: f64, phase: Phase },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gesture {
    Scroll,
    Magnify,
    Rotate,
}

type Spot = (f64, f64);

/// Two fingers: their numbers, where they came down and where they were last (points), since when, what they do.
#[derive(Clone, Copy, Debug)]
struct Pair {
    ids: [u8; 2],
    start: [Spot; 2],
    at: [Spot; 2],
    since: Instant,
    gesture: Option<Gesture>,
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Idle,
    /// One finger is the pointer (the [`TouchAsMouse`]), the first down since then.
    Pointer {
        since: Instant,
    },
    Pair(Pair),
    /// Done until every finger is up.
    Spent,
}

#[derive(Debug)]
pub struct TouchGestures {
    mouse: TouchAsMouse,
    stage: Stage,
}

impl Default for TouchGestures {
    fn default() -> Self {
        TouchGestures {
            mouse: TouchAsMouse::new(),
            stage: Stage::Idle,
        }
    }
}

fn middle([a, b]: &[Spot; 2]) -> Spot {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

fn distance([a, b]: &[Spot; 2]) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// The direction from the first finger to the second, in degrees (screen coordinates: y down).
fn direction([a, b]: &[Spot; 2]) -> f64 {
    (b.1 - a.1).atan2(b.0 - a.0).to_degrees()
}

/// The turn from one direction to another, counterclockwise as seen positive, within -180..=180.
fn turn(from: f64, to: f64) -> f64 {
    let turned = (from - to).rem_euclid(360.0);
    if turned > 180.0 {
        turned - 360.0
    } else {
        turned
    }
}

/// A spot (points, on a screen `size` points) as the protocol's 0..=65535 across the screen.
fn unit((x, y): Spot, size: (f64, f64)) -> (u16, u16) {
    let across =
        |at: f64, length: f64| (at / length.max(1.0) * 65535.0).round().clamp(0.0, 65535.0) as u16;
    (across(x, size.0), across(y, size.1))
}

fn click(button: MouseButton) -> [TouchAction; 2] {
    [true, false].map(|down| TouchAction::Input(InputEvent::MouseButton { button, down }))
}

/// What two fingers now at `to`, last at `from`, do in `gesture`.
fn action(gesture: Gesture, from: &[Spot; 2], to: &[Spot; 2], phase: Phase) -> TouchAction {
    match gesture {
        Gesture::Scroll => {
            let (a, b) = (middle(from), middle(to));
            TouchAction::Scroll {
                dx: b.0 - a.0,
                dy: b.1 - a.1,
                phase,
            }
        }
        Gesture::Magnify => TouchAction::Magnify {
            by: distance(to) / distance(from).max(1.0) - 1.0,
            phase,
        },
        Gesture::Rotate => TouchAction::Rotate {
            degrees: turn(direction(from), direction(to)),
            phase,
        },
    }
}

/// A gesture's last event: nothing more, in `phase` (ended or cancelled).
fn end(gesture: Gesture, phase: Phase) -> TouchAction {
    match gesture {
        Gesture::Scroll => TouchAction::Scroll {
            dx: 0.0,
            dy: 0.0,
            phase,
        },
        Gesture::Magnify => TouchAction::Magnify { by: 0.0, phase },
        Gesture::Rotate => TouchAction::Rotate {
            degrees: 0.0,
            phase,
        },
    }
}

/// What two fingers that came down at `start` and are now at `now` clearly do yet, on a screen `size` points: the
/// one furthest past where it starts.
fn clear_gesture(start: &[Spot; 2], now: &[Spot; 2], size: (f64, f64)) -> Option<Gesture> {
    let (from, to) = (middle(start), middle(now));
    let moved = ((to.0 - from.0).abs() / (size.0 * MOVE).max(1.0))
        .max((to.1 - from.1).abs() / (size.1 * MOVE).max(1.0));
    let apart = distance(start).max(1.0);
    let pinched = (distance(now) / apart - 1.0).abs() / PINCH;
    // Fingers close together turn by much with little movement: a turn counts once they are apart.
    let turned = if apart >= size.0.max(size.1) * MOVE {
        turn(direction(start), direction(now)).abs() / TURN
    } else {
        0.0
    };
    [
        (moved, Gesture::Scroll),
        (pinched, Gesture::Magnify),
        (turned, Gesture::Rotate),
    ]
    .into_iter()
    .filter(|(past, _)| *past >= 1.0)
    .max_by(|a, b| a.0.total_cmp(&b.0))
    .map(|(_, gesture)| gesture)
}

impl TouchGestures {
    pub fn new() -> Self {
        Self::default()
    }

    /// What the fingers now on the screen (all of them, after each change, as `Message::Touch`) do, on a screen `size`
    /// points wide and high, at `now`.
    pub fn fingers(
        &mut self,
        points: &[TouchPoint],
        cancel: bool,
        size: (f64, f64),
        now: Instant,
    ) -> Vec<TouchAction> {
        if cancel {
            return self.cancel();
        }
        if points.is_empty() {
            return self.lift(now);
        }
        match self.stage {
            Stage::Spent => Vec::new(),
            Stage::Idle => {
                self.stage = Stage::Pointer { since: now };
                let mut out = self.pointer(points);
                if points.len() >= 2 {
                    out.extend(self.pair(points, size, now));
                }
                out
            }
            Stage::Pointer { since } => {
                let pointer = self.mouse.finger();
                if points.len() >= 2
                    && !self.mouse.dragging()
                    && pointer.is_some_and(|id| points.iter().any(|point| point.id == id))
                {
                    return self.pair(points, size, now);
                }
                let mut out = self.pointer(points);
                if points.len() == 1
                    && !self.mouse.dragging()
                    && self.mouse.finger() == Some(points[0].id)
                    && now.duration_since(since) >= HOLD
                {
                    // Held still: the context menu, and nothing more until every finger is up.
                    out.extend(self.mouse.release().into_iter().map(TouchAction::Input));
                    out.extend(click(MouseButton::Right));
                    self.stage = Stage::Spent;
                }
                out
            }
            Stage::Pair(pair) => self.pair_moved(pair, points, size),
        }
    }

    /// Every finger lifted (`cancel`: taken back, clicking nothing).
    pub fn lift_all(&mut self, cancel: bool, now: Instant) -> Vec<TouchAction> {
        if cancel {
            self.cancel()
        } else {
            self.lift(now)
        }
    }

    fn pointer(&mut self, points: &[TouchPoint]) -> Vec<TouchAction> {
        self.mouse
            .fingers(points, false)
            .into_iter()
            .map(TouchAction::Input)
            .collect()
    }

    /// Two fingers from now on: the pointer's and the next.
    fn pair(&mut self, points: &[TouchPoint], size: (f64, f64), now: Instant) -> Vec<TouchAction> {
        let first_id = self.mouse.finger().unwrap_or(points[0].id);
        let out = self
            .mouse
            .release()
            .into_iter()
            .map(TouchAction::Input)
            .collect();
        let first = points
            .iter()
            .find(|point| point.id == first_id)
            .unwrap_or(&points[0]);
        let Some(second) = points.iter().find(|point| point.id != first.id) else {
            return out;
        };
        let place = |point: &TouchPoint| {
            (
                f64::from(point.x) / 65535.0 * size.0,
                f64::from(point.y) / 65535.0 * size.1,
            )
        };
        let at = [place(first), place(second)];
        self.stage = Stage::Pair(Pair {
            ids: [first.id, second.id],
            start: at,
            at,
            since: now,
            gesture: None,
        });
        out
    }

    fn pair_moved(
        &mut self,
        mut pair: Pair,
        points: &[TouchPoint],
        size: (f64, f64),
    ) -> Vec<TouchAction> {
        let find = |id: u8| {
            points.iter().find(|point| point.id == id).map(|point| {
                (
                    f64::from(point.x) / 65535.0 * size.0,
                    f64::from(point.y) / 65535.0 * size.1,
                )
            })
        };
        let (Some(a), Some(b)) = (find(pair.ids[0]), find(pair.ids[1])) else {
            self.stage = Stage::Spent;
            return pair
                .gesture
                .map(|gesture| end(gesture, Phase::Ended))
                .into_iter()
                .collect();
        };
        let now_at = [a, b];
        let mut out = Vec::new();
        match pair.gesture {
            None => {
                if let Some(gesture) = clear_gesture(&pair.start, &now_at, size) {
                    pair.gesture = Some(gesture);
                    // The pointer between the fingers first: a trackpad's gestures go to what is under it.
                    let (x, y) = unit(middle(&now_at), size);
                    out.push(TouchAction::Input(InputEvent::MouseMove { x, y }));
                    out.push(action(gesture, &pair.start, &now_at, Phase::Began));
                }
            }
            Some(gesture) if now_at != pair.at => {
                out.push(action(gesture, &pair.at, &now_at, Phase::Changed));
            }
            Some(_) => {}
        }
        pair.at = now_at;
        self.stage = Stage::Pair(pair);
        out
    }

    fn lift(&mut self, now: Instant) -> Vec<TouchAction> {
        let out = match self.stage {
            Stage::Pointer { .. } => self.pointer(&[]),
            Stage::Pair(pair) => match pair.gesture {
                Some(gesture) => vec![end(gesture, Phase::Ended)],
                None if now.duration_since(pair.since) <= TWO_FINGER_TAP => {
                    click(MouseButton::Right).to_vec()
                }
                None => Vec::new(),
            },
            Stage::Idle | Stage::Spent => self
                .mouse
                .release()
                .into_iter()
                .map(TouchAction::Input)
                .collect(),
        };
        self.stage = Stage::Idle;
        out
    }

    fn cancel(&mut self) -> Vec<TouchAction> {
        let mut out: Vec<TouchAction> = self
            .mouse
            .release()
            .into_iter()
            .map(TouchAction::Input)
            .collect();
        if let Stage::Pair(Pair {
            gesture: Some(gesture),
            ..
        }) = self.stage
        {
            out.push(end(gesture, Phase::Cancelled));
        }
        self.stage = Stage::Idle;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen 1000 by 500 points: a finger at (x, y) points.
    const SIZE: (f64, f64) = (1000.0, 500.0);

    fn at(id: u8, x: f64, y: f64) -> TouchPoint {
        TouchPoint {
            id,
            x: (x / SIZE.0 * 65535.0).round() as u16,
            y: (y / SIZE.1 * 65535.0).round() as u16,
        }
    }

    fn input(event: InputEvent) -> TouchAction {
        TouchAction::Input(event)
    }

    fn button(button: MouseButton, down: bool) -> TouchAction {
        input(InputEvent::MouseButton { button, down })
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.05
    }

    struct Fingers {
        touch: TouchGestures,
        start: Instant,
    }

    impl Fingers {
        fn new() -> Self {
            Fingers {
                touch: TouchGestures::new(),
                start: Instant::now(),
            }
        }

        /// The fingers `points` at `ms` milliseconds.
        fn at(&mut self, ms: u64, points: &[TouchPoint]) -> Vec<TouchAction> {
            let now = self.start + Duration::from_millis(ms);
            self.touch.fingers(points, false, SIZE, now)
        }
    }

    #[test]
    fn one_finger_is_the_pointer_a_tap_clicks_and_a_move_drags() {
        let mut f = Fingers::new();
        let out = f.at(0, &[at(0, 500.0, 250.0)]);
        assert!(matches!(
            out[..],
            [TouchAction::Input(InputEvent::MouseMove { .. })]
        ));
        assert_eq!(
            f.at(100, &[]),
            [
                button(MouseButton::Left, true),
                button(MouseButton::Left, false)
            ]
        );
        f.at(1000, &[at(0, 500.0, 250.0)]);
        let out = f.at(1100, &[at(0, 600.0, 250.0)]);
        assert_eq!(out[0], button(MouseButton::Left, true));
        // A second finger while dragging is not followed: the drag goes on.
        let out = f.at(1200, &[at(0, 650.0, 250.0), at(1, 100.0, 100.0)]);
        assert!(matches!(
            out[..],
            [TouchAction::Input(InputEvent::MouseMove { .. })]
        ));
        assert_eq!(f.at(1300, &[]), [button(MouseButton::Left, false)]);
    }

    #[test]
    fn a_finger_held_still_clicks_the_right_button_once() {
        let mut f = Fingers::new();
        f.at(0, &[at(0, 500.0, 250.0)]);
        // The viewer sends a resting finger again now and then; a wobble within the slop is still.
        assert!(f.at(300, &[at(0, 502.0, 251.0)]).is_empty());
        assert_eq!(
            f.at(700, &[at(0, 502.0, 251.0)]),
            [
                button(MouseButton::Right, true),
                button(MouseButton::Right, false)
            ]
        );
        // Nothing more, moved or lifted: no left click after it.
        assert!(f.at(800, &[at(0, 700.0, 300.0)]).is_empty());
        assert!(f.at(900, &[]).is_empty());
        // The next touch is a pointer again.
        assert_eq!(f.at(1000, &[at(1, 10.0, 10.0)]).len(), 1);
    }

    #[test]
    fn two_fingers_moved_together_scroll_with_phases() {
        let mut f = Fingers::new();
        f.at(0, &[at(0, 480.0, 200.0)]);
        assert!(
            f.at(20, &[at(0, 480.0, 200.0), at(1, 520.0, 200.0)])
                .is_empty()
        );
        // Within the slop (500 / 64 points high): nothing yet.
        assert!(
            f.at(40, &[at(0, 480.0, 205.0), at(1, 520.0, 205.0)])
                .is_empty()
        );
        let out = f.at(60, &[at(0, 480.0, 220.0), at(1, 520.0, 220.0)]);
        // The pointer between the fingers (500, 220 of 1000 by 500 points), then the scroll.
        let [
            TouchAction::Input(InputEvent::MouseMove { x, y }),
            TouchAction::Scroll { dx, dy, phase },
        ] = out[..]
        else {
            panic!("{out:?}");
        };
        assert_eq!((x, y), unit((500.0, 220.0), SIZE));
        assert!(near(dx, 0.0) && near(dy, 20.0) && phase == Phase::Began);
        let out = f.at(80, &[at(0, 470.0, 250.0), at(1, 510.0, 250.0)]);
        let [TouchAction::Scroll { dx, dy, phase }] = out[..] else {
            panic!("{out:?}");
        };
        assert!(near(dx, -10.0) && near(dy, 30.0) && phase == Phase::Changed);
        // Unchanged: nothing.
        assert!(
            f.at(90, &[at(0, 470.0, 250.0), at(1, 510.0, 250.0)])
                .is_empty()
        );
        assert_eq!(
            f.at(100, &[]),
            [TouchAction::Scroll {
                dx: 0.0,
                dy: 0.0,
                phase: Phase::Ended
            }]
        );
    }

    #[test]
    fn two_fingers_spread_zoom_until_one_lifts() {
        let mut f = Fingers::new();
        // Both down at once.
        let out = f.at(0, &[at(0, 450.0, 250.0), at(1, 550.0, 250.0)]);
        assert!(matches!(
            out[..],
            [TouchAction::Input(InputEvent::MouseMove { .. })]
        ));
        let out = f.at(20, &[at(0, 425.0, 250.0), at(1, 575.0, 250.0)]);
        let [
            TouchAction::Input(InputEvent::MouseMove { .. }),
            TouchAction::Magnify { by, phase },
        ] = out[..]
        else {
            panic!("{out:?}");
        };
        assert!(near(by, 0.5) && phase == Phase::Began);
        let out = f.at(40, &[at(0, 450.0, 250.0), at(1, 550.0, 250.0)]);
        let [TouchAction::Magnify { by, phase }] = out[..] else {
            panic!("{out:?}");
        };
        assert!(near(by, -1.0 / 3.0) && phase == Phase::Changed);
        // A third finger is not followed.
        let out = f.at(
            50,
            &[at(0, 450.0, 250.0), at(1, 550.0, 250.0), at(2, 10.0, 10.0)],
        );
        assert!(out.is_empty());
        // One lifted: the zoom ends, and nothing more until all are up.
        assert_eq!(
            f.at(60, &[at(1, 550.0, 250.0)]),
            [TouchAction::Magnify {
                by: 0.0,
                phase: Phase::Ended
            }]
        );
        assert!(f.at(80, &[at(1, 700.0, 300.0)]).is_empty());
        assert!(f.at(100, &[]).is_empty());
    }

    #[test]
    fn two_fingers_turned_rotate_counterclockwise_positive() {
        let mut f = Fingers::new();
        f.at(0, &[at(0, 400.0, 250.0), at(1, 600.0, 250.0)]);
        // The second finger goes up the screen and the first down: counterclockwise as seen, 20 degrees.
        let (s, c) = 20f64.to_radians().sin_cos();
        let out = f.at(
            20,
            &[
                at(0, 500.0 - 100.0 * c, 250.0 + 100.0 * s),
                at(1, 500.0 + 100.0 * c, 250.0 - 100.0 * s),
            ],
        );
        let [
            TouchAction::Input(InputEvent::MouseMove { .. }),
            TouchAction::Rotate { degrees, phase },
        ] = out[..]
        else {
            panic!("{out:?}");
        };
        assert!(
            (degrees - 20.0).abs() < 0.5 && phase == Phase::Began,
            "{degrees}"
        );
        let out = f.at(40, &[at(0, 400.0, 250.0), at(1, 600.0, 250.0)]);
        let [TouchAction::Rotate { degrees, .. }] = out[..] else {
            panic!("{out:?}");
        };
        assert!((degrees + 20.0).abs() < 0.5, "{degrees}");
    }

    #[test]
    fn a_quick_two_finger_tap_clicks_the_right_button() {
        let mut f = Fingers::new();
        f.at(0, &[at(0, 500.0, 250.0)]);
        f.at(30, &[at(0, 500.0, 250.0), at(1, 540.0, 250.0)]);
        assert_eq!(
            f.at(200, &[]),
            [
                button(MouseButton::Right, true),
                button(MouseButton::Right, false)
            ]
        );
        // Held long, they click nothing.
        f.at(1000, &[at(0, 500.0, 250.0), at(1, 540.0, 250.0)]);
        assert!(f.at(1000 + 600, &[]).is_empty());
    }

    #[test]
    fn a_touch_taken_back_cancels_and_clicks_nothing() {
        let mut f = Fingers::new();
        f.at(0, &[at(0, 480.0, 200.0), at(1, 520.0, 200.0)]);
        f.at(20, &[at(0, 480.0, 260.0), at(1, 520.0, 260.0)]);
        let now = f.start + Duration::from_millis(40);
        assert_eq!(
            f.touch.fingers(&[], true, SIZE, now),
            [TouchAction::Scroll {
                dx: 0.0,
                dy: 0.0,
                phase: Phase::Cancelled
            }]
        );
        // A dragging finger taken back lets go of the button.
        f.at(100, &[at(0, 100.0, 100.0)]);
        f.at(120, &[at(0, 300.0, 100.0)]);
        assert_eq!(
            f.touch.lift_all(true, f.start + Duration::from_millis(140)),
            [button(MouseButton::Left, false)]
        );
        assert!(f.at(160, &[]).is_empty());
    }

    #[test]
    fn turns_wrap_around() {
        assert!(near(turn(170.0, -170.0), -20.0));
        assert!(near(turn(-170.0, 170.0), 20.0));
        assert!(near(turn(0.0, -30.0), 30.0));
    }
}
