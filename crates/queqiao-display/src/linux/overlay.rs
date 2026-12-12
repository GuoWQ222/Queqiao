//! The session window's overlays on X11 (what they show and how they behave: crate::session_bar). Each is a child
//! window of the session window, so it moves, hides and goes with it and never covers other programs. They have an X
//! connection of their own: their pointer events never reach the session's input, so a click on the bar or the card
//! never goes to the other PC; the tip lets the pointer through (an empty SHAPE input region), and the bar's and the
//! tab's corners are cut round (the SHAPE bounding region). Their pictures are put with PutImage. A click on the bar
//! reaches the session window as a client message (_QUEQIAO_BAR) that it takes as a menu command, as Windows' bar
//! sends WM_SYSCOMMAND.

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ClientMessageEvent, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, ImageFormat, Rectangle, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::window::Hwnd;
use super::{Result, x11_error};
use crate::model::{BarButton, ButtonLook, Figures};
use crate::session_bar::{Bar, Canvas, INK, Pieces, Which};

/// The message a click on the bar sends the session window (data: the button's id).
pub(super) const BAR_ATOM: &str = "_QUEQIAO_BAR";
/// The cursor font's hand (XC_hand2).
const HAND: u16 = 60;

/// The X windows of the bar, the card and the tip, with their pictures (kept for Expose).
struct XPieces {
    connection: RustConnection,
    owner: u32,
    /// Where the bar's commands go: the window it is on, or the session window for a bar on a screen's own window
    /// (`commands_to`), but for the commands in `own`.
    target: u32,
    own: Vec<u16>,
    bar_atom: u32,
    gc: u32,
    depth: u8,
    windows: [u32; 4],
    pictures: [Option<Canvas>; 4],
    mapped: [bool; 4],
    /// The session window's own title bar's height (0 in full screen): the pieces go below it.
    top: i32,
}

fn index(which: Which) -> usize {
    match which {
        Which::Bar => 0,
        Which::Card => 1,
        Which::Tip => 2,
        Which::Center => 3,
    }
}

impl XPieces {
    /// Puts the piece's picture on its window (drawn, or exposed again).
    fn put(&self, at: usize) {
        if let Some(canvas) = &self.pictures[at]
            && self.mapped[at]
        {
            let _ = self.connection.put_image(
                ImageFormat::Z_PIXMAP,
                self.windows[at],
                self.gc,
                canvas.width as u16,
                canvas.height as u16,
                0,
                0,
                0,
                self.depth,
                &canvas.bytes(),
            );
        }
    }
}

impl Pieces for XPieces {
    fn place(&mut self, which: Which, (x, y, width, height): (i32, i32, i32, i32), radius: i32) {
        let at = index(which);
        let connection = &self.connection;
        let _ = connection.configure_window(
            self.windows[at],
            &ConfigureWindowAux::new()
                .x(x)
                .y(y + self.top)
                .width(width.max(1) as u32)
                .height(height.max(1) as u32)
                .stack_mode(StackMode::ABOVE),
        );
        // Round corners: each row of the window, shortened where the corners are cut.
        let rows: Vec<Rectangle> = (0..height)
            .map(|row| {
                let r = radius as f32;
                let from_edge = (row as f32 + 0.5).min(height as f32 - row as f32 - 0.5);
                let inset = if from_edge < r {
                    (r - (r * r - (r - from_edge).powi(2)).max(0.0).sqrt()).round() as i32
                } else {
                    0
                };
                Rectangle {
                    x: inset as i16,
                    y: row as i16,
                    width: (width - 2 * inset).max(0) as u16,
                    height: 1,
                }
            })
            .collect();
        let _ = connection.shape_rectangles(
            shape::SO::SET,
            shape::SK::BOUNDING,
            ClipOrdering::Y_SORTED,
            self.windows[at],
            0,
            0,
            &rows,
        );
        if !self.mapped[at] {
            let _ = connection.map_window(self.windows[at]);
            self.mapped[at] = true;
        }
    }

    fn draw(&mut self, which: Which, canvas: Canvas) {
        let at = index(which);
        self.pictures[at] = Some(canvas);
        self.put(at);
    }

    fn hide(&mut self, which: Which) {
        let at = index(which);
        if self.mapped[at] {
            let _ = self.connection.unmap_window(self.windows[at]);
            self.mapped[at] = false;
        }
    }

