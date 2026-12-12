//! The session window on macOS, with the API of the Windows and X11 windows: an NSWindow per session, made and changed
//! on the main thread (main_loop.rs), its input collected there as [`WindowEvent`]s that the session's own loop takes
//! in `pump`, as it takes X11's or Windows' messages.
//!
//! - Keys: macOS's key codes through queqiao_input's table to the protocol's scancodes, then the person's keyboard
//!   options (crate::mac_keys: Mac shortcuts, what Command is). Command's shortcuts reach the window too (taken before
//!   the menu would). With "send the system's shortcuts" on, an event tap (event_tap.rs) takes the keys while the
//!   window is in front, Cmd+Tab and Cmd+Space included.
//! - Mouse: positions in the drawing area's pixels (points times the screen's scale), buttons, the wheel (precise
//!   deltas of a trackpad added up into notches). The game mouse holds the pointer still and hidden
//!   (CGAssociateMouseAndMouseCursorPosition) and sends the mouse's own movement.
//! - The window: full screen (macOS's own, in a space of its own), resizable, always on top, opacity, files dropped on
//!   it, the boss key (a system-wide key: Carbon's hot keys, which need no permission).
//! - The picture fitted to the window, or at its own size (crate::view, as on Windows and Linux: one of that PC's pixels
//!   to one of this screen's, the window keeping its size): centred where it is smaller, cropped where it is larger,
//!   with thin scroll bars along the bottom and the right, in the same colours and as thick in points as the others
//!   are at 100 %. The bars are drawn by the presenter with the picture (present.rs, metal.rs: rectangles over the
//!   black beside it) and used here: the state is the window's (`State`), the main thread follows the mouse over them
//!   (a thumb dragged, the track clicked, the wheel or a trackpad over a bar; none of it reaches that PC) and asks for
//!   the picture again, the session's loop places it (`placement`) and the pointer maps through the part shown.
//! - The control center opens from the session bar (overlay.rs) as a native menu under its button, each group a submenu
//!   that opens beside it (control_menu.rs).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use dispatch2::MainThreadBound;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class,
    msg_send,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSColor, NSCursor, NSDragOperation, NSDraggingDestination,
    NSDraggingInfo, NSEvent, NSEventModifierFlags, NSEventPhase, NSEventType,
    NSFloatingWindowLevel, NSNormalWindowLevel, NSPasteboardTypeFileURL, NSResponder,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::CGPoint;
use objc2_foundation::{NSArray, NSNotification, NSPoint, NSRect, NSSize, NSString, NSURL};
use queqiao_core::viewer_settings::MacKeyboard;

use super::cursor::{RemoteCursor, ns_cursor};
use super::main_loop::{on_main, on_main_sync, session_window};
use super::{Hwnd, Rect, Result};
use crate::mac_keys::{KeyMapper, Pinch, Wheel};
use crate::model::WindowEvent;
use crate::panel::PanelItem;
use crate::view::{
    Axis, BarPress, PictureScale, Placement, SCROLL_BAR_INSET, SCROLL_BAR_THICKNESS,
    SCROLL_BAR_WHEEL_STEP, ScrollBars, Span, place, scroll_bars,
};

/// What the main thread learns of the window and the session's loop takes (each behind the one lock).
pub(super) struct Shared {
    state: Mutex<State>,
}

struct State {
    events: Vec<WindowEvent>,
    /// The drawing area in pixels, and the screen's pixels per point.
    size: (u32, u32),
    scale: f64,
    focused: bool,
    visible: bool,
    closed: bool,
    full_screen: bool,
    /// The drawing area changed size since the session last asked (it shows its last picture again).
    repaint: bool,
    keys: KeyMapper,
    keyboard: MacKeyboard,
    remote_mac: bool,
    wheel: Wheel,
    /// A trackpad's pinch going on, sent as Ctrl and the wheel.
    pinch: Pinch,
    /// The game mouse's movement under a whole pixel, kept for the next event.
    delta_rest: (f64, f64),
    game_mouse: bool,
    /// The session wants the system's shortcuts (its menu item) and the keyboard options allow them.
    send_shortcuts: bool,
    /// The pointer over the drawing area, in pixels (None: outside), for the session bar.
    pointer: Option<(i32, i32)>,
    /// The session bar's commands not yet taken (`pump`), each with where its button ends when known (its bottom
    /// right, in points from the drawing area's top left: the control center opens under it).
    bar: Vec<(u16, Option<(i32, i32)>)>,
    /// The control center's menu is up: the keys are the menu's (the event tap stands aside).
    menu_open: bool,
    /// How the picture fills the drawing area (crate::view), the picture's size as last placed, the part shown's top
    /// left (at its own size), a scroll bar's thumb being dragged (its bar, how far into the thumb), the bar under the
    /// pointer, and whether the pointer is over the bars (the arrow there, not that PC's pointer).
    picture_scale: PictureScale,
    picture: (u32, u32),
    scroll: (u32, u32),
    scroll_drag: Option<(Axis, i32)>,
    scroll_hover: Option<Axis>,
    on_bars: bool,
    /// Scrolling over a bar under a whole pixel (a trackpad's), kept for the next event.
    bar_wheel_rest: (f64, f64),
    /// The mouse buttons (a bit each, by the protocol's number) pressed on the picture: their moves and release are
    /// that PC's; and those pressed on the bars, whose release is theirs.
    held: u8,
    taken: u8,
}

/// What a picture's drawing takes from the window (present.rs, metal.rs): the drawing area's size (pixels), where
/// the picture goes in it, whether it is fitted, and the scroll bars' rectangles with their colours (0xRRGGBB), drawn
/// after the picture.
pub(super) struct Scene {
    pub(super) area: (u32, u32),
    pub(super) placement: Placement,
    pub(super) fitted: bool,
    pub(super) bars: Vec<(Span, u32)>,
}

impl State {
    /// The scroll bars as the window is now (crate::view::scroll_bars), in the drawing area's pixels: as thick in
    /// points as the other systems' are at 100 %.
    fn scroll_bars(&self) -> ScrollBars {
        let pixels = |points: u32| (f64::from(points) * self.scale.max(1.0)).round() as u32;
        scroll_bars(
            self.size,
            self.picture,
            self.picture_scale,
            self.scroll,
            pixels(SCROLL_BAR_THICKNESS),
            pixels(SCROLL_BAR_INSET),
        )
    }

    /// Where the picture is drawn now (its area: the drawing area beside the scroll bars).
    fn placement(&self) -> Placement {
        let bars = self.scroll_bars();
        place(
            self.picture,
            bars.shown,
            self.picture_scale,
            bars.keep(self.scroll),
        )
    }

    /// The picture's size as it is placed now (a new one moves the bars).
    fn set_picture(&mut self, picture: (u32, u32)) {
        if self.picture != picture {
            self.picture = picture;
            self.scrolled();
        }
    }

    /// After a change of size, picture or scale: the part shown kept within the picture, a drag or a lit bar ended
    /// where its bar went.
    fn scrolled(&mut self) {
        let bars = self.scroll_bars();
        self.scroll = bars.keep(self.scroll);
        if self
            .scroll_drag
            .is_some_and(|(axis, _)| bars.bar(axis).is_none())
        {
            self.scroll_drag = None;
        }
        if self
            .scroll_hover
            .is_some_and(|axis| bars.bar(axis).is_none())
        {
            self.scroll_hover = None;
        }
        if bars.across.is_none() && bars.down.is_none() {
            self.on_bars = false;
        }
    }

