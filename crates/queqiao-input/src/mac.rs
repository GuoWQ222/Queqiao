//! Input on macOS: the viewer's mouse and keyboard as Quartz events posted where the hardware's enter (CGEventPost at
//! the HID event tap), with the API of Windows' `SendInput` injector.
//!
//! - Positions: the protocol's 0..=65535 across the captured screen land on that screen in macOS's global display
//!   coordinates, which are points with the main screen's top-left at 0,0 (a Retina screen of 2880x1800 pixels is
//!   1440x900 points). [`ScreenRect`] is in points here; a rect given in pixels is recognised by its screen and turned
//!   into points. [`cursor_position`] is in points too.
//! - Keys: scancodes become virtual key codes (`scancode.rs`). Each event carries the modifier flags of what the
//!   viewer holds down; Caps Lock is set through the HID system (a posted Caps Lock key would not change its state),
//!   to the viewer's state where it tells it (caps_lock.rs), and the events carry that state; media and sound keys go
//!   as system-defined events, as the keyboard's own do.
//! - A press carries its click count (double and triple clicks); a move with a button held is a drag; the wheel goes
//!   in lines for whole notches and in pixels for finer steps; a relative move (game mouse) carries its deltas.
//! - Every event carries [`INJECTED_MARK`] as its source's user data, so the local input block (block_mac.rs) lets
//!   ours through.
//! - A viewer's fingers (touch_mac.rs) also go as a trackpad's: a continuous scroll in pixels with its phases, and the
//!   magnify and rotate gestures (Quartz gesture events, which AppKit gives to the view under the pointer).
//! - Posting needs the Accessibility permission: without it macOS drops the events without a word, so it is checked
//!   and the events refused with a clear error. Keys and buttons still held when the injector goes are let go.

use std::ffi::c_int;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_application_services::{AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CGPoint};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGEvent,
    CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGGetActiveDisplayList, CGMouseButton, CGScrollEventUnit,
    CGWarpMouseCursorPosition,
};
use queqiao_core::protocol::{InputEvent, MouseButton};

use crate::ScreenRect;
use crate::caps_lock::CAPS_LOCK_SCANCODE;
use crate::mac_event::{
    ClickCounter, Scroll, caps_lock_flag, flags, held_flags, key_flags, modifier_flags,
};
use crate::scancode::{mac_keycode_from_scancode, mac_system_key, scancode_of_virtual_key};
use crate::touch_gestures::Phase;

/// The user data of every event Queqiao posts (its source's, set on the event too): "QQIN".
pub const INJECTED_MARK: i64 = 0x5151_494E;

/// Where System Settings shows the Accessibility list (for an "Open" button).
pub const ACCESSIBILITY_SETTINGS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

/// The error when the Accessibility permission is missing.
const NOT_TRUSTED: &str = "macOS does not let Queqiao control this Mac: allow it in System Settings > Privacy & Security > Accessibility (after an update, remove it there and add it again)";

/// The input test's key, F24 (scancode 0x76): no Mac has F21-F24, so it goes as virtual key 0x6C, a code no Mac
/// keyboard sends, which no program reacts to and whose state can still be read back.
const TEST_SCANCODE: u16 = 0x76;
const TEST_KEY: u16 = 0x6C;
const RETURN: u16 = 0x24;
const TAB: u16 = 0x30;

/// Quartz's gesture events, which a trackpad's pinch and turn arrive as (not in the public headers; WebKit's test tools
/// name them): the event type, and its fields: the HID event type, the zoom and rotation values, the type of the series
/// a start or end event opens or closes, the phase (`CGGesturePhase`'s values).
const GESTURE_EVENT: CGEventType = CGEventType(29);
const GESTURE_HID_TYPE: CGEventField = CGEventField(110);
const GESTURE_ZOOM_VALUE: CGEventField = CGEventField(113);
const GESTURE_ROTATION_VALUE: CGEventField = CGEventField(114);
const GESTURE_SERIES_TYPE: CGEventField = CGEventField(117);
const GESTURE_PHASE: CGEventField = CGEventField(132);
/// The HID system's event types for them: a rotation, a zoom, a gesture series' start and end.
const HID_ROTATION: i64 = 5;
const HID_ZOOM: i64 = 8;
const HID_SERIES_STARTED: i64 = 61;
const HID_SERIES_ENDED: i64 = 62;