    fn move_to(&mut self, which: Which, x: i32, y: i32) {
        let _ = self.connection.configure_window(
            self.windows[index(which)],
            &ConfigureWindowAux::new().x(x).y(y + self.top),
        );
    }

    fn send(&self, id: u16) {
        let to = if self.own.contains(&id) {
            self.owner
        } else {
            self.target
        };
        let message = ClientMessageEvent::new(32, to, self.bar_atom, [u32::from(id), 0, 0, 0, 0]);
        let _ = self
            .connection
            .send_event(false, to, EventMask::NO_EVENT, message);
        let _ = self.connection.flush();
    }

    /// The control center's button: with where it ends (in the window the bar is on, its title bar included), for the
    /// control center to open under it. Only to that window: the anchor is in its coordinates.
    fn send_from(&self, id: u16, (x, y): (i32, i32)) {
        if id != crate::model::BAR_MORE || (self.target != self.owner && !self.own.contains(&id)) {
            self.send(id);
            return;
        }
        let data = [u32::from(id), 1, x as u32, (y + self.top) as u32, 0];
        let message = ClientMessageEvent::new(32, self.owner, self.bar_atom, data);
        let _ = self
            .connection
            .send_event(false, self.owner, EventMask::NO_EVENT, message);
        let _ = self.connection.flush();
    }
}

pub struct SessionOverlay {
    bar: Bar,
    x: XPieces,
    /// The session window's size, its title bar included.
    size: (i32, i32),
}

impl SessionOverlay {
    /// The overlays of the session window `owner` (the other PC's `name`), with the bar's `buttons`.
    pub fn new(owner: Hwnd, name: &str, buttons: Vec<BarButton>) -> Result<SessionOverlay> {
        let (connection, _) = x11rb::connect(None).map_err(x11_error)?;
        let owner = owner.0 as u32;
        let geometry = connection
            .get_geometry(owner)
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?;
        let area = (i32::from(geometry.width), i32::from(geometry.height));
        let depth = geometry.depth;
        let bar_atom = connection
            .intern_atom(false, BAR_ATOM.as_bytes())
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?
            .atom;
        // The pointer over the picture brings the bar out; the window's size places the overlays.
        connection
            .change_window_attributes(
                owner,
                &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(
                    EventMask::POINTER_MOTION
                        | EventMask::LEAVE_WINDOW
                        | EventMask::STRUCTURE_NOTIFY,
                ),
            )
            .map_err(x11_error)?;
        let hand = {
            let font = connection.generate_id().map_err(x11_error)?;
            let cursor = connection.generate_id().map_err(x11_error)?;
            connection.open_font(font, b"cursor").map_err(x11_error)?;
            connection
                .create_glyph_cursor(
                    cursor,
                    font,
                    font,
                    HAND,
                    HAND + 1,
                    0,
                    0,
                    0,
                    0xFFFF,
                    0xFFFF,
                    0xFFFF,
                )
                .map_err(x11_error)?;
            connection.close_font(font).map_err(x11_error)?;
            cursor
        };
        let make = |events: EventMask, cursor: u32| -> Result<u32> {
            let window = connection.generate_id().map_err(x11_error)?;
            connection
                .create_window(
                    x11rb::COPY_DEPTH_FROM_PARENT,
                    window,
                    owner,
                    0,
                    0,
                    1,
                    1,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    x11rb::COPY_FROM_PARENT,
                    &CreateWindowAux::new()
                        .background_pixel(INK)
                        .event_mask(events)
                        .cursor(cursor),
                )
                .map_err(x11_error)?;
            Ok(window)
        };
        let bar = make(
            EventMask::EXPOSURE
                | EventMask::POINTER_MOTION
                | EventMask::ENTER_WINDOW
                | EventMask::LEAVE_WINDOW
                | EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE,
            hand,
        )?;
        // The card takes the pointer: it is dragged about and has a close button.
        let card = make(
            EventMask::EXPOSURE
                | EventMask::POINTER_MOTION
                | EventMask::LEAVE_WINDOW
                | EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE,
            x11rb::NONE,
        )?;
        let center = make(EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE, hand)?;
        let tip = make(EventMask::EXPOSURE, x11rb::NONE)?;
        connection.free_cursor(hand).map_err(x11_error)?;
        // The tip lets the pointer through to the picture.
        connection
            .shape_rectangles(
                shape::SO::SET,
                shape::SK::INPUT,
                ClipOrdering::UNSORTED,
                tip,
                0,
                0,
                &[],
            )
            .map_err(x11_error)?;
        let gc = connection.generate_id().map_err(x11_error)?;
        connection
            .create_gc(gc, bar, &CreateGCAux::new())
            .map_err(x11_error)?;
        let mut overlay = SessionOverlay {
            bar: Bar::new(name, buttons, area),
            x: XPieces {
                connection,
                owner,
                target: owner,
                own: Vec::new(),
                bar_atom,
                gc,
                depth,
                windows: [bar, card, tip, center],
                pictures: [None, None, None, None],
                mapped: [false; 4],
                top: 0,
            },
            size: area,
        };
        overlay.tick();
        Ok(overlay)
    }

