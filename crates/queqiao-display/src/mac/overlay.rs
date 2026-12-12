//! The session window's overlays on macOS (what they show and how they behave: crate::session_bar). Each is a
//! borderless child window of the session's NSWindow, so it moves and goes with it (into full screen too) and never
//! covers other programs; it never becomes the key window, so the session keeps the keyboard. A click on the bar or
//! the card stays there (it is their own window's), the tip lets the pointer through. Their pictures are drawn in
//! points (the bar's sizes are a 100 % screen's) and shown by their layer, its corners round.
//!
//! The pointer over these windows comes from their views on the main thread; the session's loop takes it in `tick`,
//! with the pointer over the picture and the window's size, which bring the bar out and place it.

use std::sync::{Arc, Mutex};

use dispatch2::MainThreadBound;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSCursor, NSEvent, NSResponder, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CATransaction;

use super::main_loop::{on_main, on_main_sync};
use super::window::{Native, Shared, find};
use super::{Error, Hwnd, Result};
use crate::model::{BarButton, ButtonLook, Figures};
use crate::session_bar::{Bar, Canvas, Pieces, Which};

/// What the pointer did over one of the overlay windows (positions in its points, the screen's from its top left).
#[derive(Clone, Copy, Debug)]
enum Input {
    Enter(Which, i32, i32),
    Motion(Which, i32, i32, (i32, i32)),
    Leave(Which),
    Press(Which, i32, i32, (i32, i32)),
    Release(Which, i32, i32),
}

type Inputs = Arc<Mutex<Vec<Input>>>;

struct PieceState {
    which: Which,
    inputs: Inputs,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements beyond initWithFrame: (called in `new`); no Drop.
    #[unsafe(super(NSView, NSResponder, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "QueqiaoBarPiece"]
    #[ivars = PieceState]
    struct PieceView;

    impl PieceView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            let (x, y) = self.place(event);
            self.input(Input::Enter(self.ivars().which, x, y));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.input(Input::Leave(self.ivars().which));
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let (x, y) = self.place(event);
            self.input(Input::Motion(self.ivars().which, x, y, screen_point()));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let (x, y) = self.place(event);
            self.input(Input::Motion(self.ivars().which, x, y, screen_point()));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let (x, y) = self.place(event);
            self.input(Input::Press(self.ivars().which, x, y, screen_point()));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let (x, y) = self.place(event);
            self.input(Input::Release(self.ivars().which, x, y));
        }

        /// A hand over the bar's buttons, the arrow over the card.
        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, _event: &NSEvent) {
            if matches!(self.ivars().which, Which::Bar | Which::Center) {
                NSCursor::pointingHandCursor().set();
            } else {
                NSCursor::arrowCursor().set();
            }
        }
    }

    unsafe impl NSObjectProtocol for PieceView {}
);

impl PieceView {
    fn new(mtm: MainThreadMarker, which: Which, inputs: Inputs) -> Retained<PieceView> {
        let this = PieceView::alloc(mtm).set_ivars(PieceState { which, inputs });
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        // SAFETY: NSView's designated initializer.
        let view: Retained<PieceView> = unsafe { msg_send![super(this), initWithFrame: frame] };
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
        view
    }

    fn place(&self, event: &NSEvent) -> (i32, i32) {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        (point.x.round() as i32, point.y.round() as i32)
    }

    fn input(&self, input: Input) {
        if let Ok(mut inputs) = self.ivars().inputs.lock() {
            inputs.push(input);
        }
    }
}

/// The pointer on the screen, in points from the main screen's top left.
fn screen_point() -> (i32, i32) {
    let point = NSEvent::mouseLocation();
    let top = main_screen_height();
    (point.x.round() as i32, (top - point.y).round() as i32)
}

fn main_screen_height() -> f64 {
    objc2_core_graphics::CGDisplayBounds(objc2_core_graphics::CGMainDisplayID())
        .size
        .height
}

/// The bar, figures, tooltip and viewing control center on the main thread.
struct Children {
    windows: [Retained<NSWindow>; 4],
}