/// A trackpad's two-finger gestures besides the scroll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackpadGesture {
    /// The value: the fraction the content's scale grows by (AppKit's magnification).
    Magnify,
    /// The value: degrees, counterclockwise positive (AppKit's rotation).
    Rotate,
}

/// A phase as Quartz's scroll and gesture phases have it (the same numbers for both).
fn quartz_phase(phase: Phase) -> i64 {
    match phase {
        Phase::Began => 1,
        Phase::Changed => 2,
        Phase::Ended => 4,
        Phase::Cancelled => 8,
    }
}

/// Whether macOS trusts this process to control the Mac (Accessibility). With `prompt`, macOS shows its own dialog
/// pointing to the setting when it does not (once per launch).
pub fn accessibility_trusted(prompt: bool) -> bool {
    if !prompt {
        return unsafe { AXIsProcessTrustedWithOptions(None) };
    }
    let key: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
    let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[CFBoolean::new(true)]);
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) }
}

/// The event source: Quartz objects may be used from any thread one at a time, which the injector's mutex ensures.
struct Source(CFRetained<CGEventSource>);

unsafe impl Send for Source {}

struct State {
    source: Source,
    /// Modifier keys the viewer holds down (virtual key codes).
    modifiers: Vec<u16>,
    /// Other keys it holds down.
    keys: Vec<u16>,
    /// Mouse buttons it holds down, by Quartz button number (0 left, 1 right, 2 middle, 3 and 4 the side buttons).
    buttons: [bool; 5],
    clicks: ClickCounter,
    /// Wheel pixels not sent yet (vertical, horizontal).
    wheel: (f64, f64),
    /// Accessibility granted, and when that was last asked.
    trusted: Option<(bool, Instant)>,
    /// The HID system's connection, for Caps Lock (opened when first needed).
    hid: Option<u32>,
    /// The viewer's Caps Lock, where it told it (`Message::CapsLock`), turned over by its Caps Lock presses since: the
    /// events posted carry it (mac_event.rs: `caps_lock_flag`).
    viewer_caps_lock: Option<bool>,
    /// Whether the viewer holds Caps Lock's key down (a Windows viewer repeats its press while held).
    caps_held: bool,
    /// Where this injector last put the pointer, and when (see [`pointer`]).
    posted: Option<(CGPoint, Instant)>,
    /// A trackpad scroll's fractions of a pixel not sent yet (sideways, down).
    trackpad: (f64, f64),
}

/// Injects input into the session this process runs in.
pub struct Injector {
    screen: ScreenRect,
    double_click: Duration,
    /// All screens together (points): relative moves stay inside.
    desktop: (f64, f64, f64, f64),
    state: Mutex<Option<State>>,
}