    fn scroll_of(&self, axis: Axis) -> u32 {
        match axis {
            Axis::Across => self.scroll.0,
            Axis::Down => self.scroll.1,
        }
    }

    /// The part shown along `axis` moved to `value` (kept within the picture); the picture drawn again if it moved.
    fn scroll_to(&mut self, axis: Axis, value: i64) {
        let Some(bar) = self.scroll_bars().bar(axis) else {
            return;
        };
        let value = value.clamp(0, i64::from(bar.range)) as u32;
        let at = match axis {
            Axis::Across => &mut self.scroll.0,
            Axis::Down => &mut self.scroll.1,
        };
        if std::mem::replace(at, value) != value {
            self.repaint = true;
        }
    }

    /// A mouse button (the protocol's number) pressed or let go at `x`, `y` (the drawing area's pixels): true where
    /// the scroll bars take it (then it is not that PC's). A press on a bar or their corner with none held on the
    /// picture is theirs: the left button takes the thumb or moves the part shown most of a window towards it; its
    /// release is theirs too, a thumb's drag ending with the left button's.
    fn bar_button(&mut self, button: u8, down: bool, x: i32, y: i32) -> bool {
        let bit = 1u8 << button.min(7);
        if !down {
            let dragged = button == 0 && self.scroll_drag.take().is_some();
            if dragged {
                self.repaint = true;
            }
            let taken = self.taken & bit != 0;
            self.taken &= !bit;
            return dragged || taken;
        }
        if self.held != 0 || self.game_mouse {
            return false;
        }
        let bars = self.scroll_bars();
        let Some(under) = bars.under(x, y) else {
            return false;
        };
        self.taken |= bit;
        if button == 0
            && let Some(bar) = under.and_then(|axis| bars.bar(axis))
        {
            match bar.press(x, y, self.scroll_of(bar.axis)) {
                BarPress::Thumb(grab) => {
                    self.scroll_drag = Some((bar.axis, grab));
                    self.repaint = true;
                }
                BarPress::Page(to) => self.scroll_to(bar.axis, i64::from(to)),
            }
        }
        true
    }

    /// The pointer at `x`, `y` (the drawing area's pixels): true where the scroll bars take it (a thumb dragged, or
    /// over a bar with no button held on the picture); the bar under it lit.
    fn bar_motion(&mut self, x: i32, y: i32) -> bool {
        let bars = self.scroll_bars();
        if let Some((axis, grab)) = self.scroll_drag {
            if let Some(bar) = bars.bar(axis) {
                self.scroll_to(axis, i64::from(bar.drag(x, y, grab)));
            }
            self.on_bars = true;
            return true;
        }
        let under = if self.held != 0 || self.game_mouse {
            None
        } else {
            bars.under(x, y)
        };
        let hover = under.flatten();
        if std::mem::replace(&mut self.scroll_hover, hover) != hover {
            self.repaint = true;
        }
        self.on_bars = under.is_some();
        self.on_bars
    }

    /// The pointer left the drawing area: no bar lit.
    fn bar_leave(&mut self) {
        if self.scroll_hover.take().is_some() {
            self.repaint = true;
        }
        self.on_bars = false;
    }

    /// A scroll by `dx`, `dy` (macOS's deltas: a trackpad's in points when `precise`, else a wheel's lines) at `x`,
    /// `y`: true where it is over the scroll bars, whose part shown it moves (a notch as far as on the other systems,
    /// a trackpad's points as they are; up and down over the bottom bar moves across, sideways always does); over the
    /// picture it is that PC's.
    fn bar_wheel(&mut self, x: i32, y: i32, (dx, dy): (f64, f64), precise: bool) -> bool {
        if self.held != 0 || self.game_mouse {
            return false;
        }
        let Some(under) = self.scroll_bars().under(x, y) else {
            return false;
        };
        let scale = self.scale.max(1.0);
        let unit = if precise {
            scale
        } else {
            f64::from(SCROLL_BAR_WHEEL_STEP) * scale
        };
        // Positive deltas bring what is above and left into view: the part shown moves towards the picture's start.
        self.bar_wheel_rest.0 -= dx * unit;
        self.bar_wheel_rest.1 -= dy * unit;
        let take = |rest: &mut f64| {
            let whole = rest.trunc();
            *rest -= whole;
            whole as i64
        };
        let (across, down) = (
            take(&mut self.bar_wheel_rest.0),
            take(&mut self.bar_wheel_rest.1),
        );
        let (across, down) = if under == Some(Axis::Across) {
            (across + down, 0)
        } else {
            (across, down)
        };
        for (axis, moved) in [(Axis::Across, across), (Axis::Down, down)] {
            if moved != 0 {
                self.scroll_to(axis, i64::from(self.scroll_of(axis)) + moved);
            }
        }
        true
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push(&self, event: WindowEvent) {
        self.lock().events.push(event);
    }

    /// A keyboard event from AppKit or the tap. Flags-changed events carry the new modifier state.
    pub(super) fn key_event(&self, code: u16, flags: u64, down: Option<bool>) {
        let mut state = self.lock();
        for ((scancode, extended), down) in state.keys.event(code, flags, down) {
            state.events.push(WindowEvent::Key {
                scancode,
                extended,
                down,
            });
        }
    }

    /// Whether the event tap should take the keys for this window now.
    pub(super) fn wants_shortcuts(&self) -> bool {
        let state = self.lock();
        state.send_shortcuts && state.focused && state.visible && !state.menu_open
    }

    /// The pointer over the drawing area (pixels), for the session bar.
    pub(super) fn pointer(&self) -> Option<(i32, i32)> {
        self.lock().pointer
    }

    pub(super) fn size(&self) -> (u32, u32) {
        self.lock().size
    }

    /// The window shows (not in the Dock, not hidden): pictures are drawn.
    pub(super) fn is_visible(&self) -> bool {
        self.lock().visible
    }

    pub(super) fn scale(&self) -> f64 {
        self.lock().scale
    }

    /// A command of the session bar (overlay.rs), as the menu gives it (`pump` takes it).
    pub(super) fn bar_command(&self, id: u16) {
        self.lock().bar.push((id, None));
    }

    /// A command of the session bar with where its button ends (the control center opens under it).
    pub(super) fn bar_command_at(&self, id: u16, anchor: (i32, i32)) {
        self.lock().bar.push((id, Some(anchor)));
    }

    /// Where a picture of `picture` pixels is drawn now (fitted, or a part at its own size beside the scroll bars).
    fn placement(&self, picture: (u32, u32)) -> Placement {
        let mut state = self.lock();
        state.set_picture(picture);
        state.placement()
    }

    /// How a picture of `picture` pixels is drawn now: its place and the scroll bars with it (one look at the state,
    /// so the two agree).
    pub(super) fn scene(&self, picture: (u32, u32)) -> Scene {
        let mut state = self.lock();
        state.set_picture(picture);
        let bars = state.scroll_bars();
        Scene {
            area: state.size,
            placement: state.placement(),
            fitted: state.picture_scale == PictureScale::Fit,
            bars: bars.paint(state.scroll_hover, state.scroll_drag.map(|(axis, _)| axis)),
        }
    }
}

/// The window's own state on the main thread.
pub(super) struct ViewState {
    shared: Arc<Shared>,
    /// That PC's pointer shape (None: the arrow), and whether the pointer is hidden.
    cursor: RefCell<Option<Retained<NSCursor>>>,
    hidden: Cell<bool>,
    /// NSCursor's hide is counted: hidden by us once at most.
    cursor_hidden: Cell<bool>,
    /// The game mouse holds the pointer (it no longer follows the mouse).
    held: Cell<bool>,
    /// The empty cursor (the pointer hidden over the window).
    empty: RefCell<Option<Retained<NSCursor>>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements beyond its designated initializer (initWithFrame:, called in
    // `new`), and SessionView does not implement Drop.
    #[unsafe(super(NSView, NSResponder, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "QueqiaoSessionView"]
    #[ivars = ViewState]
    pub(super) struct SessionView;

    impl SessionView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        /// The click that brings the window to the front reaches the other PC too, as on Windows.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.ivars().shared.key_event(event.keyCode(), event.modifierFlags().0 as u64, Some(true));
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            self.ivars().shared.key_event(event.keyCode(), event.modifierFlags().0 as u64, Some(false));
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            self.ivars()
                .shared
                .key_event(event.keyCode(), event.modifierFlags().0 as u64, None);
        }

