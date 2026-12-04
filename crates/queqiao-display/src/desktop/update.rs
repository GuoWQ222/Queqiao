//! The update window on Linux and macOS (the user, 2026-12-05: "Redesign the updating GUI page, show the progress, make
//! it more beautiful and artistic"): update_art.rs's night sky and magpie bridge, drawn with egui's painter as Windows
//! draws it with GDI (update_window.rs), the bridge turning gold as the update comes down. It redraws itself 25 times a
//! second while there is something to wait for.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind};
use queqiao_core::text::tr;

use super::gui::View;
use super::presence::Action;
use crate::update_art::{
    self, GOLD, GOLD_DEEP, HEIGHT, MAGPIE_DIM, MAGPIES, MUTED, ON_GOLD, PANEL, PANEL_EDGE,
    SKY_BOTTOM, SKY_TOP, TEXT, UpdateStage, UpdateView, WIDTH, WINGS, mix,
};

/// The window: what it shows (the presence changes it), where its buttons go.
pub(super) struct UpdateWindowView {
    shown: Arc<Mutex<UpdateView>>,
    sender: Sender<Action>,
    stars: Vec<update_art::Star>,
}

impl UpdateWindowView {
    pub(super) fn new(shown: Arc<Mutex<UpdateView>>, sender: Sender<Action>) -> UpdateWindowView {
        UpdateWindowView {
            shown,
            sender,
            stars: update_art::stars(),
        }
    }
}

fn color(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// The sky's colour at height `y` (drawing units).
fn sky_at(y: f64) -> u32 {
    mix(SKY_TOP, SKY_BOTTOM, y / f64::from(HEIGHT))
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
        let tick = (ctx.input(|input| input.time) * 25.0) as u32;
        let mut keep = true;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let area = ui.max_rect();
                let scale = area.width() / WIDTH as f32;
                let at = |x: f64, y: f64| {
                    Pos2::new(
                        area.left() + x as f32 * scale,
                        area.top() + y as f32 * scale,
                    )
                };
                let painter = ui.painter();
                paint(painter, &view, &self.stars, tick, area, scale, &at);
                // The buttons: gold on the right, outlined left of it.
                let (primary, secondary) = update_art::buttons(&view);
                for (action, place, main) in [
                    (primary, [416.0, 350.0], true),
                    (secondary, [296.0, 350.0], false),
                ] {
                    let Some(action) = action else {
                        continue;
                    };
                    let rect = Rect::from_min_max(
                        at(place[0], place[1]),
                        at(place[0] + 112.0, place[1] + 34.0),
                    );
                    let words = egui::RichText::new(action.label())
                        .size(13.0 * scale)
                        .color(color(if main { ON_GOLD } else { TEXT }));
                    let button = egui::Button::new(if main { words.strong() } else { words })
                        .fill(color(if main { GOLD } else { sky_at(367.0) }))
                        .stroke(if main {
                            Stroke::NONE
                        } else {
                            Stroke::new(1.0_f32, color(MUTED))
                        })
                        .corner_radius(17);
                    if ui.put(rect, button).clicked() {
                        let _ = self.sender.send(Action::Update(action));
                        if action != update_art::UpdateAction::Retry {
                            keep = false;
                        }
                    }
                }
            });
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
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