impl Injector {
    pub fn new(screen: ScreenRect) -> Self {
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).map(|source| {
            CGEventSource::set_user_data(Some(&source), INJECTED_MARK);
            // Posting would otherwise hold off the Mac's own mouse and keyboard for a quarter second each time.
            CGEventSource::set_local_events_suppression_interval(Some(&source), 0.0);
            Source(source)
        });
        let state = source.map(|source| State {
            source,
            modifiers: Vec::new(),
            keys: Vec::new(),
            buttons: [false; 5],
            clicks: ClickCounter::default(),
            wheel: (0.0, 0.0),
            trusted: None,
            hid: None,
            viewer_caps_lock: None,
            caps_held: false,
            posted: None,
            trackpad: (0.0, 0.0),
        });
        Injector {
            screen: in_points(screen),
            double_click: Duration::from_secs_f64(NSEvent::doubleClickInterval().clamp(0.1, 5.0)),
            desktop: desktop(),
            state: Mutex::new(state),
        }
    }

    /// How input goes, or why it cannot.
    pub fn describe(&self) -> String {
        match self.state.lock().as_deref() {
            Ok(Some(_)) if accessibility_trusted(false) => "Quartz events".into(),
            Ok(Some(_)) => format!("none ({NOT_TRUSTED})"),
            _ => "none (no event source)".into(),
        }
    }

    /// The screen positions map onto, in points.
    pub fn screen(&self) -> ScreenRect {
        self.screen
    }

    /// Injects one event; an error without the Accessibility permission or for a key a Mac does not have.
    pub fn inject(&self, event: &InputEvent) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "the injector broke".to_string())?;
        let state = guard.as_mut().ok_or("no event source to inject with")?;
        check_trusted(state)?;
        match *event {
            InputEvent::MouseMove { x, y } => {
                let at = self.point(x, y);
                self.mouse_move(state, at, None)
            }
            InputEvent::MouseDelta { dx, dy } => {
                let from = pointer(state);
                let (left, top, right, bottom) = self.desktop;
                let at = CGPoint::new(
                    (from.x + f64::from(dx)).clamp(left, (right - 1.0).max(left)),
                    (from.y + f64::from(dy)).clamp(top, (bottom - 1.0).max(top)),
                );
                self.mouse_move(state, at, Some((dx, dy)))
            }
            InputEvent::MouseButton { button, down } => self.mouse_button(state, button, down),
            InputEvent::Wheel { delta, horizontal } => wheel(state, delta, horizontal),
            InputEvent::Key {
                scancode,
                extended,
                down,
            } => key(state, scancode, extended, down),
        }
    }

    /// Two fingers moved together `dx`, `dy` points (right and down positive), as a trackpad's scroll in `phase`:
    /// continuous, in pixels, under the pointer. The content follows the fingers, as on a touch screen: wheel 1's
    /// positive moves it down, wheel 2's right (posted events are not turned around by the scroll direction setting).
    pub fn trackpad_scroll(&self, dx: f64, dy: f64, phase: Phase) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "the injector broke".to_string())?;
        let state = guard.as_mut().ok_or("no event source to inject with")?;
        check_trusted(state)?;
        // Whole pixels now, the fractions with the next; none kept past the gesture's end.
        let (x, y) = (state.trackpad.0 + dx, state.trackpad.1 + dy);
        let (sideways, down) = (x.trunc(), y.trunc());
        state.trackpad = match phase {
            Phase::Ended | Phase::Cancelled => (0.0, 0.0),
            Phase::Began | Phase::Changed => (x - sideways, y - down),
        };
        let event = CGEvent::new_scroll_wheel_event2(
            Some(&state.source.0),
            CGScrollEventUnit::Pixel,
            2,
            down as i32,
            sideways as i32,
            0,
        )
        .ok_or("no scroll event")?;
        let set = |field: CGEventField, value: i64| {
            CGEvent::set_integer_value_field(Some(&event), field, value)
        };
        set(CGEventField::ScrollWheelEventIsContinuous, 1);
        set(
            CGEventField::ScrollWheelEventScrollPhase,
            quartz_phase(phase),
        );
        set(CGEventField::ScrollWheelEventMomentumPhase, 0);
        CGEvent::set_location(Some(&event), pointer(state));
        CGEvent::set_flags(
            Some(&event),
            CGEventFlags(held_flags(&state.modifiers, caps(state))),
        );
        post(&event);
        Ok(())
    }

    /// A trackpad's magnify or rotate gesture (`value` as [`TrackpadGesture`] says) in `phase`, where the pointer is.
    /// Its beginning opens a gesture series and its end closes it, as a trackpad's (AppKit's beginGesture and
    /// endGesture).
    pub fn trackpad_gesture(
        &self,
        gesture: TrackpadGesture,
        value: f64,
        phase: Phase,
    ) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "the injector broke".to_string())?;
        let state = guard.as_mut().ok_or("no event source to inject with")?;
        check_trusted(state)?;
        let (kind, field) = match gesture {
            TrackpadGesture::Magnify => (HID_ZOOM, GESTURE_ZOOM_VALUE),
            TrackpadGesture::Rotate => (HID_ROTATION, GESTURE_ROTATION_VALUE),
        };
        let at = pointer(state);
        let flags = CGEventFlags(held_flags(&state.modifiers, caps(state)));
        let gesture_event = |hid_type: i64| -> Result<CFRetained<CGEvent>, String> {
            let event = CGEvent::new(Some(&state.source.0)).ok_or("no gesture event")?;
            CGEvent::set_type(Some(&event), GESTURE_EVENT);
            CGEvent::set_integer_value_field(Some(&event), GESTURE_HID_TYPE, hid_type);
            CGEvent::set_location(Some(&event), at);
            CGEvent::set_flags(Some(&event), flags);
            Ok(event)
        };
        let series = |hid_type: i64| -> Result<(), String> {
            let event = gesture_event(hid_type)?;
            CGEvent::set_integer_value_field(Some(&event), GESTURE_SERIES_TYPE, kind);
            post(&event);
            Ok(())
        };
        if phase == Phase::Began {
            series(HID_SERIES_STARTED)?;
        }
        let event = gesture_event(kind)?;
        CGEvent::set_double_value_field(Some(&event), field, value);
        CGEvent::set_integer_value_field(Some(&event), GESTURE_PHASE, quartz_phase(phase));
        post(&event);
        if matches!(phase, Phase::Ended | Phase::Cancelled) {
            series(HID_SERIES_ENDED)?;
        }
        Ok(())
    }

    /// Caps Lock made `on` (the viewer's, `Message::CapsLock`): the HID system's state set where it is the other way,
    /// nothing where it agrees; whether it changed. The events posted from now on carry the viewer's state, also where
    /// the HID system refused to change (letters come out as at the viewer).
    pub fn set_caps_lock(&self, on: bool) -> Result<bool, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "the injector broke".to_string())?;
        let state = guard.as_mut().ok_or("no event source to inject with")?;
        check_trusted(state)?;
        state.viewer_caps_lock = Some(on);
        set_caps_lock(state, on)
    }

    /// Types `text` as characters whatever the keyboard layout: each character as a key event carrying it
    /// (CGEventKeyboardSetUnicodeString), a line break as Return, a tab as Tab.
    pub fn type_text(&self, text: &str) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "the injector broke".to_string())?;
        let state = guard.as_mut().ok_or("no event source to inject with")?;
        check_trusted(state)?;
        for (index, c) in text.chars().enumerate() {
            let code = match c {
                '\n' => Some(RETURN),
                '\t' => Some(TAB),
                '\r' => continue,
                _ => None,
            };
            if let Some(code) = code {
                for down in [true, false] {
                    post_key(state, code, down, flags::NON_COALESCED)?;
                }
                continue;
            }
            let mut units = [0u16; 2];
            let units = c.encode_utf16(&mut units);
            for down in [true, false] {
                let event = CGEvent::new_keyboard_event(Some(&state.source.0), 0, down)
                    .ok_or("typing text: no key event")?;
                unsafe {
                    CGEvent::keyboard_set_unicode_string(
                        Some(&event),
                        units.len() as _,
                        units.as_ptr(),
                    )
                };
                // No modifiers: a held Command would turn the character into a shortcut.
                CGEvent::set_flags(Some(&event), CGEventFlags(flags::NON_COALESCED));
                post(&event);
            }
            // A breath now and then, so a long text does not overrun the program reading it.
            if index % 32 == 31 {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    }

    /// Lets go of every key and button the viewer still holds down here (the session ended, the viewer lost focus),
    /// those the system still sees down.
    pub fn release_held(&self) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let Some(state) = guard.as_mut() else {
            return;
        };
        let held = |code: u16| CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, code);
        for code in std::mem::take(&mut state.keys) {
            if held(code) {
                let _ = post_key(state, code, false, held_flags(&state.modifiers, false));
            }
        }
        for code in std::mem::take(&mut state.modifiers) {
            if held(code) {
                let _ = post_modifier(state, code, &[]);
            }
        }
        state.caps_held = false;
        for number in 0..state.buttons.len() {
            let button = CGMouseButton(number as u32);
            if state.buttons[number]
                && CGEventSource::button_state(CGEventSourceStateID::HIDSystemState, button)
            {
                let (_, up, _) = button_types(number as u32);
                let _ = post_mouse(state, up, current_location(), button, 0, 1);
            }
            state.buttons[number] = false;
        }
    }

    /// The point (in points) a protocol position stands for: like `ScreenRect::desktop_point`, but keeping the
    /// fraction (a Retina screen has two pixels per point).
    fn point(&self, x: u16, y: u16) -> CGPoint {
        let span =
            |size: u32, value: u16| f64::from(size.saturating_sub(1)) * f64::from(value) / 65535.0;
        CGPoint::new(
            f64::from(self.screen.left) + span(self.screen.width, x),
            f64::from(self.screen.top) + span(self.screen.height, y),
        )
    }

    fn mouse_move(
        &self,
        state: &mut State,
        at: CGPoint,
        delta: Option<(i16, i16)>,
    ) -> Result<(), String> {
        // With a button held, a move is a drag (the first held: left, right, then the others).
        let (kind, button) = match state.buttons.iter().position(|&held| held) {
            Some(number) => (button_types(number as u32).2, CGMouseButton(number as u32)),
            None => (CGEventType::MouseMoved, CGMouseButton::Left),
        };
        let event = CGEvent::new_mouse_event(Some(&state.source.0), kind, at, button)
            .ok_or("no mouse event")?;
        CGEvent::set_flags(
            Some(&event),
            CGEventFlags(held_flags(&state.modifiers, caps(state))),
        );
        if let Some((dx, dy)) = delta {
            // Games read the movement, not the position (which macOS keeps still while a game holds the pointer).
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::MouseEventDeltaX,
                i64::from(dx),
            );
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::MouseEventDeltaY,
                i64::from(dy),
            );
        }
        post(&event);
        state.posted = Some((at, Instant::now()));
        Ok(())
    }

    fn mouse_button(
        &self,
        state: &mut State,
        button: MouseButton,
        down: bool,
    ) -> Result<(), String> {
        let number: u32 = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
            MouseButton::X1 => 3,
            MouseButton::X2 => 4,
        };
        let at = pointer(state);
        let (press, release, _) = button_types(number);
        let clicks = if down {
            state
                .clicks
                .press(number, (at.x, at.y), Instant::now(), self.double_click)
        } else {
            state.clicks.current()
        };
        state.buttons[number as usize] = down;
        let kind = if down { press } else { release };
        post_mouse(state, kind, at, CGMouseButton(number), number, clicks)
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_held();
        if let Ok(Some(state)) = self.state.get_mut().map(Option::take)
            && let Some(connect) = state.hid
        {
            let _ = objc2_io_kit::IOServiceClose(connect);
        }
    }
}

