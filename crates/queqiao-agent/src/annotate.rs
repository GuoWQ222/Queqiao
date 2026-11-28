//! Drawing on this PC's screen (annotation, 2026-11-28, for help sessions): the viewer's pen strokes, shown to the
//! person here in a window over the shown screen (queqiao_display::DrawingOverlay) that never takes a click, a key or
//! the focus, and that the capture takes in (the viewer sees the strokes in the picture too). Also for someone
//! helping from another account: that is what it is for. The window goes when the viewer turns drawing off or the
//! session ends (this is dropped with it). Each step is answered with `Message::AnnotateState`, so the viewer knows
//! the drawing is shown (an agent before this never answers).
//!
//! Where drawing cannot be shown (locked, another desktop) is looked at on every pass of the session, not only when a
//! step comes, and the window goes at once; the overlay takes steps only as fast as a person draws (the security check
//! of 2026-11-28, M-4/M-5).

use queqiao_core::protocol::{Annotation, Message};
use queqiao_core::text::{tr, trf};
use queqiao_display::{BannerPlace, DrawingArea, DrawingOverlay};
use queqiao_input::ScreenRect;
use queqiao_transport::Peer;

#[derive(Default)]
pub(crate) struct Drawing {
    overlay: Option<DrawingOverlay>,
    /// For the session's report: strokes finished, points that came, clears, and times drawing mode came on.
    strokes: u32,
    points: u32,
    clears: u32,
    turned_on: u32,
    /// Steps not taken (faster than a person draws), by windows since closed, and whether that was told.
    dropped_before: u32,
    dropped_told: bool,
    /// Where the window lies against the session banner was told (once a session).
    place_told: bool,
    /// When a drawing window was last made (or tried): at most one each REMAKE_GAP.
    made_at: Option<std::time::Instant>,
}

/// A drawing window is made at most this often. Drawing off and on again thousands of times a second made one each
/// time, on the session's thread and with its limits new, and the session never got to its other work (the security
/// check of 2026-11-29, M-B).
const REMAKE_GAP: std::time::Duration = std::time::Duration::from_secs(1);

/// The session's report has a line for each of the first strokes; after them only the totals (report()).
const STROKE_LINES: u32 = 20;

fn area(screen: ScreenRect) -> DrawingArea {
    DrawingArea {
        left: screen.left,
        top: screen.top,
        width: screen.width,
        height: screen.height,
    }
}

/// Why the drawing cannot be shown now, if it cannot: on Wayland (no window of Queqiao's can lie over everything there
/// and let clicks through), while this PC is locked or another desktop takes input (the sign-in, lock or UAC screen,
/// which no program's window covers).
pub(crate) fn refusal(adapter: &str, locked: bool, other_desktop: bool) -> Option<String> {
    if adapter == "Wayland" {
        Some(tr("Drawing on the screen is not possible on Wayland yet.").to_string())
    } else if locked {
        Some(tr("That PC is locked: drawing waits until it is unlocked.").to_string())
    } else if other_desktop {
        Some(
            tr("That PC shows its sign-in, lock or UAC screen: drawing waits until it is gone.")
                .to_string(),
        )
    } else {
        None
    }
}

