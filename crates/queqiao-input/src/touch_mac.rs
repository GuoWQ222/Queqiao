//! A viewer's fingers on a Mac (`Message::Touch`: a phone's "Screen touch"): what they do (touch_gestures.rs) posted
//! through the injector as the Mac's own mouse and trackpad would post it: mouse events, a trackpad's continuous scroll
//! with its phases, its magnify and rotate gestures. Taken with the Accessibility permission the mouse needs too.

use std::time::Instant;

use queqiao_core::protocol::TouchPoint;

use crate::Injector;
use crate::mac::TrackpadGesture;
use crate::touch_gestures::{TouchAction, TouchGestures};

#[derive(Debug)]
pub struct Touch {
    gestures: TouchGestures,
}

impl Default for Touch {
    fn default() -> Self {
        Touch::new()
    }
}

impl Touch {
    pub fn new() -> Touch {
        Touch {
            gestures: TouchGestures::new(),
        }
    }

    /// Every Mac takes them (as a mouse and a trackpad).
    pub fn available() -> bool {
        true
    }

    /// The fingers now on the injector's screen (all of them, after each change, as `Message::Touch`; `cancel`: taken
    /// back by the viewer): what they do, posted. The first error, if any; what follows it is posted still.
    pub fn touch(
        &mut self,
        injector: &Injector,
        points: &[TouchPoint],
        cancel: bool,
    ) -> Result<(), String> {
        let screen = injector.screen();
        let size = (f64::from(screen.width), f64::from(screen.height));
        let actions = self.gestures.fingers(points, cancel, size, Instant::now());
        post(injector, actions)
    }

    /// Every finger lifted (`cancel`: as taken back, clicking nothing).
    pub fn lift_all(&mut self, injector: &Injector, cancel: bool) {
        let _ = post(injector, self.gestures.lift_all(cancel, Instant::now()));
    }
}

fn post(injector: &Injector, actions: Vec<TouchAction>) -> Result<(), String> {
    let mut first = Ok(());
    for action in actions {
        let posted = match action {
            TouchAction::Input(event) => injector.inject(&event),
            TouchAction::Scroll { dx, dy, phase } => injector.trackpad_scroll(dx, dy, phase),
            TouchAction::Magnify { by, phase } => {
                injector.trackpad_gesture(TrackpadGesture::Magnify, by, phase)
            }
            TouchAction::Rotate { degrees, phase } => {
                injector.trackpad_gesture(TrackpadGesture::Rotate, degrees, phase)
            }
        };
        if first.is_ok() {
            first = posted;
        }
    }
    first
}