/// The press, release and drag event types of a Quartz button number.
fn button_types(number: u32) -> (CGEventType, CGEventType, CGEventType) {
    match number {
        0 => (
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGEventType::LeftMouseDragged,
        ),
        1 => (
            CGEventType::RightMouseDown,
            CGEventType::RightMouseUp,
            CGEventType::RightMouseDragged,
        ),
        _ => (
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
            CGEventType::OtherMouseDragged,
        ),
    }
}

fn post_mouse(
    state: &State,
    kind: CGEventType,
    at: CGPoint,
    button: CGMouseButton,
    number: u32,
    clicks: i64,
) -> Result<(), String> {
    let event = CGEvent::new_mouse_event(Some(&state.source.0), kind, at, button)
        .ok_or("no mouse event")?;
    CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventClickState, clicks);
    CGEvent::set_integer_value_field(
        Some(&event),
        CGEventField::MouseEventButtonNumber,
        i64::from(number),
    );
    CGEvent::set_flags(
        Some(&event),
        CGEventFlags(held_flags(&state.modifiers, caps(state))),
    );
    post(&event);
    Ok(())
}

fn wheel(state: &mut State, delta: i16, horizontal: bool) -> Result<(), String> {
    let pending = if horizontal {
        &mut state.wheel.1
    } else {
        &mut state.wheel.0
    };
    let Some(scroll) = crate::mac_event::scroll(delta, pending) else {
        return Ok(());
    };
    let (unit, amount) = match scroll {
        Scroll::Lines(lines) => (CGScrollEventUnit::Line, lines),
        Scroll::Pixels(pixels) => (CGScrollEventUnit::Pixel, pixels),
    };
    // Wheel 1 is vertical (positive: up), wheel 2 horizontal (positive: left, where Windows' is right).
    let (vertical, sideways) = if horizontal {
        (0, -amount)
    } else {
        (amount, 0)
    };
    let event =
        CGEvent::new_scroll_wheel_event2(Some(&state.source.0), unit, 2, vertical, sideways, 0)
            .ok_or("no wheel event")?;
    // Under the pointer where this injector put it (the window server may not have moved it yet).
    CGEvent::set_location(Some(&event), pointer(state));
    CGEvent::set_flags(
        Some(&event),
        CGEventFlags(held_flags(&state.modifiers, caps(state))),
    );
    post(&event);
    Ok(())
}

