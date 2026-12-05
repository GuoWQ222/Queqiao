//! This Mac's game controllers, as Apple's GameController framework reads them: the desktop viewer plays them on that
//! PC (`Message::Gamepad`), as xinput.rs does on Windows. Every controller with the extended gamepad profile (Xbox,
//! PlayStation and MFi controllers, and the others macOS knows) keeps a slot (0 to 3) while it is connected; a new one
//! takes the first free slot. Its buttons and sticks are read as XInput's (`GamepadState`): A, B, X and Y where an
//! Xbox controller has them (the framework's buttonA is the bottom face button, on a PlayStation controller too), the
//! menu button as Start, the options button as Back, the home button as the Xbox button. macOS gives a program its
//! controllers' input only while it is the active application, which is what the viewer wants anyway: when another
//! program is in front, pads.rs lets go of everything on that PC.

use queqiao_core::protocol::{GamepadState, gamepad};

/// What a controller's elements read now, as the framework gives them: buttons pressed or not, triggers 0 to 1,
/// sticks -1 to 1 each way (up and right positive, as XInput).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadReading {
    pub a: bool,
    pub b: bool,
    pub x: bool,
    pub y: bool,
    pub left_shoulder: bool,
    pub right_shoulder: bool,
    pub left_thumb: bool,
    pub right_thumb: bool,
    pub menu: bool,
    pub options: bool,
    pub home: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub left_trigger: f32,
    pub right_trigger: f32,
    pub left_x: f32,
    pub left_y: f32,
    pub right_x: f32,
    pub right_y: f32,
}

