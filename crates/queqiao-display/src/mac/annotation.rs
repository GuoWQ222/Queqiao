//! Drawing on the controlled Mac's screen (crate::annotation has what is drawn and its limits): a borderless window
//! over the shown screen that takes no click, key or focus (it ignores the mouse and never becomes key), on every
//! space and over full-screen programs, below the session banner's level so it never covers the banner. Screen
//! capture takes it in, so the viewer sees the strokes in the picture.
//!
//! As on Windows, a thread of its own takes the steps and draws them into a picture (crate::annotation's Canvas,
//! premultiplied BGRA), at most 60 times a second; the main thread only puts each finished picture on the window's
//! layer. The area is in CoreGraphics' global display coordinates (points from the main screen's top left), as the
//! Mac's input injection has the screen.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dispatch2::MainThreadBound;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFloatingWindowLevel, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CATransaction;

use super::main_loop::{on_main, on_main_sync};
use super::present::SendImage;
use crate::annotation::{
    BATCH, BannerPlace, Canvas, DrawingArea, Op, banner_rect, pixel, screen_width,
};

/// At most this often on the screen.
const FRAME: Duration = Duration::from_millis(16);

/// The window on the main thread.
struct Shown {
    window: Retained<NSWindow>,
}

/// The drawing's thread: the steps go to it (at most `queue` waiting), it draws them.
pub(crate) struct Painter {
    steps: SyncSender<Op>,
    quit: Arc<AtomicBool>,
    place: Arc<AtomicU8>,
}

impl Painter {
    pub(crate) fn start(area: DrawingArea, queue: usize) -> Result<Painter, String> {
        let window = Arc::new(
            on_main_sync(move |mtm| make_window(mtm, area)).map_err(|error| error.message())?,
        );
        let (steps, inbox) = mpsc::sync_channel(queue);
        let quit = Arc::new(AtomicBool::new(false));
        let place = Arc::new(AtomicU8::new(BannerPlace::Unknown.code()));
        let (stop, found) = (quit.clone(), place.clone());
        std::thread::Builder::new()
            .name("queqiao-drawing".into())
            .spawn(move || Surface::new(area, window, found).run(&inbox, &stop))
            .map_err(|error| format!("the drawing's thread: {error}"))?;
        Ok(Painter { steps, quit, place })
    }

    /// False when the queue is full (the step is not taken).
    pub(crate) fn send(&self, op: Op) -> bool {
        self.steps.try_send(op).is_ok()
    }

    pub(crate) fn banner_place(&self) -> BannerPlace {
        BannerPlace::from_code(self.place.load(Ordering::Relaxed))
    }
}

impl Drop for Painter {
    /// The thread takes its window down and ends by itself, within a step; never waited for.
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
        let _ = self.steps.try_send(Op::Quit);
    }
}

/// The window's frame for `area` (AppKit counts from the main screen's bottom left).
fn frame_of(area: DrawingArea) -> NSRect {
    let top = objc2_core_graphics::CGDisplayBounds(objc2_core_graphics::CGMainDisplayID())
        .size
        .height;
    NSRect::new(
        NSPoint::new(
            f64::from(area.left),
            top - f64::from(area.top) - f64::from(area.height),
        ),
        NSSize::new(f64::from(area.width), f64::from(area.height)),
    )
}

fn make_window(mtm: objc2::MainThreadMarker, area: DrawingArea) -> MainThreadBound<Shown> {
    // SAFETY: a new borderless window, released by Rust (not when closed).
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame_of(area),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: kept in `Shown` until closed on the main thread.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(false);
    window.setIgnoresMouseEvents(true);
    // Under the banner (an always-on-top window at the floating level), over every other window.
    window.setLevel(NSFloatingWindowLevel - 1);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    if let Some(view) = window.contentView() {
        view.setWantsLayer(true);
    }
    window.orderFrontRegardless();
    MainThreadBound::new(Shown { window }, mtm)
}

/// The picture and what changed in it since it was last shown.
struct Surface {
    window: Arc<MainThreadBound<Shown>>,
    area: DrawingArea,
    pixels: Vec<u32>,
    changed: bool,
    /// The newest picture not yet on the window (the main thread takes the latest).
    waiting: Arc<Mutex<Option<SendImage>>>,
    place: Arc<AtomicU8>,
}