fn key(state: &mut State, scancode: u16, extended: bool, down: bool) -> Result<(), String> {
    if let Some(kind) = mac_system_key(scancode, extended) {
        return post_system_key(kind, down);
    }
    if scancode == CAPS_LOCK_SCANCODE && !extended {
        if !crate::turns_caps_lock_over(scancode, extended, down, &mut state.caps_held) {
            return Ok(());
        }
        // The viewer's state turned over where it told it (this Mac's may have been out of step), else this Mac's.
        let on = match state.viewer_caps_lock {
            Some(viewer) => !viewer,
            None => !hid_caps_lock(hid_connection(state)?)?,
        };
        if let Some(viewer) = state.viewer_caps_lock.as_mut() {
            *viewer = on;
        }
        return set_caps_lock(state, on).map(|_| ());
    }
    let code = match mac_keycode_from_scancode(scancode, extended) {
        Some(code) => code,
        None if scancode == TEST_SCANCODE && !extended => TEST_KEY,
        None => {
            return Err(format!(
                "no key for scancode {scancode:#x}{} on a Mac",
                if extended { " (E0)" } else { "" }
            ));
        }
    };
    if modifier_flags(code).is_some() {
        if down {
            if !state.modifiers.contains(&code) {
                state.modifiers.push(code);
            }
        } else {
            state.modifiers.retain(|&held| held != code);
        }
        let held = state.modifiers.clone();
        return post_modifier(state, code, &held);
    }
    if down {
        if !state.keys.contains(&code) {
            state.keys.push(code);
        }
    } else {
        state.keys.retain(|&held| held != code);
    }
    let flags = held_flags(&state.modifiers, caps(state)) | key_flags(code);
    post_key(state, code, down, flags)
}