/// A reading as XInput's state: sticks to -32767..32767, triggers to 0..255 (a value out of range is held at its
/// end; one that is not a number reads as 0).
pub fn gamepad_state(reading: &PadReading) -> GamepadState {
    let axis = |value: f32| (value.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    let trigger = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let buttons = [
        (reading.up, gamepad::DPAD_UP),
        (reading.down, gamepad::DPAD_DOWN),
        (reading.left, gamepad::DPAD_LEFT),
        (reading.right, gamepad::DPAD_RIGHT),
        (reading.menu, gamepad::START),
        (reading.options, gamepad::BACK),
        (reading.left_thumb, gamepad::LEFT_THUMB),
        (reading.right_thumb, gamepad::RIGHT_THUMB),
        (reading.left_shoulder, gamepad::LEFT_SHOULDER),
        (reading.right_shoulder, gamepad::RIGHT_SHOULDER),
        (reading.home, gamepad::GUIDE),
        (reading.a, gamepad::A),
        (reading.b, gamepad::B),
        (reading.x, gamepad::X),
        (reading.y, gamepad::Y),
    ]
    .iter()
    .filter(|(down, _)| *down)
    .fold(0, |buttons, (_, bit)| buttons | bit);
    GamepadState {
        buttons,
        left_trigger: trigger(reading.left_trigger),
        right_trigger: trigger(reading.right_trigger),
        left_x: axis(reading.left_x),
        left_y: axis(reading.left_y),
        right_x: axis(reading.right_x),
        right_y: axis(reading.right_y),
    }
}

#[cfg(target_os = "macos")]
pub use mac::{GameControllers, foreground_is_ours};

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use objc2::msg_send;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject};
    use queqiao_core::protocol::{GamepadState, MAX_GAMEPADS};

    use super::{PadReading, gamepad_state};

    const SLOTS: usize = MAX_GAMEPADS as usize;

    // GameController.framework, linked (and so loaded) through one of its constants, read when the controllers are
    // first looked for; its classes are looked up by name at run time.
    #[link(name = "GameController", kind = "framework")]
    unsafe extern "C" {
        static GCControllerDidConnectNotification: *const c_void;
    }

    /// The controllers in their slots (each a GCController with the extended gamepad profile). Made and used on one
    /// thread (the viewer's controller thread), within an autorelease pool for each look and read.
    pub struct GameControllers {
        slots: [Option<Retained<AnyObject>>; SLOTS],
    }

    impl GameControllers {
        /// The framework, where this Mac has it (macOS 11 and later always do).
        pub fn load() -> Option<GameControllers> {
            // SAFETY: the framework's constant, an NSString pointer set when it is loaded.
            if unsafe { GCControllerDidConnectNotification }.is_null() {
                return None;
            }
            AnyClass::get(c"GCController")?;
            Some(GameControllers {
                slots: Default::default(),
            })
        }

        /// Looks at the controllers connected now: each one already here keeps its slot, a new one takes the first
        /// free slot (one past the fourth waits for a free one), and a slot whose controller went is emptied.
        pub fn look(&mut self) {
            autoreleasepool(|_| {
                let Some(class) = AnyClass::get(c"GCController") else {
                    return;
                };
                // SAFETY: +[GCController controllers] returns an NSArray of GCController (possibly empty).
                let list: Option<Retained<AnyObject>> = unsafe { msg_send![class, controllers] };
                let mut connected: Vec<Retained<AnyObject>> = Vec::new();
                if let Some(list) = list {
                    // SAFETY: NSArray's count and objectAtIndex: within the count.
                    let count: usize = unsafe { msg_send![&*list, count] };
                    for index in 0..count {
                        let controller: Option<Retained<AnyObject>> =
                            unsafe { msg_send![&*list, objectAtIndex: index] };
                        if let Some(controller) = controller
                            && extended_gamepad(&controller).is_some()
                        {
                            connected.push(controller);
                        }
                    }
                }
                let same = |a: &Retained<AnyObject>, b: &Retained<AnyObject>| {
                    Retained::as_ptr(a) == Retained::as_ptr(b)
                };
                for slot in &mut self.slots {
                    if slot
                        .as_ref()
                        .is_some_and(|kept| !connected.iter().any(|now| same(now, kept)))
                    {
                        *slot = None;
                    }
                }
                for controller in connected {
                    if self
                        .slots
                        .iter()
                        .flatten()
                        .any(|kept| same(kept, &controller))
                    {
                        continue;
                    }
                    if let Some(free) = self.slots.iter_mut().find(|slot| slot.is_none()) {
                        *free = Some(controller);
                    }
                }
            });
        }

        /// The controller in slot `slot` (0 to 3) as it is now, None when the slot is empty.
        pub fn read(&self, slot: u8) -> Option<GamepadState> {
            read_controller(self.slots.get(usize::from(slot))?.as_ref()?)
        }
    }

    /// A GCController as it is now (None: it has no extended gamepad profile).
    pub(super) fn read_controller(controller: &AnyObject) -> Option<GamepadState> {
        autoreleasepool(|_| {
            let pad = extended_gamepad(controller)?;
            Some(gamepad_state(&reading(&pad)))
        })
    }

    /// The controller's extended gamepad profile, if it has one.
    fn extended_gamepad(controller: &AnyObject) -> Option<Retained<AnyObject>> {
        // SAFETY: -[GCController extendedGamepad] returns a GCExtendedGamepad or nil.
        unsafe { msg_send![controller, extendedGamepad] }
    }

    /// Whether a GCControllerButtonInput is pressed (no button: not).
    fn pressed(button: Option<Retained<AnyObject>>) -> bool {
        // SAFETY: -[GCControllerButtonInput isPressed] returns a BOOL.
        button.is_some_and(|button| unsafe { msg_send![&*button, isPressed] })
    }

    /// A GCControllerButtonInput's or GCControllerAxisInput's value (none: 0).
    fn value(element: Option<Retained<AnyObject>>) -> f32 {
        // SAFETY: both classes' -value returns a float.
        element.map_or(0.0, |element| unsafe { msg_send![&*element, value] })
    }

    /// A GCControllerDirectionPad's two axes (none: centred).
    fn stick(pad: Option<Retained<AnyObject>>) -> (f32, f32) {
        let Some(pad) = pad else {
            return (0.0, 0.0);
        };
        // SAFETY: -xAxis and -yAxis return the direction pad's GCControllerAxisInput.
        unsafe {
            (
                value(msg_send![&*pad, xAxis]),
                value(msg_send![&*pad, yAxis]),
            )
        }
    }

    /// Every element of a GCExtendedGamepad (all of them are there from macOS 11, the programs' oldest; those a
    /// controller lacks are nil, read as not pressed).
    fn reading(pad: &AnyObject) -> PadReading {
        // SAFETY: each selector is a GCExtendedGamepad property returning its element (or nil).
        unsafe {
            let dpad: Option<Retained<AnyObject>> = msg_send![pad, dpad];
            let direction = |name: fn(&AnyObject) -> Option<Retained<AnyObject>>| {
                pressed(dpad.as_deref().and_then(name))
            };
            let (left_x, left_y) = stick(msg_send![pad, leftThumbstick]);
            let (right_x, right_y) = stick(msg_send![pad, rightThumbstick]);
            PadReading {
                a: pressed(msg_send![pad, buttonA]),
                b: pressed(msg_send![pad, buttonB]),
                x: pressed(msg_send![pad, buttonX]),
                y: pressed(msg_send![pad, buttonY]),
                left_shoulder: pressed(msg_send![pad, leftShoulder]),
                right_shoulder: pressed(msg_send![pad, rightShoulder]),
                left_thumb: pressed(msg_send![pad, leftThumbstickButton]),
                right_thumb: pressed(msg_send![pad, rightThumbstickButton]),
                menu: pressed(msg_send![pad, buttonMenu]),
                options: pressed(msg_send![pad, buttonOptions]),
                home: pressed(msg_send![pad, buttonHome]),
                up: direction(|d| msg_send![d, up]),
                down: direction(|d| msg_send![d, down]),
                left: direction(|d| msg_send![d, left]),
                right: direction(|d| msg_send![d, right]),
                left_trigger: value(msg_send![pad, leftTrigger]),
                right_trigger: value(msg_send![pad, rightTrigger]),
                left_x,
                left_y,
                right_x,
                right_y,
            }
        }
    }

    /// Whether this program is the active application (a window of it is in front).
    pub fn foreground_is_ours() -> bool {
        autoreleasepool(|_| {
            let Some(class) = AnyClass::get(c"NSRunningApplication") else {
                return false;
            };
            // SAFETY: +[NSRunningApplication currentApplication] and -isActive (a BOOL).
            let app: Option<Retained<AnyObject>> = unsafe { msg_send![class, currentApplication] };
            app.is_some_and(|app| unsafe { msg_send![&*app, isActive] })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_becomes_xinputs_state() {
        assert_eq!(
            gamepad_state(&PadReading::default()),
            GamepadState::default()
        );
        let reading = PadReading {
            a: true,
            y: true,
            menu: true,
            options: true,
            home: true,
            up: true,
            right: true,
            left_shoulder: true,
            right_thumb: true,
            left_trigger: 1.0,
            right_trigger: 0.5,
            left_x: -1.0,
            left_y: 1.0,
            right_x: 0.25,
            right_y: -0.5,
            ..PadReading::default()
        };
        let state = gamepad_state(&reading);
        assert_eq!(
            state.buttons,
            gamepad::A
                | gamepad::Y
                | gamepad::START
                | gamepad::BACK
                | gamepad::GUIDE
                | gamepad::DPAD_UP
                | gamepad::DPAD_RIGHT
                | gamepad::LEFT_SHOULDER
                | gamepad::RIGHT_THUMB
        );
        assert_eq!((state.left_trigger, state.right_trigger), (255, 128));
        assert_eq!((state.left_x, state.left_y), (-32767, 32767));
        assert_eq!((state.right_x, state.right_y), (8192, -16384));
    }

    #[test]
    fn values_out_of_range_are_held_at_their_ends() {
        let state = gamepad_state(&PadReading {
            left_trigger: 1.7,
            right_trigger: -0.2,
            left_x: 3.0,
            right_y: f32::NAN,
            ..PadReading::default()
        });
        assert_eq!((state.left_trigger, state.right_trigger), (255, 0));
        assert_eq!((state.left_x, state.right_y), (32767, 0));
    }

    /// The framework's own controller for tests (not connected, its elements set here), read as a real one is.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_frameworks_controller_is_read_as_xinputs() {
        use objc2::msg_send;
        use objc2::rc::Retained;
        use objc2::runtime::{AnyClass, AnyObject};

        let mut controllers = GameControllers::load().expect("GameController.framework");
        controllers.look();
        let class = AnyClass::get(c"GCController").expect("GCController");
        // SAFETY: +[GCController controllerWithExtendedGamepad] (macOS 10.15) and the elements' setters, each property
        // of a GCExtendedGamepad.
        unsafe {
            let controller: Retained<AnyObject> = msg_send![class, controllerWithExtendedGamepad];
            assert_eq!(
                super::mac::read_controller(&controller),
                Some(GamepadState::default())
            );
            let pad: Retained<AnyObject> = msg_send![&*controller, extendedGamepad];
            let element = |name: fn(&AnyObject) -> Retained<AnyObject>| name(&pad);
            let _: () = msg_send![&*element(|p| msg_send![p, buttonA]), setValue: 1.0f32];
            let _: () = msg_send![&*element(|p| msg_send![p, buttonY]), setValue: 1.0f32];
            let _: () = msg_send![&*element(|p| msg_send![p, buttonMenu]), setValue: 1.0f32];
            let _: () = msg_send![&*element(|p| msg_send![p, rightShoulder]), setValue: 1.0f32];
            let _: () = msg_send![&*element(|p| msg_send![p, leftTrigger]), setValue: 0.5f32];
            let _: () = msg_send![&*element(|p| msg_send![p, dpad]), setValueForXAxis: -1.0f32, yAxis: 1.0f32];
            let _: () = msg_send![&*element(|p| msg_send![p, leftThumbstick]), setValueForXAxis: 1.0f32, yAxis: -0.5f32];
            let state = super::mac::read_controller(&controller).expect("an extended gamepad");
            assert_eq!(
                state.buttons,
                gamepad::A
                    | gamepad::Y
                    | gamepad::START
                    | gamepad::RIGHT_SHOULDER
                    | gamepad::DPAD_LEFT
                    | gamepad::DPAD_UP
            );
            assert_eq!((state.left_trigger, state.right_trigger), (128, 0));
            assert_eq!((state.left_x, state.left_y), (32767, -16384));
            assert_eq!((state.right_x, state.right_y), (0, 0));
        }
        // A test program is no application in front.
        assert!(!foreground_is_ours());
    }
}