impl Surface {
    fn new(
        area: DrawingArea,
        window: Arc<MainThreadBound<Shown>>,
        place: Arc<AtomicU8>,
    ) -> Surface {
        Surface {
            window,
            area,
            pixels: vec![0; area.width as usize * area.height as usize],
            changed: false,
            waiting: Arc::new(Mutex::new(None)),
            place,
        }
    }

    fn canvas(&mut self) -> Canvas<'_> {
        Canvas {
            pixels: &mut self.pixels,
            width: self.area.width as usize,
            height: self.area.height as usize,
        }
    }

    fn apply(&mut self, op: Op, quit: &AtomicBool) {
        let area = self.area;
        let at = |(x, y): (u16, u16)| (pixel(x, area.width), pixel(y, area.height));
        match op {
            Op::Dot {
                at: p,
                colour,
                width,
            } => {
                let changed = self
                    .canvas()
                    .line(at(p), at(p), screen_width(width, area), colour);
                self.changed |= changed.is_some();
            }
            Op::Line {
                from,
                to,
                colour,
                width,
            } => {
                let changed =
                    self.canvas()
                        .line(at(from), at(to), screen_width(width, area), colour);
                self.changed |= changed.is_some();
            }
            Op::Clear => {
                self.canvas().clear();
                self.changed = true;
            }
            Op::Redraw { area, strokes } => {
                if area != self.area {
                    self.area = area;
                    self.pixels = vec![0; area.width as usize * area.height as usize];
                    let window = self.window.clone();
                    let _ = on_main(move |mtm| {
                        window
                            .get(mtm)
                            .window
                            .setFrame_display(frame_of(area), true);
                    });
                }
                self.canvas().clear();
                let at = |(x, y): (u16, u16)| (pixel(x, area.width), pixel(y, area.height));
                for stroke in strokes {
                    if quit.load(Ordering::Relaxed) {
                        return;
                    }
                    let width = screen_width(stroke.width, area);
                    let mut previous = None;
                    for point in stroke.points {
                        let from = previous.unwrap_or(point);
                        self.canvas()
                            .line(at(from), at(point), width, stroke.colour);
                        previous = Some(point);
                    }
                }
                self.changed = true;
            }
            Op::Quit => {}
        }
    }

    /// The picture on the window (the whole of it: Core Animation composes it).
    fn present(&mut self) {
        self.changed = false;
        let bytes: Vec<u8> = self.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        let Some(image) = super::present::premultiplied_image(
            &bytes,
            self.area.width as usize,
            self.area.height as usize,
        ) else {
            return;
        };
        let first = self
            .waiting
            .lock()
            .map(|mut waiting| waiting.replace(SendImage::new(image)).is_none())
            .unwrap_or(false);
        if first {
            let (waiting, window) = (self.waiting.clone(), self.window.clone());
            let _ = on_main(move |mtm| {
                let Some(image) = waiting.lock().ok().and_then(|mut w| w.take()) else {
                    return;
                };
                if let Some(view) = window.get(mtm).window.contentView()
                    && let Some(layer) = view.layer()
                {
                    CATransaction::begin();
                    CATransaction::setDisableActions(true);
                    image.set_as_contents(&layer);
                    CATransaction::commit();
                }
            });
        }
        // The banner's level is above the drawing's: below it whenever there is one.
        let place = if banner_rect().is_some() {
            BannerPlace::Below
        } else {
            BannerPlace::NoBanner
        };
        self.place.store(place.code(), Ordering::Relaxed);
    }

    fn run(mut self, inbox: &Receiver<Op>, quit: &AtomicBool) {
        let mut shown_at = Instant::now();
        'thread: loop {
            if quit.load(Ordering::Relaxed) {
                break 'thread;
            }
            let wait = if self.changed {
                FRAME.saturating_sub(shown_at.elapsed())
            } else {
                Duration::from_millis(50)
            };
            match inbox.recv_timeout(wait) {
                Ok(Op::Quit) | Err(RecvTimeoutError::Disconnected) => break 'thread,
                Ok(op) => {
                    self.apply(op, quit);
                    for _ in 1..BATCH {
                        if quit.load(Ordering::Relaxed) {
                            break 'thread;
                        }
                        match inbox.try_recv() {
                            Ok(Op::Quit) => break 'thread,
                            Ok(op) => self.apply(op, quit),
                            Err(_) => break,
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.changed && shown_at.elapsed() >= FRAME {
                self.present();
                shown_at = Instant::now();
            }
        }
        let window = self.window.clone();
        let _ = on_main(move |mtm| {
            let window = &window.get(mtm).window;
            window.orderOut(None);
            window.close();
        });
    }
}
