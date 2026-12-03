//! Touch on Windows (8 and later): the viewer's fingers (`Message::Touch`, a phone's tablet touch mode) as touch
//! contacts injected with `InjectTouchInput`, so this PC's programs take them as from a touch screen: taps, pinches
//! and swipes in programs made for touch, Windows' own edge swipes, the touch keyboard.
//!
//! Each injection names every finger down: a new one going down, the others moving (an unchanged position too), and
//! those the viewer no longer has going up. Windows numbers its contacts from 0 below the count given to
//! `InitializeTouchInjection`; the viewer's numbers are mapped onto those. Written without a Windows PC at hand
//! (2026-12-03): needs a check there.

use crate::ScreenRect;
use queqiao_core::protocol::{MAX_TOUCH_POINTS, TouchPoint};
use std::sync::OnceLock;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Input::Pointer::{
    InitializeTouchInjection, InjectTouchInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
    POINTER_FLAGS, POINTER_INFO, POINTER_TOUCH_INFO, TOUCH_FEEDBACK_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PT_TOUCH, TOUCH_FLAG_NONE, TOUCH_MASK_CONTACTAREA, TOUCH_MASK_ORIENTATION, TOUCH_MASK_PRESSURE,
};

/// Windows' touch injection made ready for this process, once (false: this Windows refused it).
fn ready() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        unsafe { InitializeTouchInjection(MAX_TOUCH_POINTS as u32, TOUCH_FEEDBACK_DEFAULT) }.is_ok()
    })
}

/// A finger down on this PC: the viewer's number for it, Windows' (below `MAX_TOUCH_POINTS`), where it is.
#[derive(Clone, Copy)]
struct Contact {
    id: u8,
    slot: u32,
    at: (i32, i32),
}

/// The viewer's fingers on this PC for one session; lifted when it ends.
pub struct Touch {
    down: Vec<Contact>,
}

impl Default for Touch {
    fn default() -> Self {
        Self::new()
    }
}

impl Touch {
    pub fn new() -> Touch {
        Touch { down: Vec::new() }
    }

    /// Whether this PC takes touch input from Queqiao.
    pub fn available() -> bool {
        ready()
    }

    /// The viewer's fingers now, on `screen` (`Message::Touch`).
    pub fn touch(
        &mut self,
        screen: ScreenRect,
        points: &[TouchPoint],
        cancel: bool,
    ) -> Result<(), String> {
        if !ready() {
            return Err("this Windows takes no touch input (InitializeTouchInjection)".into());
        }
        if cancel {
            self.lift_all(true);
            return Ok(());
        }
        let mut frame = Vec::with_capacity(MAX_TOUCH_POINTS * 2);
        let mut next = Vec::with_capacity(MAX_TOUCH_POINTS);
        // Those gone up first (at their last place), then the others moving and the new ones down.
        for contact in &self.down {
            if !points.iter().any(|point| point.id == contact.id) {
                frame.push(info(contact, POINTER_FLAG_UP));
            }
        }
        for point in points.iter().take(MAX_TOUCH_POINTS) {
            if next.iter().any(|c: &Contact| c.id == point.id) {
                continue;
            }
            let at = screen.desktop_point(point.x, point.y);
            if let Some(contact) = self.down.iter().find(|c| c.id == point.id) {
                let moved = Contact { at, ..*contact };
                frame.push(info(
                    &moved,
                    POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                ));
                next.push(moved);
                continue;
            }
            // A new finger: Windows' lowest number not in this injection.
            let Some(slot) = (0..MAX_TOUCH_POINTS as u32).find(|slot| {
                !self.down.iter().any(|c| c.slot == *slot) && !next.iter().any(|c| c.slot == *slot)
            }) else {
                continue;
            };
            let contact = Contact {
                id: point.id,
                slot,
                at,
            };
            frame.push(info(
                &contact,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ));
            next.push(contact);
        }
        if frame.is_empty() {
            return Ok(());
        }
        match unsafe { InjectTouchInput(&frame) } {
            Ok(()) => {
                self.down = next;
                Ok(())
            }
            Err(error) => {
                // Windows' contacts and ours may differ now: all of them let go, the next touch starts anew.
                self.lift_all(true);
                Err(format!("InjectTouchInput: {}", error.message()))
            }
        }
    }

    /// Every finger lifted (`cancel`: without effect, as when the system takes a gesture).
    pub fn lift_all(&mut self, cancel: bool) {
        if self.down.is_empty() {
            return;
        }
        let flags = if cancel {
            POINTER_FLAG_UP | POINTER_FLAG_CANCELED
        } else {
            POINTER_FLAG_UP
        };
        let frame: Vec<POINTER_TOUCH_INFO> = self.down.iter().map(|c| info(c, flags)).collect();
        let _ = unsafe { InjectTouchInput(&frame) };
        self.down.clear();
    }
}

impl Drop for Touch {
    fn drop(&mut self) {
        self.lift_all(true);
    }
}

/// One contact of an injection: a fingertip's area (4 by 4 pixels), straight up, middle pressure.
fn info(contact: &Contact, flags: POINTER_FLAGS) -> POINTER_TOUCH_INFO {
    let (x, y) = contact.at;
    POINTER_TOUCH_INFO {
        pointerInfo: POINTER_INFO {
            pointerType: PT_TOUCH,
            pointerId: contact.slot,
            pointerFlags: flags,
            ptPixelLocation: POINT { x, y },
            ..Default::default()
        },
        touchFlags: TOUCH_FLAG_NONE,
        touchMask: TOUCH_MASK_CONTACTAREA | TOUCH_MASK_ORIENTATION | TOUCH_MASK_PRESSURE,
        rcContact: RECT {
            left: x - 2,
            top: y - 2,
            right: x + 2,
            bottom: y + 2,
        },
        orientation: 90,
        pressure: 512,
        ..Default::default()
    }
}
