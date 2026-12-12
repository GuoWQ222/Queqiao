//! The banner during a session and the consent prompt on Linux and macOS (Windows: presence.rs), drawn by the GUI.
//! Nothing happens unseen: when a session starts the banner names who controls the PC, above other windows, for 3 s,
//! then goes (no buttons: it covered what the person was doing, the user, 2026-12-05); the tray icon shows the
//! session all along and its menu ends it. The prompt denies unless Allow is pressed: Enter, Esc, closing it and the
//! countdown all deny, as on Windows.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use queqiao_core::text::{tr, trf};

use super::Hwnd;
use super::Result;
use super::gui::{self, Opened, View};

/// The banner's look: a dark bar, 400 x 40 as on Windows, at the top in the middle.
const BANNER_SIZE: [f32; 2] = [400.0, 40.0];
/// How long it shows (as on Windows).
const BANNER_SHOWN: Duration = Duration::from_secs(3);

#[derive(Default)]
struct BannerState {
    /// The window was closed (the window manager's keys), or a test ended the session.
    end_pressed: bool,
    /// Its 3 s are over: not shown again in this session.
    hidden: bool,
}

struct BannerView {
    text: String,
    state: Arc<Mutex<BannerState>>,
    left: f32,
    /// When it was last put above other windows.
    raised: Option<Instant>,
    /// The window was told to hide (its 3 s are over).
    hidden: bool,
    /// When it goes.
    until: Instant,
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
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero()
            && let Ok(mut state) = self.state.lock()
        {
            state.hidden = true;
        }
        // Its 3 s are over: neither drawn nor raised again in this session.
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
                });
            });
        // Drawn again when its time is up, to go.
        ctx.request_repaint_after(left);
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
}

impl SessionBanner {
    /// The banner for a session with `viewer`, for 3 s.
    pub fn show(viewer: &str) -> Result<SessionBanner> {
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
            until: Instant::now() + BANNER_SHOWN,
        };
        Ok(SessionBanner {
            _opened: gui::open(Box::new(view))?,
            state,
        })
    }

    /// The banner's handle (for its picture).
    pub fn hwnd(&self) -> Hwnd {
        self._opened.hwnd()
    }

    /// True once the window was closed or a test ended the session (`wait_ms`: Windows pumps its window that long;
    /// here the GUI thread draws it).
    pub fn end_pressed(&self, wait_ms: u32) -> bool {
        let pressed = self.state.lock().is_ok_and(|state| state.end_pressed);
        if !pressed && wait_ms > 0 {
            std::thread::sleep(Duration::from_millis(u64::from(wait_ms.min(50))));
        }
        pressed || self.state.lock().is_ok_and(|state| state.end_pressed)
    }

    /// Ends the session as closing the banner does (for tests).
    pub fn press_end(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.end_pressed = true;
        }
    }

    /// Its 3 s are over.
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
    question: crate::ConsentRequest,
    logo: Option<egui::TextureHandle>,
    deadline: Instant,
    state: Arc<Mutex<PromptState>>,
}

impl View for PromptView {
    fn builder(&self) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title(tr("Queqiao - allow remote control?"))
            .with_inner_size([484.0, 304.0])
            .with_decorations(false)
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
        use super::theme::{self, bold, regular, text_in};
        use egui::{Align2, Color32, Rect, pos2, vec2};
        let ink = Color32::from_rgb(22, 29, 60);
        let blue = Color32::from_rgb(48, 71, 126);
        let white = Color32::WHITE;
        let area = |x, y, w, h| Rect::from_min_size(pos2(x, y), vec2(w, h));
        if self.logo.is_none()
            && let Some((w, h, rgba)) = super::icon::icon(64)
        {
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            self.logo = Some(ctx.load_texture("consent-icon", image, Default::default()));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(white))
            .show(ctx, |ui| {
                let p = ui.painter().clone();
                p.rect_filled(
                    area(0., 0., 484., 304.),
                    12.,
                    Color32::from_rgb(102, 121, 157),
                );
                p.rect_filled(area(1., 1., 482., 302.), 11., white);
                p.rect_filled(area(0., 0., 484., 44.), 0., ink);
                if let Some(icon) = &self.logo {
                    p.image(
                        icon.id(),
                        area(15., 8., 28., 28.),
                        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                        white,
                    );
                }
                text_in(
                    &p,
                    area(51., 0., 376., 44.),
                    Align2::LEFT_CENTER,
                    self.question.title(),
                    bold(16.),
                    white,
                );
                let close = area(438., 1., 43., 42.);
                text_in(&p, close, Align2::CENTER_CENTER, "×", regular(23.), white);
                if theme::hit(ui, close, "close").clicked() {
                    answer = Some(false);
                }
                text_in(
                    &p,
                    area(22., 53., 442., 41.),
                    Align2::LEFT_CENTER,
                    tr("Allow control of this computer?"),
                    bold(23.),
                    ink,
                );
                p.rect_filled(
                    area(22., 99., 440., 71.),
                    8.,
                    Color32::from_rgb(233, 239, 249),
                );
                theme::icon(&p, theme::Icon::Devices, area(37., 116., 36., 36.), blue);
                p.rect_filled(
                    area(84., 115., 1., 39.),
                    0.,
                    Color32::from_rgb(203, 212, 229),
                );
                text_in(
                    &p,
                    area(99., 107., 350., 31.),
                    Align2::LEFT_CENTER,
                    &self.question.device,
                    bold(21.),
                    ink,
                );
                text_in(
                    &p,
                    area(99., 138., 350., 24.),
                    Align2::LEFT_CENTER,
                    &self.question.identity(),
                    regular(14.),
                    ink,
                );
                text_in(
                    &p,
                    area(22., 176., 441., 29.),
                    Align2::LEFT_CENTER,
                    tr("They can see your screen and use your keyboard and mouse."),
                    regular(14.),
                    ink,
                );
                theme::icon(&p, theme::Icon::Clock, area(23., 211., 17., 17.), blue);
                text_in(
                    &p,
                    area(48., 207., 410., 25.),
                    Align2::LEFT_CENTER,
                    &crate::consent::countdown(left),
                    regular(14.),
                    Color32::from_rgb(116, 83, 24),
                );
                for (x, allow, caption) in [(22., false, tr("Deny")), (249., true, tr("Allow"))] {
                    let button = area(x, 245., 213., 41.);
                    let response = theme::hit(ui, button, ("answer", allow));
                    p.rect_filled(
                        button,
                        7.,
                        if allow {
                            Color32::from_rgb(228, 183, 91)
                        } else {
                            blue
                        },
                    );
                    if !allow {
                        p.rect_filled(button.shrink(1.5), 6., white);
                    }
                    if response.hovered() || response.has_focus() {
                        p.rect_filled(button.shrink(2.), 5., Color32::from_black_alpha(18));
                    }
                    text_in(&p, button, Align2::CENTER_CENTER, caption, bold(17.), ink);
                    if response.clicked() && answer.is_none() {
                        answer = Some(allow && Instant::now() < self.deadline);
                    }
                }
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
    pub fn ask(question: &crate::ConsentRequest, seconds: u32) -> Result<ConsentPrompt> {
        let state = Arc::new(Mutex::new(PromptState::default()));
        let view = PromptView {
            question: question.clone(),
            logo: None,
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