fn post_key(state: &State, code: u16, down: bool, flags: u64) -> Result<(), String> {
    let event =
        CGEvent::new_keyboard_event(Some(&state.source.0), code, down).ok_or("no key event")?;
    CGEvent::set_flags(Some(&event), CGEventFlags(flags));
    post(&event);
    Ok(())
}

/// A modifier key as a real keyboard sends it: a flags-changed event carrying the modifiers now held.
fn post_modifier(state: &State, code: u16, held: &[u16]) -> Result<(), String> {
    let down = held.contains(&code);
    let event =
        CGEvent::new_keyboard_event(Some(&state.source.0), code, down).ok_or("no key event")?;
    CGEvent::set_type(Some(&event), CGEventType::FlagsChanged);
    CGEvent::set_flags(Some(&event), CGEventFlags(held_flags(held, caps(state))));
    post(&event);
    Ok(())
}

/// A media or sound key (`NX_KEYTYPE_*`) as the keyboard sends it: a system-defined event of subtype 8 (auxiliary
/// control button) whose data holds the key and whether it went down (0xA) or up (0xB).
fn post_system_key(kind: u8, down: bool) -> Result<(), String> {
    let state: isize = if down { 0xA } else { 0xB };
    let data = (isize::from(kind) << 16) | (state << 8);
    let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::SystemDefined,
        CGPoint::new(0.0, 0.0),
        NSEventModifierFlags((state as usize) << 8),
        0.0,
        0,
        None,
        8,
        data,
        -1,
    )
    .and_then(|event| event.CGEvent())
    .ok_or("no media key event")?;
    post(&event);
    Ok(())
}

/// The HID system's connection, for Caps Lock (opened the first time).
fn hid_connection(state: &mut State) -> Result<u32, String> {
    if let Some(connect) = state.hid {
        return Ok(connect);
    }
    let connect = open_hid_system().ok_or("Caps Lock: no connection to the HID system")?;
    state.hid = Some(connect);
    Ok(connect)
}

/// Caps Lock's state as the HID system has it.
fn hid_caps_lock(connect: u32) -> Result<bool, String> {
    use objc2_io_kit::{IOHIDGetModifierLockState, kIOHIDCapsLockState};
    let mut on = false;
    let read = unsafe { IOHIDGetModifierLockState(connect, kIOHIDCapsLockState as c_int, &mut on) };
    if read != 0 {
        return Err(format!("Caps Lock: its state unreadable ({read:#x})"));
    }
    Ok(on)
}