    /// A bar on a screen's own window: its buttons' commands go to the session window `target` (`Window::raw_handle`), End
    /// included, but for those in `own`, which the window it is on takes (full screen, its own control center).
    pub fn commands_to(&mut self, target: usize, own: &[u16]) {
        self.x.target = target as u32;
        self.x.own = own.to_vec();
    }

    /// Shows or hides the card of figures.
    pub fn set_card(&mut self, on: bool) {
        self.bar.set_card(&mut self.x, on);
        let _ = self.x.connection.flush();
    }

    pub fn card_shown(&self) -> bool {
        self.bar.card_shown()
    }

    /// Whether the person closed the card with its button since the last call (the session unticks its menu item).
    pub fn take_card_closed(&mut self) -> bool {
        self.bar.take_card_closed()
    }

    /// Tests: the card dragged by (dx, dy) pixels as the pointer drags it (then whether it is still inside the session
    /// window).
    pub fn drag_card_for_test(&mut self, dx: i32, dy: i32) -> bool {
        let inside = self.bar.drag_card_for_test(&mut self.x, dx, dy);
        let _ = self.x.connection.flush();
        inside
    }

    /// Tests: a click on the card's close button.
    pub fn close_card_for_test(&mut self) {
        self.bar.close_card_for_test(&mut self.x);
        let _ = self.x.connection.flush();
    }