/// The sky, the stars, the bridge and its magpies, the words.
fn paint(
    painter: &egui::Painter,
    view: &UpdateView,
    stars: &[update_art::Star],
    tick: u32,
    area: Rect,
    scale: f32,
    at: &dyn Fn(f64, f64) -> Pos2,
) {
    let s = f64::from(scale);
    // The sky: top to bottom.
    let mut sky = egui::Mesh::default();
    sky.colored_vertex(area.left_top(), color(SKY_TOP));
    sky.colored_vertex(area.right_top(), color(SKY_TOP));
    sky.colored_vertex(area.right_bottom(), color(SKY_BOTTOM));
    sky.colored_vertex(area.left_bottom(), color(SKY_BOTTOM));
    sky.add_triangle(0, 1, 2);
    sky.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(sky));
    for star in stars {
        painter.circle_filled(
            at(star.x, star.y),
            (star.radius * s) as f32,
            color(mix(sky_at(star.y), 0xFF_FFFF, star.at(tick))),
        );
    }
    // Altair and Vega: a soft halo, a four-pointed glint, brighter once the bridge is complete.
    let met = update_art::met(view);
    for (x, y, star) in update_art::legend_stars() {
        let around = sky_at(y);
        let (halo, arm) = if met { (11.0, 12.0) } else { (7.0, 8.0) };
        painter.circle_filled(at(x, y), (halo * s) as f32, color(mix(around, star, 0.18)));
        painter.circle_filled(
            at(x, y),
            (halo * 0.55 * s) as f32,
            color(mix(around, star, 0.35)),
        );
        let glint = Stroke::new(scale, color(mix(around, star, 0.8)));
        painter.line_segment([at(x - arm, y), at(x + arm, y)], glint);
        painter.line_segment([at(x, y - arm), at(x, y + arm)], glint);
        painter.circle_filled(
            at(x, y),
            ((if met { 3.2 } else { 2.4 }) * s) as f32,
            color(star),
        );
    }
    // The bridge: a faint arc through the magpies, gold where they are lit.
    let places: Vec<(f64, f64)> = (0..MAGPIES).map(update_art::magpie).collect();
    let arc = |count: usize| {
        places[..count]
            .iter()
            .map(|&(x, y)| at(x, y))
            .collect::<Vec<_>>()
    };
    painter.add(egui::Shape::line(
        arc(MAGPIES),
        Stroke::new(scale, color(mix(sky_at(160.0), MAGPIE_DIM, 0.7))),
    ));
    let lit = (0..MAGPIES)
        .take_while(|&i| update_art::magpie_glow(view, i, tick) >= 1.0)
        .count();
    if lit > 1 {
        painter.add(egui::Shape::line(
            arc(lit),
            Stroke::new(1.5 * scale, color(GOLD_DEEP)),
        ));
    }
    for (index, &(x, y)) in places.iter().enumerate() {
        let glow = update_art::magpie_glow(view, index, tick);
        let shine = update_art::magpie_shine(view, index, tick);
        if glow > 0.25 {
            painter.circle_filled(
                at(x, y - 1.0),
                (9.0 * s) as f32,
                color(mix(sky_at(y), GOLD_DEEP, glow * 0.22)),
            );
        }
        let body = color(mix(mix(MAGPIE_DIM, GOLD, glow), 0xFF_FFFF, shine * 0.6));
        let wings: Vec<Pos2> = WINGS.iter().map(|&(dx, dy)| at(x + dx, y + dy)).collect();
        painter.add(egui::Shape::line(wings, Stroke::new(1.8 * scale, body)));
        painter.circle_filled(at(x, y), (2.4 * s) as f32, body);
    }
    // The words: in the arch, the top line, the heading and its line.
    painter.text(
        at(280.0, 152.0),
        Align2::CENTER_CENTER,
        update_art::centre(view),
        FontId::proportional(40.0 * scale),
        color(GOLD),
    );
    painter.text(
        at(22.0, 24.0),
        Align2::LEFT_CENTER,
        tr("Queqiao"),
        FontId::proportional(13.0 * scale),
        color(TEXT),
    );
    painter.text(
        at(540.0, 24.0),
        Align2::RIGHT_CENTER,
        update_art::versions(view),
        FontId::proportional(12.0 * scale),
        color(MUTED),
    );
    painter.text(
        at(280.0, 241.0),
        Align2::CENTER_CENTER,
        update_art::heading(view),
        FontId::proportional(19.0 * scale),
        color(TEXT),
    );
    let failed = view.stage == UpdateStage::Failed;
    let detail = painter.layout(
        update_art::detail(view),
        FontId::proportional(13.0 * scale),
        color(if failed { update_art::ERROR } else { MUTED }),
        480.0 * scale,
    );
    let place = at(280.0, 260.0) - egui::vec2(detail.size().x / 2.0, 0.0);
    painter.galley(place, detail, color(MUTED));
    // What changed, on a panel.
    if let Some((title, notes)) = update_art::notes(view) {
        let panel = Rect::from_min_max(at(40.0, 298.0), at(520.0, 342.0));
        painter.rect_filled(panel, CornerRadius::same(12), color(PANEL));
        painter.rect_stroke(
            panel,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, color(PANEL_EDGE)),
            StrokeKind::Inside,
        );
        painter.text(
            at(54.0, 310.0),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(12.0 * scale),
            color(GOLD),
        );
        let line = painter.layout_no_wrap(notes, FontId::proportional(12.0 * scale), color(TEXT));
        let clip = Rect::from_min_max(at(54.0, 318.0), at(506.0, 338.0));
        painter
            .with_clip_rect(clip)
            .galley(at(54.0, 320.0), line, color(TEXT));
    }
}