/// Caps Lock's state through the HID system made `on` where it is the other way (never turned over when it already
/// is); whether it changed.
fn set_caps_lock(state: &mut State, on: bool) -> Result<bool, String> {
    use objc2_io_kit::{IOHIDSetModifierLockState, kIOHIDCapsLockState};
    let connect = hid_connection(state)?;
    if hid_caps_lock(connect)? == on {
        return Ok(false);
    }
    match IOHIDSetModifierLockState(connect, kIOHIDCapsLockState as c_int, on) {
        0 => Ok(true),
        error => Err(format!("Caps Lock: not changed ({error:#x})")),
    }
}

/// A connection to the IOHIDSystem service (for the lock keys' state).
fn open_hid_system() -> Option<u32> {
    unsafe extern "C" {
        // Not in objc2-io-kit (it takes the matching dictionary's reference, which bindings leave out).
        fn IOServiceGetMatchingService(main_port: u32, matching: *const std::ffi::c_void) -> u32;
        // This task's port (what mach_task_self() returns; libc's is deprecated in favour of another crate).
        static mach_task_self_: u32;
    }
    let matching = unsafe { objc2_io_kit::IOServiceMatching(c"IOHIDSystem".as_ptr()) }?;
    // The default main port (kIOMainPortDefault) is 0; the service takes the dictionary's reference.
    let matching = CFRetained::into_raw(matching).as_ptr() as *const std::ffi::c_void;
    let service = unsafe { IOServiceGetMatchingService(0, matching) };
    if service == 0 {
        return None;
    }
    let mut connect = 0;
    let opened = unsafe {
        objc2_io_kit::IOServiceOpen(
            service,
            mach_task_self_,
            objc2_io_kit::kIOHIDParamConnectType,
            &mut connect,
        )
    };
    let _ = objc2_io_kit::IOObjectRelease(service);
    (opened == 0).then_some(connect)
}

/// Whether Caps Lock is on now (the HID system's state, the Mac's own keyboard included).
fn caps_lock_on() -> bool {
    CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState).0 & flags::CAPS_LOCK != 0
}

/// Whether the events posted carry Caps Lock's flag: the viewer's state where it told it, else this Mac's.
fn caps(state: &State) -> bool {
    caps_lock_flag(state.viewer_caps_lock, caps_lock_on)
}

/// Whether Caps Lock is on at this Mac now, for a viewer to tell that PC (`Message::CapsLock`).
pub fn caps_lock_state() -> Option<bool> {
    Some(caps_lock_on())
}

/// Refuses while the Accessibility permission is missing (asked again every few seconds, as it can be granted or
/// taken away while a session runs).
fn check_trusted(state: &mut State) -> Result<(), String> {
    let recheck = match state.trusted {
        Some((true, at)) => at.elapsed() > Duration::from_secs(10),
        Some((false, at)) => at.elapsed() > Duration::from_secs(2),
        None => true,
    };
    if recheck {
        state.trusted = Some((accessibility_trusted(false), Instant::now()));
    }
    match state.trusted {
        Some((true, _)) => Ok(()),
        _ => Err(NOT_TRUSTED.into()),
    }
}

/// Posts an event where the hardware's enter, marked as Queqiao's.
fn post(event: &CGEvent) {
    CGEvent::set_integer_value_field(
        Some(event),
        CGEventField::EventSourceUserData,
        INJECTED_MARK,
    );
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
}

/// How long a position this injector posted is taken over the system's own idea of the pointer.
const POSTED_FRESH: Duration = Duration::from_millis(500);

/// Where the viewer's pointer is: where this injector last put it, if that was just now, else where the system has
/// it. Posted events are queued, so the system's place can still be the old one right after a move: a click sent at
/// once after its move would land there, outside what the viewer clicked (seen in the CI's session test).
fn pointer(state: &State) -> CGPoint {
    match state.posted {
        Some((at, when)) if when.elapsed() < POSTED_FRESH => at,
        _ => current_location(),
    }
}

