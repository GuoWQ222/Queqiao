//! Port mapping on the desktop GUI thread. The controller owns the live rules.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, StrokeKind};
use queqiao_core::text::trf;

use super::{
    gui::{self, Opened, View},
    theme,
};
use crate::mapping::*;

struct MappingView {
    title: String,
    state: Arc<Mutex<State>>,
    focus: Arc<AtomicBool>,
    actions: mpsc::Sender<MappingAction>,
    focus_name: bool,
}

fn color(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn area([x, y, w, h]: Area, origin: Pos2) -> Rect {
    Rect::from_min_size(
        origin + egui::vec2(x as f32, y as f32),
        egui::vec2(w as f32, h as f32),
    )
}

pub(super) fn paint(painter: &egui::Painter, origin: Pos2, scene: &Scene) {
    for shape in &scene.shapes {
        match shape {
            Shape::Box(bounds, r, fill, edge) => {
                let bounds = area(*bounds, origin);
                painter.rect_filled(bounds, *r as u8, color(*fill));
                if fill != edge {
                    painter.rect_stroke(
                        bounds,
                        *r as u8,
                        Stroke::new(1.0_f32, color(*edge)),
                        StrokeKind::Inside,
                    );
                }
            }
            Shape::Text(bounds, label, size, ink, bold, center) => {
                let bounds = area(*bounds, origin);
                let font = if *bold {
                    theme::bold(*size as f32)
                } else {
                    theme::regular(*size as f32)
                };
                let ink = color(*ink);
                let galley = if !bold && !center && bounds.width() >= 400. && bounds.height() > 32.
                {
                    painter.layout(label.clone(), font, ink, bounds.width())
                } else {
                    theme::fitted(painter, label, font, ink, bounds.width())
                };
                let align = if *center {
                    egui::Align2::CENTER_CENTER
                } else {
                    egui::Align2::LEFT_CENTER
                };
                let pos = align.align_size_within_rect(galley.size(), bounds).min;
                painter
                    .with_clip_rect(bounds.intersect(painter.clip_rect()))
                    .galley(pos, galley, ink);
            }
            Shape::RuleTitle(bounds, label, ink, signal) => {
                let bounds = area(*bounds, origin);
                let ink = color(*ink);
                let label =
                    theme::fitted(painter, label, theme::bold(20.), ink, bounds.width() - 17.);
                let x = bounds.center().x - (label.size().x + 17.) / 2.;
                painter.circle_filled(egui::pos2(x + 4.5, bounds.center().y), 4.5, color(*signal));
                painter.galley(
                    egui::pos2(x + 17., bounds.center().y - label.size().y / 2.),
                    label,
                    ink,
                );
            }
            Shape::Line(points, ink, width) => {
                painter.add(egui::Shape::line(
                    points
                        .iter()
                        .map(|&(x, y)| origin + egui::vec2(x as f32, y as f32))
                        .collect(),
                    Stroke::new(*width as f32, color(*ink)),
                ));
            }
        }
    }
}

impl View for MappingView {
    fn builder(&self) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title(&self.title)
            .with_inner_size([WIDTH as f32, HEIGHT as f32])
            .with_resizable(false)
            .with_decorations(false)
    }

    fn draw(&mut self, ctx: &egui::Context) -> bool {
        if self.focus.swap(false, Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        let mut state = self.state.lock().unwrap();
        let scene = Scene::layout(&state);
        let mut hit = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                theme::light(ui);
                let origin = ui.max_rect().min;
                paint(ui.painter(), origin, &scene);
                if state.pane == Pane::Grid
                    && ui
                        .interact(
                            area([0, 0, WIDTH - 40, 54], origin),
                            ui.id().with("drag mapping"),
                            egui::Sense::drag(),
                        )
                        .drag_started()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                for (i, bounds) in scene.fields.iter().enumerate() {
                    let draft = &mut state.draft;
                    let value = match i {
                        0 => &mut draft.name,
                        1 => &mut draft.local,
                        2 => &mut draft.host,
                        _ => &mut draft.port,
                    };
                    let response = ui.put(
                        area(*bounds, origin),
                        egui::TextEdit::singleline(value)
                            .id_salt(("mapping field", i))
                            .vertical_align(egui::Align::Center),
                    );
                    if i == 0 && self.focus_name {
                        response.request_focus();
                        self.focus_name = false;
                    }
                    if response.changed() && !state.error.is_empty() {
                        state.error.clear();
                        ctx.request_repaint();
                    }
                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        hit = Some(Hit::Submit);
                    }
                }
                for button in scene.buttons {
                    if !button.enabled {
                        continue;
                    }
                    let r = area(button.area, origin);
                    let response = ui
                        .interact(r, ui.id().with(button.hit), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &button.name)
                    });
                    if response.hovered() || response.has_focus() {
                        ui.painter().rect_stroke(
                            r.shrink(1.),
                            6,
                            Stroke::new(1.0_f32, color(GOLD)),
                            StrokeKind::Inside,
                        );
                    }
                    if response.clicked() {
                        hit = Some(button.hit);
                    }
                }
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            hit = Some(Hit::Close);
        }
        if let Some(hit) = hit {
            let old = state.pane;
            let action = state.navigate(hit);
            self.focus_name |= state.pane == Pane::Add && old != Pane::Add;
            if let Some(action) = action {
                let closing = matches!(action, MappingAction::Close | MappingAction::StopAll);
                let _ = self.actions.send(action);
                if closing {
                    return false;
                }
            }
            ctx.request_repaint();
        }
        true
    }

    fn closed(&mut self) {
        let _ = self.actions.send(MappingAction::Close);
    }

    fn close_requested(&mut self) -> bool {
        let mut state = self.state.lock().unwrap();
        if let Some(action) = state.navigate(Hit::Close) {
            let _ = self.actions.send(action);
            return true;
        }
        false
    }
}

pub struct MappingWindow {
    _opened: Opened,
    state: Arc<Mutex<State>>,
    focus: Arc<AtomicBool>,
    actions: mpsc::Receiver<MappingAction>,
}

impl MappingWindow {
    pub fn new(device: &str) -> super::Result<Self> {
        let state = Arc::new(Mutex::new(State::new(device)));
        let focus = Arc::new(AtomicBool::new(false));
        let (sender, actions) = mpsc::channel();
        let opened = gui::open(Box::new(MappingView {
            title: trf("TCP port mapping · {name}", &[("name", device)]),
            state: state.clone(),
            focus: focus.clone(),
            actions: sender,
            focus_name: false,
        }))?;
        Ok(Self {
            _opened: opened,
            state,
            focus,
            actions,
        })
    }
    pub fn focus(&self) {
        self.focus.store(true, Ordering::Relaxed);
        gui::repaint();
    }
    pub fn ready(&mut self, ready: bool) {
        let mut state = self.state.lock().unwrap();
        if state.ready != ready {
            state.ready = ready;
            gui::repaint();
        }
    }
    pub fn submitted(&mut self, result: Result<(), String>) {
        self.state.lock().unwrap().submitted(result);
        gui::repaint();
    }
    pub fn set_rows(&mut self, rows: Vec<MappingRow>) {
        let mut state = self.state.lock().unwrap();
        if state.rows != rows {
            state.set_rows(rows);
            gui::repaint();
        }
    }
    pub fn poll_action(&mut self) -> Option<MappingAction> {
        self.actions.try_recv().ok()
    }
}
