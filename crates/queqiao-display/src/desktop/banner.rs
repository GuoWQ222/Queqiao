//! The banner during a session and the consent prompt on Linux and macOS (Windows: presence.rs), drawn by the GUI.
//! Nothing happens unseen: the banner stays above other windows during every session, names who controls the PC, and
//! its End button ends the session. Its Hide button lets the person at the PC hide it for the rest of the session (it
//! covered what they were doing: the user, 2026-12-02); they chose to, and the tray icon still shows the session. The prompt denies unless Allow is pressed: Enter, Esc, closing it and the
//! countdown all deny, as on Windows.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use queqiao_core::text::{tr, trf};

use super::Hwnd;
use super::Result;
use super::gui::{self, Opened, View};

/// The banner's look: a dark bar, 520 x 40 as on Windows, at the top in the middle.
const BANNER_SIZE: [f32; 2] = [520.0, 40.0];

#[derive(Default)]
struct BannerState {
    end_pressed: bool,
    /// Hide was pressed: not shown again in this session.
    hidden: bool,
}

struct BannerView {
    text: String,
    state: Arc<Mutex<BannerState>>,
    left: f32,
    /// When it was last put above other windows.
    raised: Option<Instant>,
    /// The window was told to hide (after Hide).
    hidden: bool,
    /// It offers Hide (a device of this PC's own account).
    may_hide: bool,
}

impl View for BannerView {
    fn builder(&self) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title(tr("Queqiao"))
            .with_inner_size(BANNER_SIZE)
            .with_position([self.left, 0.0])
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
    }

    fn draw(&mut self, ctx: &egui::Context) -> bool {
        // Hidden by the person at this PC (Hide): neither drawn nor raised again in this session.
        if self.state.lock().is_ok_and(|state| state.hidden) {
            if !self.hidden {
                self.hidden = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                crate::annotation::set_banner_rect(None);
            }
            return true;
        }
        // Where it is on the screen, in pixels: the drawing over the screen leaves that out (annotation.rs).
        let (outer, scale) = ctx.input(|input| {
            let viewport = input.viewport();
            (viewport.outer_rect, viewport.native_pixels_per_point)
        });
        if let Some(outer) = outer {
            let scale = scale.unwrap_or(1.0);
            crate::annotation::set_banner_rect(Some((
                (outer.min.x * scale).floor() as i32,
                (outer.min.y * scale).floor() as i32,
                (outer.width() * scale).ceil() as u32,
                (outer.height() * scale).ceil() as u32,
            )));
        }
        // Kept above windows opened since, every 2 s (a command each frame would make it draw without end). macOS:
        // above the privacy screen's level too, which egui's "always on top" is not.
        if self
            .raised
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(2))
        {
            self.raised = Some(Instant::now());
            #[cfg(not(target_os = "macos"))]
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
            #[cfg(target_os = "macos")]
            crate::mac::lift_banner(BANNER_SIZE);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(0x20, 0x20, 0x24))
                    .inner_margin(6.0),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        egui::RichText::new(&self.text)
                            .color(egui::Color32::from_rgb(0xF0, 0xF0, 0xF0)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr("End")).clicked()
                            && let Ok(mut state) = self.state.lock()
                        {
                            state.end_pressed = true;
                        }
                        // Right to left: Hide comes left of End.
                        if self.may_hide
                            && ui.button(tr("Hide")).clicked()
                            && let Ok(mut state) = self.state.lock()
                        {
                            state.hidden = true;
                            ctx.request_repaint();
                        }
                    });
                });
            });
        true
    }

    fn closed(&mut self) {
        // Closing it (the window manager's keys) ends the session, as End does.
        if let Ok(mut state) = self.state.lock() {
            state.end_pressed = true;
        }
    }
}

/// The session banner (Windows: the same, for the agent and the service's desktop helper).
pub struct SessionBanner {
    _opened: Opened,
    state: Arc<Mutex<BannerState>>,
    may_hide: bool,
}

impl SessionBanner {
    /// Without Hide (the service's helper at the sign-in or lock screen: it does not know who is controlling).
    pub fn show(viewer: &str) -> Result<SessionBanner> {
        Self::show_with(viewer, false)
    }