fn index(which: Which) -> usize {
    match which {
        Which::Bar => 0,
        Which::Card => 1,
        Which::Tip => 2,
        Which::Center => 3,
    }
}

/// The overlay windows as the shared bar uses them (each call posted to the main thread).
struct MacPieces {
    shared: Arc<Shared>,
    native: Arc<MainThreadBound<Native>>,
    children: Arc<MainThreadBound<Children>>,
}

impl Pieces for MacPieces {
    fn place(&mut self, which: Which, place: (i32, i32, i32, i32), radius: i32) {
        let (native, children) = (self.native.clone(), self.children.clone());
        let _ = on_main(move |mtm| {
            let (parent, child) = (
                native.get(mtm).window(),
                &children.get(mtm).windows[index(which)],
            );
            child.setFrame_display(frame_on_screen(native.get(mtm), place), true);
            if let Some(view) = child.contentView()
                && let Some(layer) = view.layer()
            {
                layer.setCornerRadius(f64::from(radius));
                layer.setMasksToBounds(true);
            }
            if child.parentWindow().is_none() {
                // AppKit shows the child with its parent. Ordering it front separately also reveals a hidden desktop.
                // SAFETY: the child is kept (Children) until removed from the parent, on drop at the latest.
                unsafe { parent.addChildWindow_ordered(child, NSWindowOrderingMode::Above) };
            }
        });
    }

    fn draw(&mut self, which: Which, canvas: Canvas) {
        let Some(image) = super::present::bgra_image(
            &canvas.bytes(),
            canvas.width.max(1) as usize,
            canvas.height.max(1) as usize,
        ) else {
            return;
        };
        let image = super::present::SendImage::new(image);
        let children = self.children.clone();
        let _ = on_main(move |mtm| {
            let child = &children.get(mtm).windows[index(which)];
            if let Some(view) = child.contentView()
                && let Some(layer) = view.layer()
            {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                image.set_as_contents(&layer);
                CATransaction::commit();
            }
        });
    }

    fn hide(&mut self, which: Which) {
        let (native, children) = (self.native.clone(), self.children.clone());
        let _ = on_main(move |mtm| {
            let child = &children.get(mtm).windows[index(which)];
            native.get(mtm).window().removeChildWindow(child);
            child.orderOut(None);
        });
    }

    fn move_to(&mut self, which: Which, x: i32, y: i32) {
        let (native, children) = (self.native.clone(), self.children.clone());
        let _ = on_main(move |mtm| {
            let child = &children.get(mtm).windows[index(which)];
            let size = child.frame().size;
            let frame = frame_on_screen(
                native.get(mtm),
                (x, y, size.width as i32, size.height as i32),
            );
            child.setFrameOrigin(frame.origin);
        });
    }

    fn send(&self, id: u16) {
        self.shared.bar_command(id);
    }

    fn send_from(&self, id: u16, anchor: (i32, i32)) {
        self.shared.bar_command_at(id, anchor);
    }
}

/// Where (x, y, width, height) in the session window's drawing area (points from its top left) lies on the screen
/// (AppKit's: points from the main screen's bottom left).
fn frame_on_screen(native: &Native, (x, y, width, height): (i32, i32, i32, i32)) -> NSRect {
    let view = native.view();
    let area = native
        .window()
        .convertRectToScreen(view.convertRect_toView(view.bounds(), None));
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    NSRect::new(
        NSPoint::new(
            area.origin.x + f64::from(x),
            area.origin.y + area.size.height - f64::from(y) - height,
        ),
        NSSize::new(width, height),
    )
}

pub struct SessionOverlay {
    bar: Bar,
    pieces: MacPieces,
    inputs: Inputs,
    /// The pointer over the picture last given to the bar (points).
    pointer: Option<(i32, i32)>,
}