        /// Command's shortcuts (Cmd+W, Cmd+Q...) come here before the menu: they go to the other PC as keys.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let ours = self.window().is_some_and(|window| {
                window.isKeyWindow()
                    && window.firstResponder().is_some_and(|responder| {
                        std::ptr::eq(
                            Retained::as_ptr(&responder).cast::<u8>(),
                            (self as *const SessionView).cast::<u8>(),
                        )
                    })
            });
            if ours {
                self.ivars().shared.key_event(event.keyCode(), event.modifierFlags().0 as u64, Some(true));
            }
            ours
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.button(event, 0, true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.button(event, 0, false);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.button(event, 1, true);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.button(event, 1, false);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if let Some(button) = other_button(event.buttonNumber()) {
                self.button(event, button, true);
            }
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            if let Some(button) = other_button(event.buttonNumber()) {
                self.button(event, button, false);
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.moved(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.moved(event);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.moved(event);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.moved(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let mut state = self.ivars().shared.lock();
            state.pointer = None;
            state.bar_leave();
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, _event: &NSEvent) {
            self.apply_cursor();
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let place = self.place(event);
            let shared = &self.ivars().shared;
            let mut state = shared.lock();
            if event.phase().contains(NSEventPhase::Began) {
                state.wheel.begin();
                state.bar_wheel_rest = (0.0, 0.0);
            }
            // Over a scroll bar it moves the part shown; over the picture it is that PC's.
            let deltas = (event.scrollingDeltaX(), event.scrollingDeltaY());
            let precise = event.hasPreciseScrollingDeltas();
            if !state.bar_wheel(place.0, place.1, deltas, precise) {
                let (vertical, horizontal) = state.wheel.scroll(deltas.0, deltas.1, precise);
                for (delta, horizontal) in [(vertical, false), (horizontal, true)] {
                    if delta != 0 {
                        state.events.push(WindowEvent::Wheel { delta, horizontal });
                    }
                }
            }
        }
    }

    impl SessionView {
        /// A trackpad's pinch: Ctrl and the wheel on the other PC (mac_keys.rs' `Pinch`), as Windows' touchpads send
        /// it; its programs zoom.
        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            let mut state = self.ivars().shared.lock();
            let phase = event.phase();
            if phase.contains(NSEventPhase::Began) {
                let held = event
                    .modifierFlags()
                    .contains(NSEventModifierFlags::Control);
                if state.pinch.begin(held) {
                    state.events.push(ctrl(true));
                }
            }
            let delta = state.pinch.change(event.magnification());
            if delta != 0 {
                state.events.push(WindowEvent::Wheel {
                    delta,
                    horizontal: false,
                });
            }
            if (phase.contains(NSEventPhase::Ended) || phase.contains(NSEventPhase::Cancelled))
                && state.pinch.end()
            {
                state.events.push(ctrl(false));
            }
        }
    }

    unsafe impl NSObjectProtocol for SessionView {}

    unsafe impl NSWindowDelegate for SessionView {
        /// The window's close button: the session ends (it drops the window).
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> bool {
            self.ivars().shared.lock().closed = true;
            false
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            // Settings live in the agent's preferences window, in a separate process. Re-read them when the
            // person comes back, before AppKit delivers the first shortcut of the resumed session.
            let keyboard = MacKeyboard::load();
            {
                let mut state = self.ivars().shared.lock();
                state.focused = true;
                if state.keyboard.system_shortcuts != keyboard.system_shortcuts {
                    state.send_shortcuts = keyboard.system_shortcuts;
                }
                state.keyboard = keyboard;
                let remote_mac = state.remote_mac;
                state.keys.configure(keyboard, remote_mac);
            }
            if self.ivars().shared.lock().game_mouse {
                self.hold_pointer(true);
            }
            super::event_tap::follow(&self.ivars().shared);
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            {
                let mut state = self.ivars().shared.lock();
                state.focused = false;
                state.keys.reset();
                if state.pinch.end() {
                    state.events.push(ctrl(false));
                }
                state.events.push(WindowEvent::FocusLost);
            }
            self.hold_pointer(false);
            super::event_tap::follow(&self.ivars().shared);
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _notification: &NSNotification) {
            self.measure();
        }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn window_did_change_backing_properties(&self, _notification: &NSNotification) {
            self.measure();
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn window_did_enter_full_screen(&self, _notification: &NSNotification) {
            self.ivars().shared.lock().full_screen = true;
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn window_did_exit_full_screen(&self, _notification: &NSNotification) {
            self.ivars().shared.lock().full_screen = false;
        }

        #[unsafe(method(windowDidMiniaturize:))]
        fn window_did_miniaturize(&self, _notification: &NSNotification) {
            self.ivars().shared.lock().visible = false;
            super::event_tap::follow(&self.ivars().shared);
        }

        #[unsafe(method(windowDidDeminiaturize:))]
        fn window_did_deminiaturize(&self, _notification: &NSNotification) {
            {
                // Shown again: the last picture with it (none was drawn while it was in the Dock).
                let mut state = self.ivars().shared.lock();
                state.visible = true;
                state.repaint = true;
            }
            super::event_tap::follow(&self.ivars().shared);
        }
    }

    unsafe impl NSDraggingDestination for SessionView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            NSDragOperation::Copy
        }

        /// Files dropped from Finder: to send to the other PC.
        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let pasteboard = sender.draggingPasteboard();
            let classes = NSArray::from_slice(&[NSURL::class()]);
            // SAFETY: NSURL objects are asked for, so the array holds NSURLs.
            let objects = unsafe { pasteboard.readObjectsForClasses_options(&classes, None) };
            let paths: Vec<std::path::PathBuf> = objects
                .map(|objects| {
                    objects
                        .iter()
                        .filter_map(|object| object.downcast::<NSURL>().ok())
                        .filter(|url| url.isFileURL())
                        .filter_map(|url| url.path())
                        .map(|path| std::path::PathBuf::from(path.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            // No early return here: the method's value goes through define_class's conversion.
            let dropped = !paths.is_empty();
            if dropped {
                self.ivars().shared.push(WindowEvent::FilesDropped(paths));
            }
            dropped
        }
    }
);

/// Tests: a mouse event of `kind` at `at` (the window's points) in the window `number`, as AppKit makes them.
/// The other PC's left Ctrl key going down or up: a pinch's, sent as it is (not through the key mapper, which may
/// swap Control and Command).
fn ctrl(down: bool) -> WindowEvent {
    WindowEvent::Key {
        scancode: 0x1D,
        extended: false,
        down,
    }
}

fn mouse_event(kind: NSEventType, at: NSPoint, number: isize) -> Option<Retained<NSEvent>> {
    // SAFETY: NSEvent's class method, each argument of the type it takes (the graphics context unused: nil).
    unsafe {
        msg_send![
            NSEvent::class(),
            mouseEventWithType: kind,
            location: at,
            modifierFlags: NSEventModifierFlags(0),
            timestamp: 0.0f64,
            windowNumber: number,
            context: None::<&AnyObject>,
            eventNumber: 0isize,
            clickCount: 1isize,
            pressure: 1.0f32
        ]
    }
}

/// The other mouse buttons' numbers as the protocol's: 2 middle, 3 back, 4 forward.
fn other_button(number: isize) -> Option<u8> {
    match number {
        2 => Some(2),
        3 => Some(3),
        4 => Some(4),
        _ => None,
    }
}

impl SessionView {
    fn new(mtm: MainThreadMarker, frame: NSRect, shared: Arc<Shared>) -> Retained<SessionView> {
        let this = SessionView::alloc(mtm).set_ivars(ViewState {
            shared,
            cursor: RefCell::new(None),
            hidden: Cell::new(false),
            cursor_hidden: Cell::new(false),
            held: Cell::new(false),
            empty: RefCell::new(None),
        });
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// Where `event` is in the drawing area, in pixels.
    fn place(&self, event: &NSEvent) -> (i32, i32) {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let scale = self.ivars().shared.lock().scale;
        (
            (point.x * scale).round() as i32,
            (point.y * scale).round() as i32,
        )
    }

    fn button(&self, event: &NSEvent, button: u8, down: bool) {
        let place = self.place(event);
        let mut state = self.ivars().shared.lock();
        // On a scroll bar: its own (a thumb's drag ends with the left button).
        if state.bar_button(button, down, place.0, place.1) {
            drop(state);
            self.apply_cursor();
            return;
        }
        let bit = 1u8 << button.min(7);
        if down {
            state.held |= bit;
        } else {
            state.held &= !bit;
        }
        if !state.game_mouse {
            state.events.push(WindowEvent::MouseMove {
                x: place.0,
                y: place.1,
            });
        }
        state.events.push(WindowEvent::MouseButton { button, down });
    }

    fn moved(&self, event: &NSEvent) {
        let place = self.place(event);
        let mut state = self.ivars().shared.lock();
        if state.game_mouse {
            // The mouse's own movement (the pointer stays where it is held), in whole counts.
            state.delta_rest.0 += event.deltaX();
            state.delta_rest.1 += event.deltaY();
            let (dx, dy) = (state.delta_rest.0.trunc(), state.delta_rest.1.trunc());
            state.delta_rest = (state.delta_rest.0 - dx, state.delta_rest.1 - dy);
            if (dx, dy) != (0.0, 0.0) {
                state.events.push(WindowEvent::MouseDelta {
                    dx: dx as i32,
                    dy: dy as i32,
                });
            }
        } else {
            state.pointer = Some(place);
            // Over a scroll bar, or dragging its thumb: the bar's.
            if !state.bar_motion(place.0, place.1) {
                state.events.push(WindowEvent::MouseMove {
                    x: place.0,
                    y: place.1,
                });
            }
        }
        drop(state);
        self.apply_cursor();
    }

    /// The drawing area's size and scale, after a change.
    fn measure(&self) {
        let bounds = self.bounds();
        let scale = self
            .window()
            .map_or(1.0, |window| window.backingScaleFactor());
        let size = (
            (bounds.size.width * scale).round().max(1.0) as u32,
            (bounds.size.height * scale).round().max(1.0) as u32,
        );
        let mut state = self.ivars().shared.lock();
        if (size, scale) != (state.size, state.scale) {
            state.repaint = true;
        }
        state.size = size;
        state.scale = scale;
        // The scroll bars where the new size puts them.
        state.scrolled();
    }

    /// The cursor over the window: hidden, that PC's shape, or the arrow (always over the scroll bars).
    fn apply_cursor(&self) {
        let ivars = self.ivars();
        let on_bars = ivars.shared.lock().on_bars;
        if ivars.held.get() || (ivars.hidden.get() && !on_bars) {
            let mut empty = ivars.empty.borrow_mut();
            if empty.is_none() {
                *empty = ns_cursor(&RemoteCursor::invisible());
            }
            if let Some(cursor) = empty.as_ref() {
                cursor.set();
            }
        } else if on_bars {
            NSCursor::arrowCursor().set();
        } else if let Some(cursor) = ivars.cursor.borrow().as_ref() {
            cursor.set();
        } else {
            NSCursor::arrowCursor().set();
        }
    }

    /// The game mouse's hold: the pointer still and hidden in the middle of the window (true), or free again.
    fn hold_pointer(&self, on: bool) {
        let ivars = self.ivars();
        if on == ivars.held.get() {
            return;
        }
        ivars.held.set(on);
        if on {
            if let Some(window) = self.window() {
                let frame =
                    window.convertRectToScreen(self.convertRect_toView(self.bounds(), None));
                // CoreGraphics counts from the top of the main screen, AppKit from its bottom.
                let top =
                    objc2_core_graphics::CGDisplayBounds(objc2_core_graphics::CGMainDisplayID())
                        .size
                        .height;
                let middle = CGPoint::new(
                    frame.origin.x + frame.size.width / 2.0,
                    top - (frame.origin.y + frame.size.height / 2.0),
                );
                let _ = objc2_core_graphics::CGWarpMouseCursorPosition(middle);
            }
            let _ = objc2_core_graphics::CGAssociateMouseAndMouseCursorPosition(false);
            if !ivars.cursor_hidden.replace(true) {
                NSCursor::hide();
            }
        } else {
            let _ = objc2_core_graphics::CGAssociateMouseAndMouseCursorPosition(true);
            if ivars.cursor_hidden.replace(false) {
                NSCursor::unhide();
            }
        }
        self.apply_cursor();
    }
}

/// The window and its view, kept on the main thread.
pub(super) struct Native {
    window: Retained<NSWindow>,
    view: Retained<SessionView>,
    counted_in_dock: Cell<bool>,
}

/// A session window as the others reach it: its state and its window and view.
pub(super) type Parts = (Arc<Shared>, Arc<MainThreadBound<Native>>);
type WeakParts = (Weak<Shared>, Weak<MainThreadBound<Native>>);

/// The session windows by number (their Hwnd), for what is given only that (the session bar).
static WINDOWS: Mutex<Option<HashMap<usize, WeakParts>>> = Mutex::new(None);

/// The session window `hwnd` names, while it is open.
pub(super) fn find(hwnd: Hwnd) -> Option<Parts> {
    let windows = WINDOWS.lock().ok()?;
    let (shared, native) = windows.as_ref()?.get(&hwnd.0)?;
    Some((shared.upgrade()?, native.upgrade()?))
}

/// The boss key's registrations (Carbon hot keys): our id for each, the window and the session's id.
type HotKeys = HashMap<u32, (Weak<Shared>, i32)>;
static HOT_KEYS: Mutex<Option<HotKeys>> = Mutex::new(None);
static NEXT_HOT_KEY: AtomicU32 = AtomicU32::new(1);

pub struct Window {
    shared: Arc<Shared>,
    native: Arc<MainThreadBound<Native>>,
    number: usize,
    opacity: Cell<u8>,
    game_mouse: bool,
    /// The session's choice of sending the system's shortcuts, whether it chose before (its first call is its
    /// default, which the keyboard option decides), and the option.
    shortcuts_chosen: bool,
    /// Hot keys registered: the session's id, ours, Carbon's reference.
    hotkeys: RefCell<Vec<(i32, u32, usize)>>,
    /// The session menu's items (id, text, checked), the control center's items and check marks, the center while
    /// open (as on Linux).
    menu: RefCell<Vec<(u16, String, bool)>>,
    panel: RefCell<Vec<PanelItem>>,
    checks: RefCell<HashMap<u16, bool>>,
    center: RefCell<Option<super::control_menu::ControlMenu>>,
}

impl Window {
    /// Creates a session window off screen until the person explicitly opens its desktop.
    pub fn new_hidden(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, false)
    }

    /// As [`Window::new`], zoomed to the screen's free area at once.
    pub fn new_maximized(title: &str, width: i32, height: i32) -> Result<Self> {
        let window = Self::new(title, width, height)?;
        window.set_maximized(true);
        Ok(window)
    }

    /// Whether the window is maximized: not told on macOS (its zoom is kept as the size it gives).
    pub fn is_maximized(&self) -> bool {
        false
    }

    /// A window whose drawing area is `width` x `height` points (the size a person sees on any screen, as X11's
    /// pixels at 100 %); its size in pixels is `client_size`.
    pub fn new(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, true)
    }

    fn create(title: &str, width: i32, height: i32, visible: bool) -> Result<Self> {
        let keyboard = MacKeyboard::load();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                events: Vec::new(),
                size: (width.max(64) as u32, height.max(64) as u32),
                scale: 1.0,
                focused: false,
                visible,
                closed: false,
                full_screen: false,
                repaint: false,
                keys: KeyMapper::new(keyboard),
                keyboard,
                remote_mac: false,
                wheel: Wheel::default(),
                pinch: Pinch::default(),
                delta_rest: (0.0, 0.0),
                game_mouse: false,
                send_shortcuts: false,
                pointer: None,
                bar: Vec::new(),
                menu_open: false,
                picture_scale: PictureScale::Fit,
                picture: (0, 0),
                scroll: (0, 0),
                scroll_drag: None,
                scroll_hover: None,
                on_bars: false,
                bar_wheel_rest: (0.0, 0.0),
                held: 0,
                taken: 0,
            }),
        });
        let title = title.to_string();
        let view_shared = shared.clone();
        let (native, number) = on_main_sync(move |mtm| {
            let (width, height) = (
                f64::from(width.clamp(64, 16384)),
                f64::from(height.clamp(64, 16384)),
            );
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
            let style = NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable;
            // SAFETY: a new window; released by Rust (not when closed), see below.
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    frame,
                    style,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            // SAFETY: the window is kept in `Native` until it is closed and dropped on the main thread.
            unsafe { window.setReleasedWhenClosed(false) };
            window.setTitle(&NSString::from_str(&title));
            window.setBackgroundColor(Some(&NSColor::blackColor()));
            window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
            window.setAcceptsMouseMovedEvents(true);
            let view = SessionView::new(mtm, frame, view_shared);
            view.setWantsLayer(true);
            // Mouse moves, the pointer leaving and the cursor, over the whole view whatever its size.
            // SAFETY: the view owns the area and outlives it.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::ZERO,
                    NSTrackingAreaOptions::MouseMoved
                        | NSTrackingAreaOptions::MouseEnteredAndExited
                        | NSTrackingAreaOptions::CursorUpdate
                        | NSTrackingAreaOptions::ActiveAlways
                        | NSTrackingAreaOptions::InVisibleRect,
                    Some(&**view as &AnyObject),
                    None,
                )
            };
            view.addTrackingArea(&area);
            // SAFETY: NSPasteboardTypeFileURL is AppKit's constant.
            view.registerForDraggedTypes(&NSArray::from_slice(&[unsafe {
                NSPasteboardTypeFileURL
            }]));
            window.setContentView(Some(&view));
            window.setDelegate(Some(ProtocolObject::from_ref(&*view)));
            window.makeFirstResponder(Some(&view));
            window.center();
            let native = Native {
                window,
                view,
                counted_in_dock: Cell::new(false),
            };
            if visible {
                native.show(mtm);
            }
            native.view.measure();
            let number = native.window.windowNumber().max(0) as usize;
            (MainThreadBound::new(native, mtm), number)
        })?;
        let native = Arc::new(native);
        if let Ok(mut windows) = WINDOWS.lock() {
            windows
                .get_or_insert_with(HashMap::new)
                .insert(number, (Arc::downgrade(&shared), Arc::downgrade(&native)));
        }
        Ok(Window {
            shared,
            native,
            number,
            opacity: Cell::new(100),
            game_mouse: false,
            shortcuts_chosen: false,
            hotkeys: RefCell::new(Vec::new()),
            menu: RefCell::new(Vec::new()),
            panel: RefCell::new(Vec::new()),
            checks: RefCell::new(HashMap::new()),
            center: RefCell::new(None),
        })
    }

    /// Runs `work` with the window on the main thread (later; the call returns at once).
    fn with_window(&self, work: impl FnOnce(&NSWindow, &SessionView) + Send + 'static) {
        let native = self.native.clone();
        let _ = on_main(move |mtm| {
            let native = native.get(mtm);
            work(&native.window, &native.view)
        });
    }

    pub(super) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// The window and its view, for the presenter and the session bar (used on the main thread).
    pub(super) fn native(&self) -> Arc<MainThreadBound<Native>> {
        self.native.clone()
    }

    /// The session menu's items (shown by the bar's More).
    pub fn add_menu_items(&self, items: &[(u16, &str)]) {
        self.menu.borrow_mut().extend(
            items
                .iter()
                .map(|(id, text)| (*id, text.to_string(), false)),
        );
    }

    /// The control center's items (the bar's "Control center" opens it); its check marks follow `check_menu_item`.
    pub fn set_panel(&self, items: Vec<PanelItem>) {
        *self.panel.borrow_mut() = items;
    }

    pub fn panel_offers(&self, id: u16) -> bool {
        self.panel.borrow().iter().any(|item| item.contains_enabled_action(id))
    }

    /// Changes the control center's items.
    pub fn update_panel(&self, change: impl FnOnce(&mut Vec<PanelItem>)) {
        change(&mut self.panel.borrow_mut());
    }

    /// Opens the control center (a native menu, control_menu.rs) under the bar's button that ends at `anchor` (its
    /// bottom right, in points from the drawing area's top left; (0, 0): under the bar at the window's top right), or
    /// closes it when it is open. `groups` (tests): a group of the column, then one inside it, shown by itself.
    pub fn open_panel(&self, anchor: (i32, i32), groups: &[usize]) {
        if self.panel_open() {
            // Closed as it goes (ControlMenu's Drop).
            *self.center.borrow_mut() = None;
            return;
        }
        let items = self.panel.borrow().clone();
        let checks = self.checks.borrow().clone();
        let anchor = (anchor != (0, 0)).then(|| (f64::from(anchor.0), f64::from(anchor.1)));
        let groups = groups.to_vec();
        let (native, shared) = (self.native.clone(), self.shared.clone());
        let menu = on_main_sync(move |mtm| {
            // The keys are the menu's while it is up (arrows, Return, Esc), not the other PC's.
            let showing = Box::new(move |shown: bool| {
                shared.lock().menu_open = shown;
                super::event_tap::follow(&shared);
            });
            super::control_menu::ControlMenu::open(
                &items,
                &checks,
                &native.get(mtm).view,
                anchor,
                &groups,
                showing,
                mtm,
            )
        });
        *self.center.borrow_mut() = menu.ok();
    }

    /// The control center is open.
    pub fn panel_open(&self) -> bool {
        self.center
            .borrow()
            .as_ref()
            .is_some_and(super::control_menu::ControlMenu::is_open)
    }

    /// Tests: a picture of the open control center (the menu's window, in front).
    pub fn save_panel_picture(&self, path: &std::path::Path) -> std::io::Result<()> {
        if !self.panel_open() {
            return Err(std::io::Error::other("the control center is not open"));
        }
        let number = super::control_menu::menu_window().ok_or_else(|| {
            std::io::Error::other("the control center's menu window was not found")
        })?;
        super::forms::save_screen_picture(Hwnd(number as _), path)
    }

    /// The control center's choices as menu commands and values.
    fn take_choices(&self) {
        let choices = match self.center.borrow().as_ref() {
            Some(center) => center.take(),
            None => return,
        };
        for choice in choices {
            let event = match choice {
                super::control_menu::Choice::Menu(id) => WindowEvent::Menu(id),
                super::control_menu::Choice::Value(id, value) => {
                    crate::panel::set_value(&mut self.panel.borrow_mut(), id, value);
                    WindowEvent::Value { id, value }
                }
            };
            self.shared.push(event);
        }
        if !self.panel_open() && self.center.borrow().is_some() {
            *self.center.borrow_mut() = None;
        }
    }

    pub fn add_submenu(&self, _title: &str, items: &[(u16, &str)]) {
        self.add_menu_items(items);
    }

    /// The submenu's items made again (that PC's screens, told again when they change): those with `ids` go first.
    pub fn replace_submenu(&self, title: &str, items: &[(u16, &str)], ids: std::ops::Range<u16>) {
        self.menu
            .borrow_mut()
            .retain(|(id, _, _)| !ids.contains(id));
        self.add_submenu(title, items);
    }

    /// A notice of the session's: this window has the system's title bar, so the caller puts it in the title (false).
    pub fn set_bar_notice(&self, _text: Option<&str>) -> bool {
        false
    }

    /// Screens in windows of their own: Windows only for now (the tabs are Windows' own title bar).
    pub fn set_detach(&self, _on: bool) {}

    /// See `set_detach`.
    pub fn set_drop_hint(&self, _on: bool) {}

    /// See `set_detach`.
    pub fn bar_contains(&self, _x: i32, _y: i32) -> bool {
        false
    }

    /// Tests: the title bar's tabs (Windows only: none here).
    pub fn screen_tabs(&self) -> (Vec<crate::model::ScreenTab>, usize, bool) {
        (Vec::new(), 0, false)
    }

    /// Tests: a click on the title bar (Windows only: none here).
    pub fn click_title_bar_for_test(&self, _part: &str) -> bool {
        false
    }

    /// Windows' title bar shows that PC's screens as tabs; here the window keeps the system's title bar (the
    /// screens are in the control center's Screen group).
    pub fn set_screen_tabs(
        &self,
        _name: &str,
        _tabs: &[crate::model::ScreenTab],
        _current: usize,
        _can_add: bool,
    ) {
    }

    pub fn rename_menu_item(&self, id: u16, text: &str) {
        if let Some(item) = self.menu.borrow_mut().iter_mut().find(|item| item.0 == id) {
            item.1 = text.to_string();
        }
        crate::panel::rename(&mut self.panel.borrow_mut(), id, text);
    }

    pub fn check_menu_item(&self, id: u16, checked: bool) {
        if let Some(item) = self.menu.borrow_mut().iter_mut().find(|item| item.0 == id) {
            item.2 = checked;
        }
        self.checks.borrow_mut().insert(id, checked);
    }

    /// That PC's pointer shape as this window's cursor (None: the usual arrow).
    pub fn set_remote_cursor(&mut self, cursor: Option<RemoteCursor>) {
        self.with_window(move |_, view| {
            *view.ivars().cursor.borrow_mut() = cursor.as_ref().and_then(ns_cursor);
            view.apply_cursor();
        });
    }

    /// Hides the pointer over the window (that PC's pointer is hidden) or shows it again.
    pub fn set_pointer_hidden(&self, hidden: bool) {
        self.with_window(move |_, view| {
            view.ivars().hidden.set(hidden);
            view.apply_cursor();
        });
    }

    /// Registers a key with `modifiers` (Carbon's: cmdKey, shiftKey, optionKey, controlKey) and macOS key code `key`
    /// anywhere on the system: it comes as [`WindowEvent::Hotkey`]. False if another program has it.
    pub fn register_hotkey(&self, id: i32, modifiers: u32, key: u32) -> bool {
        // A key a Mac has not (system_keys gives u32::MAX).
        if key > 0xFFFF {
            return false;
        }
        let ours = NEXT_HOT_KEY.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut keys) = HOT_KEYS.lock() {
            keys.get_or_insert_with(HashMap::new)
                .insert(ours, (Arc::downgrade(&self.shared), id));
        }
        let registered = on_main_sync(move |_mtm| carbon::register(ours, modifiers, key))
            .ok()
            .flatten();
        match registered {
            Some(reference) => {
                self.hotkeys.borrow_mut().push((id, ours, reference));
                true
            }
            None => {
                forget_hot_key(ours);
                false
            }
        }
    }

    pub fn unregister_hotkey(&self, id: i32) {
        let (gone, kept): (Vec<_>, Vec<_>) = self
            .hotkeys
            .borrow_mut()
            .drain(..)
            .partition(|key| key.0 == id);
        *self.hotkeys.borrow_mut() = kept;
        for (_, ours, reference) in gone {
            let _ = on_main_sync(move |_mtm| carbon::unregister(reference));
            forget_hot_key(ours);
        }
    }

    /// For tests: as the hotkey pressed.
    pub fn press_hotkey(&self, id: i32) {
        self.shared.push(WindowEvent::Hotkey(id));
    }

    pub fn set_visible(&self, visible: bool) {
        {
            let mut state = self.shared.lock();
            state.repaint |= visible && !state.visible;
            state.visible = visible;
        }
        let native = self.native.clone();
        let _ = on_main(move |mtm| {
            let native = native.get(mtm);
            if visible {
                native.show(mtm);
            } else {
                native.window.orderOut(None);
            }
        });
        super::event_tap::follow_later(&self.shared);
    }

    pub fn is_visible(&self) -> bool {
        self.shared.lock().visible
    }

    /// Whether this PC's input method composes in the session window: never (keys go to that PC by their place, for
    /// its own input method).
    pub fn has_input_method(&self) -> bool {
        false
    }

    /// Fills the screen's free area, or back (macOS's zoom); tests.
    pub fn set_maximized(&self, on: bool) {
        self.with_window(move |window, _| {
            if window.isZoomed() != on {
                window.zoom(None);
            }
        });
    }

    /// Shown, out of the Dock if minimized, in front with the keyboard, the viewer the active app: asked for by
    /// another viewer of this PC started for the same device (one window per device).
    pub fn come_forward(&self) {
        self.set_visible(true);
        self.with_window(move |window, _| {
            if window.isMiniaturized() {
                window.deminiaturize(None);
            }
            if let Some(mtm) = MainThreadMarker::new() {
                #[allow(deprecated)]
                NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            }
            window.makeKeyAndOrderFront(None);
        });
    }

    /// Into the Dock, or back; tests.
    pub fn set_minimized(&self, on: bool) {
        self.with_window(move |window, _| {
            if on {
                window.miniaturize(None);
            } else {
                window.deminiaturize(None);
            }
        });
    }

    /// Whether the drawing area changed size since the last call: the viewer shows its last picture again at the new
    /// size, as a still remote screen sends no new one.
    pub fn needs_repaint(&self) -> bool {
        std::mem::take(&mut self.shared.lock().repaint)
    }

    /// Game mouse: the pointer is held still and hidden in the window, and the mouse's movement goes to that PC as
    /// deltas ([`WindowEvent::MouseDelta`]).
    pub fn set_game_mouse(&mut self, on: bool) {
        self.game_mouse = on;
        let focused = {
            let mut state = self.shared.lock();
            state.game_mouse = on;
            state.delta_rest = (0.0, 0.0);
            state.focused
        };
        self.with_window(move |_, view| view.hold_pointer(on && focused));
    }

    /// The system's shortcuts (Cmd+Tab, Cmd+Space) go to that PC while the window is in front, through the event
    /// tap: only with the keyboard option on (Settings > Keyboard; it needs Accessibility), which the session's first
    /// call follows; its menu item then turns it on and off for the session.
    pub fn set_send_shortcuts(&mut self, on: bool) {
        {
            let mut state = self.shared.lock();
            state.send_shortcuts = on && (self.shortcuts_chosen || state.keyboard.system_shortcuts);
        }
        self.shortcuts_chosen = true;
        super::event_tap::follow_later(&self.shared);
    }

    /// A Mac target already understands Command. Explicitly mapping Command to Ctrl still takes precedence.
    pub fn set_remote_keyboard(&mut self, mac: bool) {
        let mut state = self.shared.lock();
        state.remote_mac = mac;
        let keyboard = state.keyboard;
        state.keys.configure(keyboard, mac);
    }

    /// Whether the system's shortcuts go to that PC (the event tap can take them: Accessibility allowed).
    pub fn is_sending_shortcuts(&self) -> bool {
        self.shared.lock().send_shortcuts && super::event_tap::possible()
    }

    pub fn is_game_mouse(&self) -> bool {
        self.game_mouse
    }

    /// Keeps the window above other programs' windows (or not).
    pub fn set_always_on_top(&self, on: bool) {
        self.with_window(move |window, _| {
            window.setLevel(if on {
                NSFloatingWindowLevel
            } else {
                NSNormalWindowLevel
            });
        });
    }

    pub fn is_full_screen(&self) -> bool {
        self.shared.lock().full_screen
    }

    /// The window's opacity, 20 to 100 percent.
    pub fn set_opacity(&self, percent: u8) {
        let percent = percent.clamp(20, 100);
        self.opacity.set(percent);
        self.with_window(move |window, _| window.setAlphaValue(f64::from(percent) / 100.0));
    }

    pub fn opacity(&self) -> u8 {
        self.opacity.get()
    }

    /// Makes the drawing area `width` x `height` pixels (the size kept from the last session, tests; not while full
    /// screen).
    pub fn set_client_size(&self, width: u32, height: u32) {
        if self.is_full_screen() {
            return;
        }
        self.with_window(move |window, view| {
            let scale = window.backingScaleFactor().max(1.0);
            window.setContentSize(NSSize::new(
                f64::from(width.clamp(64, 16384)) / scale,
                f64::from(height.clamp(64, 16384)) / scale,
            ));
            view.measure();
        });
    }

    /// Full screen in a space of its own on the screen the window is on (macOS's own), or back.
    pub fn set_full_screen(&mut self, on: bool) {
        self.with_window(move |window, _| {
            let now = window.styleMask().contains(NSWindowStyleMask::FullScreen);
            if now != on {
                window.toggleFullScreen(None);
            }
        });
    }

    /// The screen the window is on, in pixels from the main screen's top left.
    pub fn monitor_rect(&self) -> Option<Rect> {
        let native = self.native.clone();
        on_main_sync(move |mtm| {
            let window = &native.get(mtm).window;
            let screen = window.screen()?;
            let frame = screen.frame();
            let scale = screen.backingScaleFactor();
            let top = objc2_core_graphics::CGDisplayBounds(objc2_core_graphics::CGMainDisplayID())
                .size
                .height;
            let left = frame.origin.x * scale;
            let upper = (top - (frame.origin.y + frame.size.height)) * scale;
            Some(Rect {
                left: left.round() as i32,
                top: upper.round() as i32,
                right: (left + frame.size.width * scale).round() as i32,
                bottom: (upper + frame.size.height * scale).round() as i32,
            })
        })
        .ok()
        .flatten()
    }

    /// The refresh rate of the screen the window is on, in Hz (None: not known).
    pub fn refresh_hz(&self) -> Option<u32> {
        let native = self.native.clone();
        on_main_sync(move |mtm| {
            let window = &native.get(mtm).window;
            let screen = window.screen()?;
            u32::try_from(screen.maximumFramesPerSecond())
                .ok()
                .filter(|hz| *hz > 1)
        })
        .ok()
        .flatten()
    }

    pub fn set_title(&self, title: &str) {
        let title = title.to_string();
        self.with_window(move |window, _| window.setTitle(&NSString::from_str(&title)));
    }

    /// Asks the person to confirm (yes / no; no unless Yes is pressed).
    pub fn confirm(&self, title: &str, text: &str) -> bool {
        crate::desktop::dialogs::confirm(title, text)
    }

    /// The window's number (the window server's), as Windows' HWND is passed around.
    pub fn hwnd(&self) -> Hwnd {
        Hwnd(self.number)
    }

    /// Handles what came for the window. False once it was closed.
    pub fn pump(&mut self) -> bool {
        // The session bar's buttons: End closes the window, More opens the control center, the others are the
        // menu's commands.
        let commands = std::mem::take(&mut self.shared.lock().bar);
        for (id, anchor) in commands {
            match id {
                crate::model::BAR_END => self.shared.lock().closed = true,
                crate::model::BAR_MORE => self.open_panel(anchor.unwrap_or((0, 0)), &[]),
                id => self.shared.push(WindowEvent::Menu(id)),
            }
        }
        self.take_choices();
        !self.shared.lock().closed
    }

    /// Events are handled on the main thread as they come: none is slow here.
    pub fn take_slow_messages(&mut self) -> Vec<String> {
        Vec::new()
    }

    pub fn take_events(&mut self) -> Vec<WindowEvent> {
        self.take_choices();
        std::mem::take(&mut self.shared.lock().events)
    }

    /// How the picture fills the window (crate::view): fitted to it, or at its own size.
    pub fn picture_scale(&self) -> PictureScale {
        self.shared.lock().picture_scale
    }

    /// The picture fitted to the window, or at its own size (one of that PC's pixels to one of this screen's), with
    /// scroll bars where it is larger than the window. The window keeps its size.
    pub fn set_picture_scale(&self, scale: PictureScale) {
        let mut state = self.shared.lock();
        if std::mem::replace(&mut state.picture_scale, scale) != scale {
            state.scroll = (0, 0);
            state.scroll_drag = None;
            state.scrolled();
            state.repaint = true;
        }
    }

    /// Where a picture of `picture` pixels is drawn now: the presenter draws it so, and the pointer's moves map back
    /// through it (its area: the drawing area beside the scroll bars).
    pub fn placement(&self, picture: (u32, u32)) -> Placement {
        self.shared.placement(picture)
    }

    /// Tests: the control center's item `id` chosen, as the control center gives it (the window's menu command).
    pub fn choose_for_test(&self, id: u16) {
        self.shared.push(WindowEvent::Menu(id));
    }

    /// Tests: the scroll bar along the bottom used as the mouse does (mouse events as AppKit gives them, handled by
    /// the window's view as the mouse's are): its thumb taken at its middle and moved `moved` pixels to the right, or
    /// (None) a click on its track right of the thumb. False without the bar.
    pub fn scroll_bar_for_test(&self, moved: Option<i32>) -> bool {
        let (bar, scale) = {
            let state = self.shared.lock();
            (state.scroll_bars().across, state.scale.max(1.0))
        };
        let Some(bar) = bar else {
            return false;
        };
        let y = (bar.thumb.top + bar.thumb.bottom()) as i32 / 2;
        let x = match moved {
            Some(_) => (bar.thumb.left + bar.thumb.right()) as i32 / 2,
            None => (bar.thumb.right() + bar.track.right()) as i32 / 2,
        };
        let mut steps = vec![(NSEventType::LeftMouseDown, x)];
        if let Some(moved) = moved {
            steps.extend((1..=4).map(|step| (NSEventType::LeftMouseDragged, x + moved * step / 4)));
        }
        steps.push((NSEventType::LeftMouseUp, x + moved.unwrap_or(0)));
        let native = self.native.clone();
        on_main_sync(move |mtm| {
            let native = native.get(mtm);
            let number = native.window.windowNumber();
            for (kind, x) in steps {
                // The drawing area's pixels as the window's points (AppKit's: from its bottom left).
                let point = NSPoint::new(f64::from(x) / scale, f64::from(y) / scale);
                let at = native.view.convertPoint_toView(point, None);
                let Some(event) = mouse_event(kind, at, number) else {
                    return false;
                };
                match kind {
                    NSEventType::LeftMouseDown => native.view.button(&event, 0, true),
                    NSEventType::LeftMouseUp => native.view.button(&event, 0, false),
                    _ => native.view.moved(&event),
                }
            }
            true
        })
        .unwrap_or(false)
    }

    /// The drawing area's size in pixels.
    pub fn client_size(&self) -> (u32, u32) {
        self.shared.lock().size
    }

    /// The screen's DPI as the window sees it (96: 100 %; a Retina screen 192).
    pub fn dpi(&self) -> u32 {
        (96.0 * self.shared.lock().scale).round() as u32
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Ok(mut windows) = WINDOWS.lock()
            && let Some(windows) = windows.as_mut()
        {
            windows.remove(&self.number);
        }
        for (_, ours, reference) in std::mem::take(self.hotkeys.get_mut()) {
            let _ = on_main_sync(move |_mtm| carbon::unregister(reference));
            forget_hot_key(ours);
        }
        *self.center.borrow_mut() = None;
        let shared = self.shared.clone();
        let native = self.native.clone();
        let _ = on_main_sync(move |mtm| {
            shared.lock().send_shortcuts = false;
            super::event_tap::follow(&shared);
            let native = native.get(mtm);
            native.view.hold_pointer(false);
            native.window.setDelegate(None);
            native.window.orderOut(None);
            native.window.close();
            if native.counted_in_dock.get() {
                session_window(mtm, false);
            }
        });
    }
}

