//! A viewer's fingers as the mouse, where Queqiao gives no touch to the screen: the sign-in, lock and UAC screens,
//! which the service's desktop helper operates with a mouse and keys only (the user, 2026-12-05: at a locked PC a
//! phone's "Screen touch" could not touch the lock screen at all; its fingers were left out there).
//!
//! The first finger down is the pointer: it moves the pointer where it is. Lifted without having moved it clicks
//! there; moved further than [`SLOP`] it presses the left button where it started and drags. Other fingers do
//! nothing until every finger is up. A touch the viewer took back (`cancel`) clicks nothing.

use queqiao_core::protocol::{InputEvent, MouseButton, TouchPoint};

/// How far a finger may move (of 0..=65535 across the screen) and still tap: 1/64 of the screen.
pub const SLOP: u16 = 1024;

/// The finger that is the pointer: its number, where it came down and where it is.
#[derive(Clone, Copy, Debug)]
struct Finger {
    id: u8,
    start: (u16, u16),
    at: (u16, u16),
}

#[derive(Debug, Default)]
pub struct TouchAsMouse {
    finger: Option<Finger>,
    /// The left button is down (the finger dragged).
    pressed: bool,
    /// The pointer's finger was lifted while others stayed: nothing until every finger is up.
    spent: bool,
}

fn button(down: bool) -> InputEvent {
    InputEvent::MouseButton {
        button: MouseButton::Left,
        down,
    }
}

impl TouchAsMouse {
    pub fn new() -> Self {
        Self::default()
    }

    /// The mouse events for the fingers now on the screen (all of them, after each change, as `Message::Touch`).
    pub fn fingers(&mut self, points: &[TouchPoint], cancel: bool) -> Vec<InputEvent> {
        if cancel {
            return self.release();
        }
        if points.is_empty() {
            let events = self.lift();
            self.spent = false;
            return events;
        }
        if self.spent {
            return Vec::new();
        }
        let Some(finger) = self.finger else {
            let first = points[0];
            let here = (first.x, first.y);
            self.finger = Some(Finger {
                id: first.id,
                start: here,
                at: here,
            });
            return vec![InputEvent::MouseMove {
                x: first.x,
                y: first.y,
            }];
        };
        let Some(point) = points.iter().find(|point| point.id == finger.id) else {
            let events = self.lift();
            self.spent = true;
            return events;
        };
        let here = (point.x, point.y);
        if here == finger.at {
            return Vec::new();
        }
        let far = finger
            .start
            .0
            .abs_diff(here.0)
            .max(finger.start.1.abs_diff(here.1))
            > SLOP;
        if !self.pressed && !far {
            return Vec::new();
        }
        let mut events = Vec::new();
        if !self.pressed {
            self.pressed = true;
            events.push(button(true));
        }
        events.push(InputEvent::MouseMove {
            x: here.0,
            y: here.1,
        });
        self.finger = Some(Finger { at: here, ..finger });
        events
    }

    /// The number of the finger that is the pointer, if one is.
    pub fn finger(&self) -> Option<u8> {
        self.finger.map(|finger| finger.id)
    }

    /// Whether the pointer's finger drags (holds the left button down).
    pub fn dragging(&self) -> bool {
        self.pressed
    }

    /// The left button let go if a finger holds it down, clicking nothing (the screen changed, the touch was taken
    /// back).
    pub fn release(&mut self) -> Vec<InputEvent> {
        self.finger = None;
        self.spent = false;
        if std::mem::take(&mut self.pressed) {
            vec![button(false)]
        } else {
            Vec::new()
        }
    }

    /// The pointer's finger lifted: the drag ends, or a tap clicks.
    fn lift(&mut self) -> Vec<InputEvent> {
        if self.finger.take().is_none() {
            return Vec::new();
        }
        if std::mem::take(&mut self.pressed) {
            vec![button(false)]
        } else {
            vec![button(true), button(false)]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: u8, x: u16, y: u16) -> TouchPoint {
        TouchPoint { id, x, y }
    }

    fn moved(x: u16, y: u16) -> InputEvent {
        InputEvent::MouseMove { x, y }
    }

    /// A tap: the pointer to the finger, then a click there when it lifts; the same touch sent again while it rests
    /// (as viewers do every 100 ms) and a small wobble change nothing.
    #[test]
    fn a_tap_clicks_where_the_finger_is() {
        let mut touch = TouchAsMouse::new();
        assert_eq!(
            touch.fingers(&[at(3, 1000, 2000)], false),
            [moved(1000, 2000)]
        );
        assert!(touch.fingers(&[at(3, 1000, 2000)], false).is_empty());
        assert!(
            touch
                .fingers(&[at(3, 1000 + SLOP, 2000 - SLOP)], false)
                .is_empty()
        );
        assert_eq!(touch.fingers(&[], false), [button(true), button(false)]);
        // Nothing more after it.
        assert!(touch.fingers(&[], false).is_empty());
    }

    /// A finger that moves drags: the button down where it came down, the moves, the button up when it lifts.
    #[test]
    fn a_moving_finger_drags() {
        let mut touch = TouchAsMouse::new();
        touch.fingers(&[at(0, 1000, 1000)], false);
        assert_eq!(
            touch.fingers(&[at(0, 1000, 1000 + SLOP + 1)], false),
            [button(true), moved(1000, 1000 + SLOP + 1)]
        );
        assert_eq!(
            touch.fingers(&[at(0, 1100, 3000)], false),
            [moved(1100, 3000)]
        );
        assert_eq!(touch.fingers(&[], false), [button(false)]);
    }

    /// Other fingers do nothing; the pointer's finger lifted while they stay ends it, and nothing starts again until
    /// every finger is up.
    #[test]
    fn only_the_first_finger_is_the_pointer() {
        let mut touch = TouchAsMouse::new();
        touch.fingers(&[at(1, 500, 500)], false);
        assert!(
            touch
                .fingers(&[at(1, 500, 500), at(2, 9000, 9000)], false)
                .is_empty()
        );
        assert_eq!(
            touch.fingers(&[at(2, 9000, 9000)], false),
            [button(true), button(false)]
        );
        assert!(touch.fingers(&[at(2, 20000, 20000)], false).is_empty());
        assert!(touch.fingers(&[], false).is_empty());
        assert_eq!(touch.fingers(&[at(4, 7, 8)], false), [moved(7, 8)]);
    }

    /// A touch taken back clicks nothing; one taken back mid-drag lets the button go.
    #[test]
    fn a_cancelled_touch_clicks_nothing() {
        let mut touch = TouchAsMouse::new();
        touch.fingers(&[at(0, 100, 100)], false);
        assert!(touch.fingers(&[], true).is_empty());
        touch.fingers(&[at(0, 100, 100)], false);
        touch.fingers(&[at(0, 100, 40000)], false);
        assert_eq!(touch.fingers(&[], true), [button(false)]);
        assert!(touch.release().is_empty());
    }
}