    /// Tests: for the bar and the card, whether each shows (viewable: mapped, in a mapped window), and whether it is in
    /// front of the session window (a child always is, over its parent, while it shows).
    pub fn shown_for_test(&self) -> ((bool, bool), (bool, bool)) {
        let state = |window: u32| {
            let viewable = self
                .x
                .connection
                .get_window_attributes(window)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|reply| {
                    reply.map_state == x11rb::protocol::xproto::MapState::VIEWABLE
                });
            (viewable, viewable)
        };
        (state(self.x.windows[0]), state(self.x.windows[1]))
    }

    /// Tests: the pointer near the top of the session window, as the person puts it to bring the bar out.
    pub fn point_at_top_for_test(&mut self) {
        self.bar.point_at_top_for_test();
    }

    /// Tests: whether the bar is out and shows, with where it is.
    pub fn bar_seen_for_test(&self) -> (bool, String) {
        let ((shown, _), _) = self.shown_for_test();
        let (_, (x, y, width, height)) = self.bar.piece(Which::Bar);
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
        let inside = self.bar.drag_bar_for_test(&mut self.x, dx, dy);
        let _ = self.x.connection.flush();
        inside
    }

    /// Tests: a click on the bar's button `id`: false when the bar does not show that button now.
    pub fn click_for_test(&self, id: u16) -> bool {
        self.bar.click_for_test(&self.x, id)
    }

    /// Tests: the button `index` drawn as under the pointer (its highlight, and its tip when the bar has no labels).
    pub fn hover_for_test(&mut self, index: Option<usize>) {
        self.bar.hover_for_test(index);
    }

    /// New figures (once a second): the card is drawn again.
    pub fn set_figures(&mut self, figures: Figures) {
        self.bar.set_figures(&mut self.x, figures);
        let _ = self.x.connection.flush();
    }

    /// Show the viewing controls, or restore the normal bar with None.
    pub fn set_viewing(&mut self, toolbar:Option<bool>, buttons:Vec<BarButton>) {
        self.bar.set_viewing(toolbar,buttons);
        self.tick();
    }

    pub fn set_button(&mut self, id: u16, label: &str, look: ButtonLook) {
        let changed = self.bar.set_button(id, label, look);
        if changed {
            self.bar.tick(&mut self.x);
            let _ = self.x.connection.flush();
        }
    }

    /// Where the bar's button `id` ends (its bottom right, in the session window), while it shows.
    pub fn anchor_of(&self, id: u16) -> Option<(i32, i32)> {
        self.bar.anchor_of(id).map(|(x, y)| (x, y + self.x.top))
    }

    /// Follows the pointer and the session window's size, brings the bar out or tucks it away. Called often (the
    /// session's loop); it only draws what changed.
    pub fn tick(&mut self) {
        while let Ok(Some(event)) = self.x.connection.poll_for_event() {
            self.handle(event);
        }
        // Below the session window's own title bar (none in full screen): the bar shows in a window too, with the
        // control center on it (the user, 2026-12-03: no control center button in the title bar).
        let top = super::window::bar_height_of(self.x.owner);
        if top != self.x.top {
            self.x.top = top;
            self.bar.resized(self.size.0, self.size.1 - top);
        }
        self.bar.tick(&mut self.x);
        let _ = self.x.connection.flush();
    }

    fn handle(&mut self, event: Event) {
        let [bar, card, _, center] = self.x.windows;
        let owner = self.x.owner;
        match event {
            Event::ButtonRelease(e) if e.event==center && e.detail==1 => {
                let (_, (x,y,w,h))=self.bar.piece(Which::Center);
                self.x.send_from(crate::BAR_MORE,(x+w,y+h));
            }
            Event::Expose(expose) if expose.count == 0 => {
                for at in 0..4 {
                    if self.x.windows[at] == expose.window {
                        self.x.put(at);
                    }
                }
            }
            Event::ConfigureNotify(configure) if configure.window == owner => {
                self.size = (i32::from(configure.width), i32::from(configure.height));
                self.bar.resized(self.size.0, self.size.1 - self.x.top);
            }
            // In the pieces' coordinates (from the title bar's bottom).
            Event::MotionNotify(motion) if motion.event == owner => {
                self.bar.pointer_at(Some((
                    i32::from(motion.event_x),
                    i32::from(motion.event_y) - self.x.top,
                )));
            }
            Event::MotionNotify(motion) if motion.event == bar => {
                self.bar.bar_motion(
                    &mut self.x,
                    i32::from(motion.event_x),
                    i32::from(motion.event_y),
                    (i32::from(motion.root_x), i32::from(motion.root_y)),
                );
            }
            Event::EnterNotify(enter) if enter.event == bar => {
                self.bar
                    .bar_enter(i32::from(enter.event_x), i32::from(enter.event_y));
            }
            Event::LeaveNotify(leave) if leave.event == bar => self.bar.bar_leave(),
            // Out of the session window (not into the bar, its child).
            Event::LeaveNotify(leave)
                if leave.event == owner
                    && leave.detail != x11rb::protocol::xproto::NotifyDetail::INFERIOR =>
            {
                self.bar.pointer_at(None);
            }
            // The card: dragged (the press grabs the pointer until it is let go), closed with its button.
            Event::ButtonPress(press) if press.event == card && press.detail == 1 => {
                self.bar.card_press(
                    i32::from(press.event_x),
                    i32::from(press.event_y),
                    (i32::from(press.root_x), i32::from(press.root_y)),
                );
            }
            Event::MotionNotify(motion) if motion.event == card => {
                self.bar.card_motion(
                    &mut self.x,
                    i32::from(motion.event_x),
                    i32::from(motion.event_y),
                    (i32::from(motion.root_x), i32::from(motion.root_y)),
                );
            }
            Event::ButtonRelease(release) if release.event == card && release.detail == 1 => {
                self.bar.card_release(
                    &mut self.x,
                    i32::from(release.event_x),
                    i32::from(release.event_y),
                );
            }
            Event::LeaveNotify(leave) if leave.event == card => self.bar.card_leave(&mut self.x),
            Event::ButtonPress(press) if press.event == bar && press.detail == 1 => {
                self.bar.bar_press(
                    i32::from(press.event_x),
                    i32::from(press.event_y),
                    (i32::from(press.root_x), i32::from(press.root_y)),
                );
            }
            Event::ButtonRelease(release) if release.event == bar && release.detail == 1 => {
                self.bar.bar_release(
                    &mut self.x,
                    i32::from(release.event_x),
                    i32::from(release.event_y),
                );
            }
            _ => {}
        }
    }
}

impl Drop for SessionOverlay {
    fn drop(&mut self) {
        for window in self.x.windows {
            let _ = self.x.connection.destroy_window(window);
        }
        let _ = self.x.connection.free_gc(self.x.gc);
        let _ = self.x.connection.flush();
    }
}