impl SessionOverlay {
    /// The overlays of the session window `owner` (the other PC's `name`), with the bar's `buttons`.
    pub fn new(owner: Hwnd, name: &str, buttons: Vec<BarButton>) -> Result<SessionOverlay> {
        let (shared, native) =
            find(owner).ok_or_else(|| Error::from("the session window is not open"))?;
        let inputs: Inputs = Arc::new(Mutex::new(Vec::new()));
        let view_inputs = inputs.clone();
        let children = on_main_sync(move |mtm| {
            let make = |which: Which| {
                let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
                // SAFETY: a new borderless window, released by Rust (not when closed).
                let window = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        NSWindow::alloc(mtm),
                        frame,
                        NSWindowStyleMask::Borderless,
                        NSBackingStoreType::Buffered,
                        false,
                    )
                };
                // SAFETY: kept in Children until closed on the main thread.
                unsafe { window.setReleasedWhenClosed(false) };
                window.setOpaque(false);
                window.setBackgroundColor(Some(&NSColor::clearColor()));
                window.setHasShadow(false);
                // The tip lets the pointer through to the picture.
                window.setIgnoresMouseEvents(which == Which::Tip);
                let view = PieceView::new(mtm, which, view_inputs.clone());
                view.setWantsLayer(true);
                window.setContentView(Some(&view));
                window
            };
            MainThreadBound::new(
                Children {
                    windows: [make(Which::Bar), make(Which::Card), make(Which::Tip),make(Which::Center)],
                },
                mtm,
            )
        })?;
        let scale = shared.scale().max(1.0);
        let (width, height) = shared.size();
        let area = (
            (f64::from(width) / scale).round() as i32,
            (f64::from(height) / scale).round() as i32,
        );
        let mut overlay = SessionOverlay {
            bar: Bar::new(name, buttons, area),
            pieces: MacPieces {
                shared,
                native,
                children: Arc::new(children),
            },
            inputs,
            pointer: None,
        };
        overlay.tick();
        Ok(overlay)
    }

    /// Shows or hides the card of figures.
    pub fn set_card(&mut self, on: bool) {
        self.bar.set_card(&mut self.pieces, on);
    }

    pub fn card_shown(&self) -> bool {
        self.bar.card_shown()
    }

    /// Whether the person closed the card with its button since the last call (the session unticks its menu item).
    pub fn take_card_closed(&mut self) -> bool {
        self.bar.take_card_closed()
    }

    /// Tests: the card dragged by (dx, dy) points as the pointer drags it (then whether it is still inside the
    /// session window).
    pub fn drag_card_for_test(&mut self, dx: i32, dy: i32) -> bool {
        self.bar.drag_card_for_test(&mut self.pieces, dx, dy)
    }

    /// Tests: a click on the card's close button.
    pub fn close_card_for_test(&mut self) {
        self.bar.close_card_for_test(&mut self.pieces);
    }

    /// Tests: for the bar and the card, whether each shows, and whether it is in front of the session window (a child
    /// window always is while it shows).
    pub fn shown_for_test(&self) -> ((bool, bool), (bool, bool)) {
        let state = |which: Which| {
            let (shown, _) = self.bar.piece(which);
            (shown, shown)
        };
        (state(Which::Bar), state(Which::Card))
    }

    /// Tests: the pointer near the top of the session window, as the person puts it to bring the bar out.
    pub fn point_at_top_for_test(&mut self) {
        self.bar.point_at_top_for_test();
    }

    /// Tests: whether the bar is out and shows, with where it is.
    pub fn bar_seen_for_test(&self) -> (bool, String) {
        let (shown, (x, y, width, height)) = self.bar.piece(Which::Bar);
        (
            shown && self.bar.bar_out(),
            format!("bar at {x},{y} {width}x{height}"),
        )
    }

    /// Tests: keeps the bar out whatever the pointer does (for a picture of it).
    pub fn keep_bar_out(&mut self, on: bool) {
        self.bar.keep_bar_out(on);
    }

    /// Where the person dragged the bar (ten-thousandths of its room across and down), to keep for the next session; None:
    /// the top centre.
    pub fn bar_place(&self) -> Option<(u16, u16)> {
        self.bar.bar_place()
    }

    /// Puts the bar where it was left (the last session's [`SessionOverlay::bar_place`]).
    pub fn set_bar_place(&mut self, place: Option<(u16, u16)>) {
        self.bar.set_bar_place(place);
    }

    /// Tests: the bar dragged by (dx, dy) pixels as the pointer drags it (then whether it is still inside the session
    /// window, and the drag clicked nothing).
    pub fn drag_bar_for_test(&mut self, dx: i32, dy: i32) -> bool {
        self.bar.drag_bar_for_test(&mut self.pieces, dx, dy)
    }

    /// Tests: a click on the bar's button `id`: false when the bar does not show that button now.
    pub fn click_for_test(&self, id: u16) -> bool {
        self.bar.click_for_test(&self.pieces, id)
    }

    /// Tests: the button `index` drawn as under the pointer (its highlight, and its tip when the bar has no labels).
    pub fn hover_for_test(&mut self, index: Option<usize>) {
        self.bar.hover_for_test(index);
    }

    /// New figures (once a second): the card is drawn again.
    pub fn set_figures(&mut self, figures: Figures) {
        self.bar.set_figures(&mut self.pieces, figures);
    }

    /// Show the viewing controls, or restore the normal bar with None.
    pub fn set_viewing(&mut self, toolbar:Option<bool>, buttons:Vec<BarButton>) {
        self.bar.set_viewing(toolbar,buttons);
        self.tick();
    }

    pub fn set_button(&mut self, id: u16, label: &str, look: ButtonLook) {
        if self.bar.set_button(id, label, look) {
            self.bar.tick(&mut self.pieces);
        }
    }

    /// Where the bar's button `id` ends (its bottom right, in the session window), while it shows.
    pub fn anchor_of(&self, id: u16) -> Option<(i32, i32)> {
        self.bar.anchor_of(id)
    }

    /// Follows the pointer and the session window's size, brings the bar out or tucks it away. Called often (the
    /// session's loop); it only draws what changed.
    pub fn tick(&mut self) {
        let shared = &self.pieces.shared;
        let scale = shared.scale().max(1.0);
        let (width, height) = shared.size();
        self.bar.resized(
            (f64::from(width) / scale).round() as i32,
            (f64::from(height) / scale).round() as i32,
        );
        let pointer = shared.pointer().map(|(x, y)| {
            (
                (f64::from(x) / scale).round() as i32,
                (f64::from(y) / scale).round() as i32,
            )
        });
        if pointer != self.pointer {
            self.pointer = pointer;
            self.bar.pointer_at(pointer);
        }
        let inputs = self
            .inputs
            .lock()
            .map(|mut inputs| std::mem::take(&mut *inputs))
            .unwrap_or_default();
        for input in inputs {
            match input {
                Input::Enter(Which::Bar, x, y) => self.bar.bar_enter(x, y),
                Input::Motion(Which::Bar, x, y, root) => {
                    self.bar.bar_motion(&mut self.pieces, x, y, root)
                }
                Input::Leave(Which::Bar) => self.bar.bar_leave(),
                Input::Press(Which::Bar, x, y, root) => self.bar.bar_press(x, y, root),
                Input::Release(Which::Center,_,_) => {
                    let (_, (x,y,w,h))=self.bar.piece(Which::Center);
                    self.pieces.send_from(crate::BAR_MORE,(x+w,y+h));
                }
                Input::Release(Which::Bar, x, y) => self.bar.bar_release(&mut self.pieces, x, y),
                Input::Press(Which::Card, x, y, root) => self.bar.card_press(x, y, root),
                Input::Motion(Which::Card, x, y, root) => {
                    self.bar.card_motion(&mut self.pieces, x, y, root)
                }
                Input::Release(Which::Card, x, y) => self.bar.card_release(&mut self.pieces, x, y),
                Input::Leave(Which::Card) => self.bar.card_leave(&mut self.pieces),
                _ => {}
            }
        }
        self.bar.tick(&mut self.pieces);
    }
}

impl Drop for SessionOverlay {
    fn drop(&mut self) {
        let (native, children) = (self.pieces.native.clone(), self.pieces.children.clone());
        let _ = on_main_sync(move |mtm| {
            for child in &children.get(mtm).windows {
                native.get(mtm).window().removeChildWindow(child);
                child.orderOut(None);
                child.close();
            }
        });
    }
}