impl Drawing {
    /// One step of the viewer's. `screen`: the screen shown now; `refused`: why drawing cannot be shown now.
    pub(crate) fn handle(
        &mut self,
        annotation: Annotation,
        screen: ScreenRect,
        refused: Option<String>,
        peer: &Peer,
        lines: &mut Vec<String>,
    ) {
        let answer = |shown: bool, strokes: usize, note: String| {
            let strokes = strokes.min(usize::from(u16::MAX)) as u16;
            peer.send_data(
                Message::AnnotateState {
                    shown,
                    strokes,
                    note,
                }
                .encode(),
            );
        };
        // Told on the steps that start something (not on each point of a stroke).
        let starts = matches!(annotation, Annotation::On | Annotation::Begin { .. });
        if annotation == Annotation::Off {
            if self.take_down() {
                lines.push("drawing: off, its window taken down".into());
            }
            answer(false, 0, String::new());
            return;
        }
        if let Some(why) = refused {
            if self.take_down() {
                lines.push(format!("drawing: taken down ({why})"));
            }
            if starts {
                lines.push(format!("drawing: refused: {why}"));
                answer(false, 0, why);
            }
            return;
        }
        if self.overlay.is_none() {
            if self.made_at.is_some_and(|at| at.elapsed() < REMAKE_GAP) {
                if starts {
                    answer(
                        false,
                        0,
                        tr("Drawing was turned on again too soon: try again in a moment.")
                            .to_string(),
                    );
                }
                return;
            }
            self.made_at = Some(std::time::Instant::now());
            let area = area(screen);
            match DrawingOverlay::show(area) {
                Ok(overlay) => {
                    lines.push(format!(
                        "drawing: shown over the screen ({}x{} at {}, {}), above everything, clicks passing through",
                        area.width, area.height, area.left, area.top
                    ));
                    self.overlay = Some(overlay);
                }
                Err(error) => {
                    if starts {
                        lines.push(format!("drawing: cannot be shown: {error}"));
                        let note = trf(
                            "Drawing cannot be shown on that PC's screen: {error}",
                            &[("error", &error)],
                        );
                        answer(false, 0, note);
                    }
                    return;
                }
            }
        }
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        overlay.apply(annotation);
        if overlay.dropped() > 0 && !self.dropped_told {
            self.dropped_told = true;
            lines.push(format!(
                "drawing: steps came faster than a person draws: those beyond {} points and {} strokes a second are not drawn",
                queqiao_display::POINTS_A_SECOND,
                queqiao_display::STROKES_A_SECOND
            ));
        }
        match annotation {
            Annotation::On => {
                self.turned_on += 1;
                answer(true, overlay.strokes(), String::new());
            }
            Annotation::Point { .. } => self.points += 1,
            Annotation::End => {
                self.strokes += 1;
                if self.strokes <= STROKE_LINES {
                    lines.push(format!(
                        "drawing: stroke {} shown ({} on the screen, {} points so far)",
                        self.strokes,
                        overlay.strokes(),
                        self.points
                    ));
                }
                answer(true, overlay.strokes(), String::new());
            }
            Annotation::Clear => {
                self.clears += 1;
                if self.clears <= STROKE_LINES {
                    lines.push("drawing: cleared".into());
                }
                answer(true, overlay.strokes(), String::new());
            }
            Annotation::Begin { .. } | Annotation::Off => {}
        }
    }

    /// The window taken down (the steps it did not take kept for the report). True if there was one.
    fn take_down(&mut self) -> bool {
        match self.overlay.take() {
            Some(overlay) => {
                self.dropped_before += overlay.dropped();
                true
            }
            None => false,
        }
    }

    /// Whether the drawing's window is up.
    pub(crate) fn shown(&self) -> bool {
        self.overlay.is_some()
    }

    /// Each pass of the session: where drawing cannot be shown now (`refused`: this PC locked, another desktop), the
    /// window goes at once and the viewer is told, not only when its next step comes.
    pub(crate) fn recheck(
        &mut self,
        refused: Option<String>,
        peer: &Peer,
        lines: &mut Vec<String>,
    ) {
        let Some(why) = refused else {
            return;
        };
        if self.take_down() {
            lines.push(format!("drawing: taken down ({why})"));
            peer.send_data(
                Message::AnnotateState {
                    shown: false,
                    strokes: 0,
                    note: why,
                }
                .encode(),
            );
        }
    }

    /// The shown screen now: the drawing follows it (another screen shown, or its resolution changed). Also catches
    /// the window up when its queue was full.
    pub(crate) fn follow(&mut self, screen: ScreenRect, lines: &mut Vec<String>) {
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        overlay.catch_up();
        let place = overlay.banner_place();
        if !self.place_told && matches!(place, BannerPlace::Below | BannerPlace::Covering) {
            self.place_told = true;
            lines.push(format!(
                "drawing: the session banner stays above it: {}",
                if place == BannerPlace::Below {
                    "yes"
                } else {
                    "NO"
                }
            ));
        }
        let area = area(screen);
        if overlay.area() != area {
            overlay.move_to(area);
            lines.push(format!(
                "drawing: moved with the shown screen ({}x{} at {}, {})",
                area.width, area.height, area.left, area.top
            ));
        }
    }

    /// The report's line, if the viewer drew at all.
    pub(crate) fn report(&self) -> Option<String> {
        (self.turned_on > 0 || self.strokes > 0).then(|| {
            let dropped =
                self.dropped_before + self.overlay.as_ref().map_or(0, DrawingOverlay::dropped);
            format!(
                "drawing: on {} times, {} strokes ({} points), {} clears, {dropped} steps not taken (faster than a person draws)",
                self.turned_on, self.strokes, self.points, self.clears
            )
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn drawing_is_refused_where_it_cannot_show() {
        assert!(super::refusal("Wayland", false, false).is_some());
        assert!(super::refusal("NVIDIA GeForce", true, false).is_some());
        assert!(super::refusal("X11", false, true).is_some());
        assert_eq!(super::refusal("X11", false, false), None);
    }
}