    /// `may_hide`: with Hide, for a device of this PC's own account.
    pub fn show_with(viewer: &str, may_hide: bool) -> Result<SessionBanner> {
        let state = Arc::new(Mutex::new(BannerState::default()));
        let width = crate::platform::screen_width().unwrap_or(1280.0);
        let view = BannerView {
            text: format!(
                "\u{25CF}  {}",
                trf("{viewer} is controlling this PC", &[("viewer", viewer)])
            ),
            state: state.clone(),
            left: ((width - BANNER_SIZE[0]) / 2.0).max(0.0),
            raised: None,
            hidden: false,
            may_hide,
        };
        Ok(SessionBanner {
            _opened: gui::open(Box::new(view))?,
            state,
            may_hide,
        })
    }

    /// The banner's handle (for its picture).
    pub fn hwnd(&self) -> Hwnd {
        self._opened.hwnd()
    }

    /// True once End was pressed (`wait_ms`: Windows pumps its window that long; here the GUI thread draws it).
    pub fn end_pressed(&self, wait_ms: u32) -> bool {
        let pressed = self.state.lock().is_ok_and(|state| state.end_pressed);
        if !pressed && wait_ms > 0 {
            std::thread::sleep(Duration::from_millis(u64::from(wait_ms.min(50))));
        }
        pressed || self.state.lock().is_ok_and(|state| state.end_pressed)
    }

    /// Presses End (for tests: the same path as a click).
    pub fn press_end(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.end_pressed = true;
        }
    }

    /// Presses Hide (for tests: the same path as a click; nothing where it is not offered).
    pub fn press_hide(&self) {
        if !self.may_hide {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.hidden = true;
        }
    }

    /// The person at this PC hid it (Hide).
    pub fn hidden(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.hidden)
    }
}

impl Drop for SessionBanner {
    fn drop(&mut self) {
        crate::annotation::set_banner_rect(None);
    }
}

#[derive(Default)]
struct PromptState {
    /// The answer once there is one: allowed or denied.
    answer: Option<bool>,
}

struct PromptView {
    question: String,
    deadline: Instant,
    state: Arc<Mutex<PromptState>>,
}

impl View for PromptView {
    fn builder(&self) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title(tr("Queqiao - allow remote control?"))
            .with_inner_size([420.0, 170.0])
            .with_resizable(false)
            .with_always_on_top()
    }

    fn draw(&mut self, ctx: &egui::Context) -> bool {
        let left = self.deadline.saturating_duration_since(Instant::now());
        let mut answer = None;
        if left.is_zero() {
            answer = Some(false);
        }
        // Enter and Esc deny (Deny is the default button).
        if ctx.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Escape)) {
            answer = Some(false);
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label(&self.question);
            ui.add_space(8.0);
            ui.label(trf(
                "Denied automatically in {seconds} s unless you allow it.",
                &[("seconds", &(left.as_secs() + 1).to_string())],
            ));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui.button(tr("Allow")).clicked() {
                    answer = Some(true);
                }
                if ui.button(tr("Deny")).clicked() {
                    answer = Some(false);
                }
            });
        });
        ctx.request_repaint_after(Duration::from_millis(200));
        match answer {
            Some(allowed) => {
                if let Ok(mut state) = self.state.lock() {
                    state.answer.get_or_insert(allowed);
                }
                false
            }
            None => true,
        }
    }

    fn closed(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.answer.get_or_insert(false);
        }
    }
}

/// The consent prompt: whether the person at this PC lets a viewer control it; denied after `seconds`.
pub struct ConsentPrompt {
    _opened: Opened,
    state: Arc<Mutex<PromptState>>,
}

impl ConsentPrompt {
    pub fn ask(question: &str, seconds: u32) -> Result<ConsentPrompt> {
        let state = Arc::new(Mutex::new(PromptState::default()));
        let view = PromptView {
            question: question.to_string(),
            deadline: Instant::now() + Duration::from_secs(u64::from(seconds)),
            state: state.clone(),
        };
        Ok(ConsentPrompt {
            _opened: gui::open(Box::new(view))?,
            state,
        })
    }

    /// The prompt's handle (for its picture).
    pub fn hwnd(&self) -> Hwnd {
        self._opened.hwnd()
    }

    /// The answer once given: Some(true) allowed, Some(false) denied (also by the countdown or closing it).
    pub fn answer(&self) -> Option<bool> {
        self.state.lock().ok().and_then(|state| state.answer)
    }

    /// For tests: Allow or Deny as a click.
    pub fn press(&self, allow: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.answer.get_or_insert(allow);
        }
        gui::repaint();
    }
}