/// The bounding box of all active screens (left, top, right, bottom), in points.
fn desktop() -> (f64, f64, f64, f64) {
    screens()
        .iter()
        .map(|screen| {
            let (x, y, w, h) = screen.bounds;
            (x, y, x + w, y + h)
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
        .unwrap_or((0.0, 0.0, f64::from(u16::MAX), f64::from(u16::MAX)))
}

/// The pointer's place now, in points.
fn current_location() -> CGPoint {
    CGEvent::new(None)
        .map(|event| CGEvent::location(Some(&event)))
        .unwrap_or(CGPoint::new(0.0, 0.0))
}

/// An active screen: its bounds in points and its size in pixels.
struct Screen {
    bounds: (f64, f64, f64, f64),
    pixels: (usize, usize),
}

fn screens() -> Vec<Screen> {
    let mut ids = [0 as CGDirectDisplayID; 32];
    let mut count = 0u32;
    let listed = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if listed.0 != 0 {
        return Vec::new();
    }
    ids[..(count as usize).min(ids.len())]
        .iter()
        .map(|&id| {
            let bounds = CGDisplayBounds(id);
            let pixels = CGDisplayCopyDisplayMode(id)
                .map(|mode| {
                    (
                        CGDisplayMode::pixel_width(Some(&mode)),
                        CGDisplayMode::pixel_height(Some(&mode)),
                    )
                })
                .unwrap_or((0, 0));
            Screen {
                bounds: (
                    bounds.origin.x,
                    bounds.origin.y,
                    bounds.size.width,
                    bounds.size.height,
                ),
                pixels,
            }
        })
        .collect()
}

/// The screen `rect` stands for, in points: as given when it is a screen's bounds in points, else the screen whose
/// pixel size (and place, in points or in pixels) it has, else one it shows evenly scaled at its place scaled the same
/// (a screen captured at another size than its own pixels: a Super Screen macOS draws larger than the viewer's size).
fn in_points(rect: ScreenRect) -> ScreenRect {
    let near = |a: f64, b: i64| (a - b as f64).abs() < 1.0;
    let list = screens();
    let found = list
        .iter()
        .find(|screen| {
            let (x, y, w, h) = screen.bounds;
            let (pw, ph) = screen.pixels;
            let scale = if w > 0.0 { pw as f64 / w } else { 1.0 };
            let place = (near(x, rect.left.into()) && near(y, rect.top.into()))
                || (near(x * scale, rect.left.into()) && near(y * scale, rect.top.into()));
            let size = (near(w, rect.width.into()) && near(h, rect.height.into()))
                || (pw == rect.width as usize && ph == rect.height as usize);
            place && size
        })
        .or_else(|| {
            list.iter().find(|screen| {
                let (x, y, w, h) = screen.bounds;
                if w <= 0.0 || h <= 0.0 {
                    return false;
                }
                let per_point = f64::from(rect.width) / w;
                near(h * per_point, rect.height.into())
                    && near(x * per_point, rect.left.into())
                    && near(y * per_point, rect.top.into())
            })
        });
    match found {
        Some(Screen {
            bounds: (x, y, w, h),
            ..
        }) => ScreenRect {
            left: x.round() as i32,
            top: y.round() as i32,
            width: w.round() as u32,
            height: h.round() as u32,
        },
        None => rect,
    }
}

/// The mouse pointer's place, in points.
pub fn cursor_position() -> (i32, i32) {
    let at = current_location();
    (at.x.round() as i32, at.y.round() as i32)
}

/// Moves the pointer (to put it back after an input test), in points.
pub fn set_cursor_position(x: i32, y: i32) {
    let _ = CGWarpMouseCursorPosition(CGPoint::new(f64::from(x), f64::from(y)));
}

/// True while the key with this Windows virtual-key code is down (injected keys count): the agent's input test asks
/// about F24 (0x87), posted here as [`TEST_KEY`].
pub fn key_is_down(virtual_key: u16) -> bool {
    let Some((scancode, extended)) = scancode_of_virtual_key(virtual_key) else {
        return false;
    };
    let code = match mac_keycode_from_scancode(scancode, extended) {
        Some(code) => code,
        None if scancode == TEST_SCANCODE && !extended => TEST_KEY,
        None => return false,
    };
    CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, code)
        || CGEventSource::key_state(CGEventSourceStateID::CombinedSessionState, code)
}