impl Native {
    fn show(&self, mtm: MainThreadMarker) {
        self.window.makeKeyAndOrderFront(None);
        if !self.counted_in_dock.replace(true) {
            session_window(mtm, true);
        }
    }

    pub(super) fn view(&self) -> &SessionView {
        &self.view
    }

    pub(super) fn window(&self) -> &NSWindow {
        &self.window
    }
}

fn forget_hot_key(ours: u32) {
    if let Ok(mut keys) = HOT_KEYS.lock()
        && let Some(keys) = keys.as_mut()
    {
        keys.remove(&ours);
    }
}

/// A hot key of ours was pressed (Carbon's handler, on the main thread).
fn hot_key_pressed(ours: u32) {
    let found = HOT_KEYS
        .lock()
        .ok()
        .and_then(|keys| keys.as_ref()?.get(&ours).cloned());
    if let Some((shared, id)) = found
        && let Some(shared) = shared.upgrade()
    {
        shared.push(WindowEvent::Hotkey(id));
    }
}

/// Carbon's system-wide hot keys (RegisterEventHotKey): the one way to a key that works whatever program is in front
/// without a permission. Their events come through the application's event target, which AppKit's event loop serves.
mod carbon {
    use std::ffi::c_void;
    use std::sync::Once;

    #[repr(C)]
    struct EventHotKeyId {
        signature: u32,
        id: u32,
    }

