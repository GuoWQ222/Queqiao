//! The update window on Linux and macOS (the user's design, 2026-12-05: "This is absolutely better for update page"):
//! the picture update_art.rs paints, shown as a texture at the screen's own pixels, with the words written on it in
//! egui's fonts, as Windows shows it with GDI (update_window.rs). The buttons are parts of the picture, found under the
//! mouse; Enter is the gold one, Esc closes the window. It redraws itself 25 times a second while there is something
//! to wait for.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, Pos2, Rect, Sense, Vec2};
use queqiao_core::text::tr;

use super::gui::View;
use super::presence::Action;
use super::theme;
use crate::update_art::{self, HEIGHT, Hot, Label, UpdateAction, UpdateView, WIDTH};

/// The window: what it shows (the presence changes it), where its actions go, its picture as last painted.
pub(super) struct UpdateWindowView {
    shown: Arc<Mutex<UpdateView>>,
    sender: Sender<Action>,
    texture: Option<egui::TextureHandle>,
    /// What the texture shows: the view, the moment, the lit button and the pixels to a unit.
    painted: Option<(UpdateView, u32, Option<Hot>, u32)>,
    /// The window was made taller once, by what its frame took (see `draw`).
    grown: bool,
}

impl UpdateWindowView {
    pub(super) fn new(shown: Arc<Mutex<UpdateView>>, sender: Sender<Action>) -> UpdateWindowView {
        UpdateWindowView {
            shown,
            sender,
            texture: None,
            painted: None,
            grown: false,
        }
    }
}

fn color(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn font(size: f32, bold: bool) -> egui::FontId {
    if bold {
        theme::bold(size)
    } else {
        theme::regular(size)
    }
}

impl View for UpdateWindowView {
    fn builder(&self) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title(tr("Queqiao update"))
            .with_inner_size([WIDTH as f32, HEIGHT as f32])
            .with_resizable(false)
    }

    fn draw(&mut self, ctx: &egui::Context) -> bool {
        let Some(view) = self.shown.lock().ok().map(|view| view.clone()) else {
            return true;
        };
        // Still pictures stay still (the stars twinkle only while it moves).
        let tick = if view.animated() {
            (ctx.input(|input| input.time) * 25.0) as u32
        } else {
            0
        };
        let mut keep = true;
        let mut pressed = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let area = ui.max_rect();
                // GNOME on Wayland (the frame drawn by the window itself) takes the title bar out of the size asked
                // for: the picture's bottom, its buttons among it, was cut off (found 2026-12-05). The window grows
                // once by what is missing; meanwhile, or if it may not grow, the picture is made smaller to fit,
                // in the middle.
                let missing = HEIGHT as f32 * area.width() / WIDTH as f32 - area.height();
                if missing > 1.0 && !self.grown {
                    self.grown = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                        WIDTH as f32,
                        HEIGHT as f32 + missing,
                    )));
                }
                let scale = (area.width() / WIDTH as f32).min(area.height() / HEIGHT as f32);
                let left = area.left() + (area.width() - WIDTH as f32 * scale) / 2.0;
                let at = |x: f32, y: f32| Pos2::new(left + x * scale, area.top() + y * scale);
                let layout = {
                    let painter = ui.painter();
                    update_art::layout(&view, &|words: &str, size: f32, bold: bool| {
                        painter
                            .layout_no_wrap(words.to_string(), font(size, bold), Color32::WHITE)
                            .size()
                            .x
                    })
                };
                // The buttons: under the mouse (a hand), pressed, clicked.
                let mut hot = None;
                for (index, button) in layout.buttons.iter().enumerate() {
                    let [x, y, width, height] = button.area;
                    let rect = Rect::from_min_max(at(x, y), at(x + width, y + height));
                    let response = ui
                        .interact(rect, ui.id().with(("update-button", index)), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.hovered() || response.is_pointer_button_down_on() {
                        hot = Some(Hot {
                            index,
                            pressed: response.is_pointer_button_down_on(),
                        });
                    }
                    if response.clicked() {
                        pressed = Some(button.action);
                    }
                }
                if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    pressed = pressed.or(layout
                        .buttons
                        .iter()
                        .find(|button| button.main)
                        .map(|button| button.action));
                }
                // The picture at the screen's pixels, painted again only when something in it changed.
                let pixels = scale * ctx.pixels_per_point();
                let key = (view.clone(), tick, hot, (pixels * 100.0).round() as u32);
                if self.painted.as_ref() != Some(&key)
                    && let Some(picture) = update_art::picture(&view, &layout, tick, pixels, hot)
                {
                    let image = egui::ColorImage::from_rgba_premultiplied(
                        [picture.width() as usize, picture.height() as usize],
                        picture.data(),
                    );
                    match &mut self.texture {
                        Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                        None => {
                            self.texture = Some(ctx.load_texture(
                                "queqiao-update",
                                image,
                                egui::TextureOptions::LINEAR,
                            ))
                        }
                    }
                    self.painted = Some(key);
                }
                let painter = ui.painter();
                if let Some(texture) = &self.texture {
                    painter.image(
                        texture.id(),
                        Rect::from_min_size(
                            Pos2::new(left, area.top()),
                            Vec2::new(WIDTH as f32, HEIGHT as f32) * scale,
                        ),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                for label in &layout.labels {
                    write(painter, label, scale, &at);
                }
            });
        if let Some(action) = pressed {
            let _ = self.sender.send(Action::Update(action));
            // Hide and Close end the window; Try again and Download and install go on in it.
            if !matches!(action, UpdateAction::Retry | UpdateAction::Install) {
                keep = false;
            }
        }
        if keep && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            let _ = self.sender.send(Action::UpdateClosed);
            keep = false;
        }
        if view.animated() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        keep
    }

    fn closed(&mut self) {
        let _ = self.sender.send(Action::UpdateClosed);
    }
}

/// Words of the layout: one line cut short with "…", or wrapped to as many rows as it has.
fn write(painter: &egui::Painter, label: &Label, scale: f32, at: &dyn Fn(f32, f32) -> Pos2) {
    let mut job = LayoutJob::single_section(
        label.text.clone(),
        TextFormat::simple(font(label.size * scale, label.bold), color(label.color)),
    );
    job.wrap = TextWrapping {
        max_width: label.width * scale,
        max_rows: usize::from(label.rows.max(1)),
        break_anywhere: label.rows <= 1,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let size = galley.size();
    let left = if label.centred {
        at(label.x, label.y).x - size.x / 2.0
    } else {
        at(label.x, label.y).x
    };
    let top = at(label.x, label.y).y - size.y / 2.0;
    painter.galley(Pos2::new(left, top), galley, color(label.color));
}

/// Tests: the window showing each of `views` in turn, a picture of each saved in `folder` as <name>.bmp.
pub(crate) fn save_pictures(
    views: &[(&str, UpdateView)],
    folder: &std::path::Path,
) -> std::io::Result<()> {
    let Some((_, first)) = views.first() else {
        return Ok(());
    };
    let shown = Arc::new(Mutex::new(first.clone()));
    let (sender, _actions) = std::sync::mpsc::channel();
    let window = super::gui::open(Box::new(UpdateWindowView::new(shown.clone(), sender)))
        .map_err(std::io::Error::other)?;
    for (name, view) in views {
        if let Ok(mut now) = shown.lock() {
            *now = view.clone();
        }
        super::gui::repaint();
        std::thread::sleep(Duration::from_millis(900));
        window.save_picture(&folder.join(format!("{name}.bmp")))?;
    }
    Ok(())
}