    #[repr(C)]
    struct EventTypeSpec {
        class: u32,
        kind: u32,
    }

    const fn code(text: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*text)
    }

    /// 'Qqhk': our hot keys' signature.
    const SIGNATURE: u32 = code(b"Qqhk");
    const KEYBOARD_CLASS: u32 = code(b"keyb");
    const HOT_KEY_PRESSED: u32 = 5;
    const DIRECT_OBJECT: u32 = code(b"----");
    const HOT_KEY_ID_TYPE: u32 = code(b"hkid");

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> *mut c_void;
        fn InstallEventHandler(
            target: *mut c_void,
            handler: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32,
            count: u32,
            types: *const EventTypeSpec,
            user_data: *mut c_void,
            out: *mut *mut c_void,
        ) -> i32;
        fn RegisterEventHotKey(
            key_code: u32,
            modifiers: u32,
            id: EventHotKeyId,
            target: *mut c_void,
            options: u32,
            out: *mut *mut c_void,
        ) -> i32;
        fn UnregisterEventHotKey(reference: *mut c_void) -> i32;
        fn GetEventParameter(
            event: *mut c_void,
            name: u32,
            desired_type: u32,
            actual_type: *mut u32,
            size: usize,
            actual_size: *mut usize,
            data: *mut c_void,
        ) -> i32;
    }

    extern "C" fn pressed(_call: *mut c_void, event: *mut c_void, _data: *mut c_void) -> i32 {
        let mut id = EventHotKeyId {
            signature: 0,
            id: 0,
        };
        // SAFETY: the event is a hot key's (the only kind the handler was installed for); its id is read into `id`,
        // which has the size given.
        let status = unsafe {
            GetEventParameter(
                event,
                DIRECT_OBJECT,
                HOT_KEY_ID_TYPE,
                std::ptr::null_mut(),
                std::mem::size_of::<EventHotKeyId>(),
                std::ptr::null_mut(),
                (&mut id as *mut EventHotKeyId).cast(),
            )
        };
        if status == 0 && id.signature == SIGNATURE {
            super::hot_key_pressed(id.id);
        }
        0
    }

    /// Registers the key (on the main thread); its reference, None when another program has it.
    pub(super) fn register(ours: u32, modifiers: u32, key: u32) -> Option<usize> {
        static HANDLER: Once = Once::new();
        HANDLER.call_once(|| {
            let types = [EventTypeSpec {
                class: KEYBOARD_CLASS,
                kind: HOT_KEY_PRESSED,
            }];
            // SAFETY: a handler for one event type on the application's target, for the process's life.
            unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    pressed,
                    1,
                    types.as_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
        });
        let mut reference = std::ptr::null_mut();
        // SAFETY: registers on the application's target; the reference is kept to unregister it.
        let status = unsafe {
            RegisterEventHotKey(
                key,
                modifiers,
                EventHotKeyId {
                    signature: SIGNATURE,
                    id: ours,
                },
                GetApplicationEventTarget(),
                0,
                &mut reference,
            )
        };
        (status == 0 && !reference.is_null()).then_some(reference as usize)
    }

    pub(super) fn unregister(reference: usize) {
        // SAFETY: a reference RegisterEventHotKey gave, unregistered once.
        unsafe {
            UnregisterEventHotKey(reference as *mut c_void);
        }
    }
}
