//! Queqiao's main window on Linux and macOS, drawn as Windows draws it (main_window.rs), measure for measure: the
//! night-blue sidebar (the magpie and the name, the account's devices, Help, Transfers and Settings, the account at the
//! bottom) and a page beside it. A device's page has the painting (main_art.rs) across its top, the device's state,
//! name and line and its gold button (Connect, or Wake up when it is offline) on it, and under it, on a warm paper
//! white, its tools as cards and the latest connections to it; Help, Transfers and Settings (tabs of cards,
//! settings.rs) on white, as on Windows. Before 2026-11-26 egui's own dark widgets drew it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use eframe::egui;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2};
use queqiao_core::text::tr;

use super::gui::View;
use super::presence::{Action, Shown};
use super::theme::{self, Icon};
use crate::model::{AccountState, MainDevice, Page};
use crate::settings::{Control, Signal, Tab};
use crate::tray::MENU_HELP;

// Layout, as Windows' (96-DPI units are egui's points). WIDTH x HEIGHT is the window's first size and its smallest:
// dragged larger, the page's width (`content`) and the height (`height`) follow it.
const WIDTH: f32 = 880.0;
const HEIGHT: f32 = 580.0;
const SIDEBAR: f32 = 216.0;
/// The page's left margin.
const LEFT: f32 = 32.0;
const NAV_TOP_BASE: f32 = 318.0;

thread_local! {
    /// The window's size this frame (points), never below WIDTH x HEIGHT.
    static SIZE: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((WIDTH, HEIGHT)) };
}

/// The page content's width (600 at the first size).
fn content() -> f32 {
    SIZE.get().0 - SIDEBAR - LEFT - 32.0
}

fn height() -> f32 {
    SIZE.get().1
}

/// How much taller than at first the window is: the device list takes it, the page links move down by it.
fn taller() -> f32 {
    SIZE.get().1 - HEIGHT
}

fn nav_top() -> f32 {
    NAV_TOP_BASE + taller()
}
const NAV_STEP: f32 = 40.0;
const DEVICE_ROW: f32 = 36.0;
// The Devices page (the user's design, 2026-12-05; as Windows'): the painting at its top with the chosen device's
// state, name and line and its gold button on it; the tools under it as cards; the latest connections.
const PAINTING: f32 = 274.0;
const PILL_Y: f32 = 74.0;
const NAME_Y: f32 = 100.0;
const LINE_Y: f32 = 150.0;
const GO_BUTTON: [f32; 4] = [LEFT, 186.0, 150.0, 40.0];
/// How wide the name and the line on the painting may go (as Windows': the magpies come in after them).
const NAME_WIDTH: f32 = 320.0;
const LINE_WIDTH: f32 = 430.0;
fn actions() -> [f32; 4] {
    [LEFT, PAINTING + 18.0, content(), 56.0]
}
const TOOL_GAP: f32 = 12.0;
const RECENT_Y: f32 = PAINTING + 96.0;
const RECENT_ROW: f32 = 40.0;
/// The "being controlled" banner under the painting, and how far it moves the rest of the page down (as Windows').
fn banner() -> [f32; 4] {
    [LEFT, PAINTING + 14.0, content(), 46.0]
}
const BANNER_SPACE: f32 = 58.0;
const BANNER_BACK: Color32 = Color32::from_rgb(0xEA, 0xF2, 0xFE);
const BANNER_EDGE: Color32 = Color32::from_rgb(0xC6, 0xDC, 0xF6);
/// The tile under the magpie at the sidebar's top (as Windows').
const SIDE_BADGE: Color32 = Color32::from_rgb(0xEE, 0xF1, 0xF8);

/// The magpie, made once the window is drawn first.
struct Pictures {
    logo: Option<egui::TextureHandle>,
}

pub(super) struct MainView {
    shown: Arc<Mutex<Shown>>,
    sender: Sender<Action>,
    /// The title the window has (tr("Queqiao") in the language it was set in).
    title: &'static str,
    help_id: String,
    code: String,
    selected: Option<String>,
    /// More...'s menu is open (for the chosen device).
    more_open: Option<String>,
    pictures: Option<Pictures>,
    /// The Devices page's painting and its size in pixels.
    painting: Option<(egui::TextureHandle, [usize; 2])>,
    /// Shared with Presence: false once closed.
    open: Arc<AtomicBool>,
    /// macOS: when the system permissions' states were last read (they change in System Settings, not here).
    #[cfg(target_os = "macos")]
    permissions_read: Option<std::time::Instant>,
}

impl MainView {
    pub(super) fn new(
        shown: Arc<Mutex<Shown>>,
        sender: Sender<Action>,
        open: Arc<AtomicBool>,
    ) -> MainView {
        MainView {
            shown,
            sender,
            title: tr("Queqiao"),
            help_id: String::new(),
            code: String::new(),
            selected: None,
            more_open: None,
            pictures: None,
            painting: None,
            open,
            #[cfg(target_os = "macos")]
            permissions_read: None,
        }
    }

    /// macOS: the permissions' states read again every 2 s while their tab shows; "Allow all" goes on to the next list,
    /// and while Screen Recording is not allowed the agent checks whether it was since it started (it then restarts
    /// by itself to put it in effect: this process never sees it).
    #[cfg(target_os = "macos")]
    fn read_permissions(&mut self, shown: &Shown) {
        if shown.page != Page::Settings
            || shown.tab != Tab::Permissions
            || self
                .permissions_read
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(2))
        {
            return;
        }
        self.permissions_read = Some(std::time::Instant::now());
        crate::mac::permissions::walk_on();
        if crate::mac::permissions::state(crate::settings::PermissionKind::ScreenRecording)
            != Some(true)
        {
            self.send(Action::CheckScreenRecording);
        }
        let states = crate::mac::permissions::states();
        if states != shown.settings.permissions
            && let Ok(mut state) = self.shown.lock()
        {
            state.settings.permissions = states;
        }
    }

    fn send(&self, action: Action) {
        let _ = self.sender.send(action);
    }

    fn set_page(&self, page: Page) {
        if let Ok(mut shown) = self.shown.lock() {
            shown.page = page;
        }
    }

    /// The chosen device: the one clicked, else the first other device (this PC is listed first).
    fn chosen<'a>(&self, shown: &'a Shown) -> Option<&'a MainDevice> {
        self.selected
            .as_ref()
            .and_then(|id| shown.devices.iter().find(|device| &device.id == id))
            .or_else(|| shown.devices.iter().find(|device| !device.this_pc))
            .or_else(|| shown.devices.first())
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, shown: &Shown) {
        let side = ui.max_rect();
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Rect::from_min_size(side.min + Vec2::new(x, y), Vec2::new(w, h))
        };
        let painter = ui.painter().clone();
        painter.rect_filled(side, CornerRadius::ZERO, theme::SIDE_BG);
        // The magpie and the name.
        let logo = at(16.0, 22.0, 40.0, 40.0);
        painter.rect_filled(logo, CornerRadius::same(12), SIDE_BADGE);
        if let Some(texture) = self.pictures.as_ref().and_then(|p| p.logo.as_ref()) {
            painter.image(
                texture.id(),
                logo.shrink(5.0),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        theme::text_in(
            &painter,
            at(66.0, 24.0, SIDEBAR - 76.0, 36.0),
            Align2::LEFT_CENTER,
            tr("Queqiao"),
            theme::bold(22.0),
            theme::WHITE,
        );
        // My devices, and their count.
        let label = at(18.0, 78.0, 186.0, 20.0);
        theme::text_in(
            &painter,
            label,
            Align2::LEFT_CENTER,
            tr("My devices"),
            theme::regular(14.0),
            theme::SIDE_MUTED,
        );
        if !shown.devices.is_empty() {
            theme::text_in(
                &painter,
                label,
                Align2::RIGHT_CENTER,
                &shown.devices.len().to_string(),
                theme::regular(14.0),
                theme::SIDE_MUTED,
            );
        }
        let list = at(10.0, 102.0, SIDEBAR - 20.0, 198.0 + taller());
        let chosen = (shown.page == Page::Devices)
            .then(|| self.chosen(shown).map(|device| device.id.clone()))
            .flatten();
        let mut clicked = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("devices")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    for device in &shown.devices {
                        let (row, response) = ui.allocate_exact_size(
                            Vec2::new(list.width(), DEVICE_ROW),
                            egui::Sense::click(),
                        );
                        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let painter = ui.painter();
                        let selected = chosen.as_deref() == Some(device.id.as_str());
                        if selected || response.hovered() {
                            painter.rect_filled(
                                row.shrink2(Vec2::new(0.0, 2.0)),
                                CornerRadius::same(6),
                                theme::SIDE_SELECTED,
                            );
                        }
                        if selected {
                            painter.rect_filled(
                                Rect::from_min_size(
                                    row.min + Vec2::new(0.0, 8.0),
                                    Vec2::new(3.0, 20.0),
                                ),
                                CornerRadius::same(2),
                                theme::GOLD,
                            );
                        }
                        let dot = if device.online || device.this_pc {
                            theme::ONLINE
                        } else {
                            theme::OFFLINE
                        };
                        painter.rect_filled(
                            Rect::from_center_size(
                                Pos2::new(row.left() + 18.0, row.center().y),
                                Vec2::splat(5.0),
                            ),
                            CornerRadius::same(1),
                            dot,
                        );
                        let mut name_width = row.width() - 44.0;
                        if device.this_pc {
                            let chip_text = tr("This PC");
                            let galley = theme::fitted(
                                painter,
                                chip_text,
                                theme::regular(12.0),
                                theme::SIDE_TEXT,
                                80.0,
                            );
                            let chip = Rect::from_min_size(
                                Pos2::new(
                                    row.right() - galley.size().x - 18.0,
                                    row.center().y - 10.0,
                                ),
                                Vec2::new(galley.size().x + 14.0, 20.0),
                            );
                            painter.rect_filled(chip, CornerRadius::same(10), theme::SIDE_CHIP);
                            painter.galley(
                                chip.center() - galley.size() / 2.0,
                                galley,
                                theme::SIDE_TEXT,
                            );
                            name_width = chip.left() - row.left() - 36.0;
                        }
                        if !device.controlled_by.is_empty() {
                            // Being controlled: a screen and the one device controlling it.
                            let chip = Rect::from_min_size(
                                Pos2::new(
                                    row.left() + 30.0 + name_width - 34.0,
                                    row.center().y - 10.0,
                                ),
                                Vec2::new(34.0, 20.0),
                            );
                            painter.rect_filled(chip, CornerRadius::same(8), theme::SIDE_CHIP);
                            theme::icon(
                                painter,
                                Icon::Devices,
                                Rect::from_center_size(
                                    Pos2::new(chip.left() + 11.0, chip.center().y),
                                    Vec2::splat(12.0),
                                ),
                                theme::GOLD,
                            );
                            theme::text_in(
                                painter,
                                Rect::from_min_max(
                                    Pos2::new(chip.left() + 18.0, chip.top()),
                                    chip.right_bottom(),
                                ),
                                Align2::CENTER_CENTER,
                                "1",
                                theme::regular(12.0),
                                theme::SIDE_TEXT,
                            );
                            name_width -= 40.0;
                        }
                        theme::text_in(
                            painter,
                            Rect::from_min_size(
                                Pos2::new(row.left() + 30.0, row.top()),
                                Vec2::new(name_width, row.height()),
                            ),
                            Align2::LEFT_CENTER,
                            &device.name,
                            theme::regular(14.0),
                            if device.online || device.this_pc {
                                theme::SIDE_TEXT
                            } else {
                                theme::SIDE_MUTED
                            },
                        );
                        if response.clicked() {
                            clicked = Some(device.id.clone());
                        }
                    }
                });
        });
        if let Some(id) = clicked {
            self.selected = Some(id);
            self.more_open = None;
            self.set_page(Page::Devices);
        }
        // Help, Transfers, Settings.
        painter.line_segment(
            [
                side.min + Vec2::new(18.0, nav_top() - 12.0),
                side.min + Vec2::new(SIDEBAR - 18.0, nav_top() - 12.0),
            ],
            Stroke::new(1.0_f32, theme::SIDE_LINE),
        );
        for (index, (page, glyph)) in [
            (Page::Help, Icon::Help),
            (Page::Transfers, Icon::Transfers),
            (Page::Settings, Icon::Settings),
        ]
        .into_iter()
        .enumerate()
        {
            let row = at(
                10.0,
                nav_top() + index as f32 * NAV_STEP,
                SIDEBAR - 20.0,
                36.0,
            );
            let response = theme::hit(ui, row, ("nav", index));
            let selected = shown.page == page;
            if selected || response.hovered() {
                painter.rect_filled(row, CornerRadius::same(6), theme::SIDE_SELECTED);
            }
            if selected {
                painter.rect_filled(
                    Rect::from_min_size(row.min + Vec2::new(0.0, 8.0), Vec2::new(3.0, 20.0)),
                    CornerRadius::same(2),
                    theme::GOLD,
                );
            }
            theme::icon(
                &painter,
                glyph,
                Rect::from_center_size(
                    Pos2::new(row.left() + 22.0, row.center().y),
                    Vec2::splat(18.0),
                ),
                theme::SIDE_TEXT,
            );
            theme::text_in(
                &painter,
                Rect::from_min_size(
                    row.min + Vec2::new(46.0, 0.0),
                    Vec2::new(row.width() - 50.0, row.height()),
                ),
                Align2::LEFT_CENTER,
                page.title(),
                theme::regular(14.0),
                if selected {
                    theme::WHITE
                } else {
                    theme::SIDE_TEXT
                },
            );
            if response.clicked() {
                self.more_open = None;
                self.set_page(page);
            }
        }
        // The account: a gold circle with the initial, the name, the state, Log in or out.
        painter.line_segment(
            [
                side.min + Vec2::new(18.0, height() - 82.0),
                side.min + Vec2::new(SIDEBAR - 18.0, height() - 82.0),
            ],
            Stroke::new(1.0_f32, theme::SIDE_LINE),
        );
        let area = at(12.0, height() - 70.0, SIDEBAR - 24.0, 58.0);
        let response = theme::hit(ui, area, "account");
        let center = Pos2::new(area.left() + 24.0, area.center().y);
        painter.circle_filled(center, 17.0, theme::GOLD);
        let (name, initial) = match shown.account {
            AccountState::LoggedOut => (tr("Not logged in").to_string(), "?".to_string()),
            _ => (
                shown.user.clone(),
                shown
                    .user
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_default(),
            ),
        };
        painter.text(
            center,
            Align2::CENTER_CENTER,
            initial,
            theme::bold(15.0),
            theme::ON_GOLD,
        );
        let x = area.left() + 52.0;
        theme::text_in(
            &painter,
            Rect::from_min_size(
                Pos2::new(x, area.top() + 2.0),
                Vec2::new(area.right() - x, 18.0),
            ),
            Align2::LEFT_CENTER,
            &name,
            theme::bold(14.0),
            theme::WHITE,
        );
        let (state, dot) = match shown.account {
            AccountState::Online => (tr("Online"), theme::ONLINE),
            AccountState::Offline => (tr("Cannot reach the server"), theme::OFFLINE),
            AccountState::LoggedOut => ("", theme::OFFLINE),
        };
        if !state.is_empty() {
            painter.circle_filled(Pos2::new(x + 3.0, area.top() + 29.0), 3.0, dot);
            theme::text_in(
                &painter,
                Rect::from_min_size(
                    Pos2::new(x + 10.0, area.top() + 20.0),
                    Vec2::new(area.right() - x - 10.0, 18.0),
                ),
                Align2::LEFT_CENTER,
                state,
                theme::regular(12.0),
                if dot == theme::ONLINE {
                    theme::ONLINE
                } else {
                    theme::SIDE_MUTED
                },
            );
        }
        let link = if shown.account == AccountState::LoggedOut {
            tr("Log in")
        } else {
            tr("Log out")
        };
        theme::text_in(
            &painter,
            Rect::from_min_size(
                Pos2::new(x, area.top() + 37.0),
                Vec2::new(area.right() - x, 18.0),
            ),
            Align2::LEFT_CENTER,
            link,
            theme::regular(12.0),
            theme::GOLD,
        );
        if response.clicked() {
            self.send(Action::Account);
        }
    }

    /// A page's title and the line under it (Help and Transfers).
    fn heading(&self, painter: &egui::Painter, page: Rect, title: &str, subtitle: &str) {
        let at = |y: f32, h: f32| {
            Rect::from_min_size(page.min + Vec2::new(LEFT, y), Vec2::new(content(), h))
        };
        theme::text_in(
            painter,
            at(24.0, 40.0),
            Align2::LEFT_CENTER,
            title,
            theme::bold(26.0),
            theme::TEXT,
        );
        theme::text_in(
            painter,
            at(64.0, 22.0),
            Align2::LEFT_CENTER,
            subtitle,
            theme::regular(12.0),
            theme::SECONDARY,
        );
    }

    /// The painting (main_art.rs) filling `rect`, the top of the Devices page: its texture made again only when its
    /// size in pixels changes (the window resized, or moved to a screen of another scale). Night blue without it.
    fn painting(&mut self, ui: &egui::Ui, rect: Rect) {
        let scale = ui.ctx().pixels_per_point();
        let size = [
            (rect.width() * scale).round().max(1.0) as usize,
            (rect.height() * scale).round().max(1.0) as usize,
        ];
        if self.painting.as_ref().is_none_or(|(_, made)| *made != size) {
            self.painting =
                crate::main_art::painting(size[0] as u32, size[1] as u32).map(|picture| {
                    let image = egui::ColorImage::from_rgba_premultiplied(size, picture.data());
                    let texture = ui.ctx().load_texture(
                        "queqiao-painting",
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    (texture, size)
                });
        }
        match &self.painting {
            Some((texture, _)) => ui.painter().image(
                texture.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            ),
            None => ui
                .painter()
                .rect_filled(rect, CornerRadius::ZERO, theme::SIDE_BG),
        };
    }

    /// The Devices page (as Windows'): the painting with the chosen device on it (its state, name, line and gold
    /// button), the tools as cards under it, the latest connections to it from this PC.
    fn devices(&mut self, ui: &mut egui::Ui, page: Rect, shown: &Shown) {
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Rect::from_min_size(page.min + Vec2::new(x, y), Vec2::new(w, h))
        };
        let painter = ui.painter().clone();
        painter.rect_filled(page, CornerRadius::ZERO, theme::PAPER);
        self.painting(
            ui,
            Rect::from_min_size(page.min, Vec2::new(page.width(), PAINTING)),
        );
        // On the painting: a status pill, the name, a line (where a connection goes, or what can be done), the
        // button. Logged out, and with no devices, the page's name instead of a device's.
        let device = self.chosen(shown).cloned();
        let logged_out = shown.account == AccountState::LoggedOut && shown.devices.is_empty();
        let (pill, name, line) = match &device {
            _ if logged_out => (
                Some((tr("Not logged in"), theme::PILL_OFF)),
                Page::Devices.title().to_string(),
                tr("Log in to see your devices.").to_string(),
            ),
            None => (
                None,
                Page::Devices.title().to_string(),
                tr("No devices yet: log in to this account on another PC, and it appears here.")
                    .to_string(),
            ),
            Some(device) => {
                let here = shown
                    .devices
                    .iter()
                    .find(|other| other.this_pc)
                    .map(|this| this.name.as_str());
                let line = match here {
                    _ if device.this_pc => {
                        tr("This PC: your other devices can control it.").to_string()
                    }
                    Some(here) if device.online => format!("{here}  →  {}", device.name),
                    _ if device.online => tr("Online: you can connect now.").to_string(),
                    _ => tr("Offline: a device of yours on its network can wake it.").to_string(),
                };
                let pill = if device.this_pc {
                    (tr("This PC"), theme::PILL_SELF)
                } else if device.online {
                    (tr("Online"), theme::PILL_ON)
                } else {
                    (tr("Offline"), theme::PILL_OFF)
                };
                (Some(pill), device.name.clone(), line)
            }
        };
        if let Some((label, colors)) = pill {
            let galley = theme::fitted(&painter, label, theme::regular(12.0), colors.1, 120.0);
            let pill_rect = at(LEFT, PILL_Y, galley.size().x + 32.0, 24.0);
            painter.rect_filled(pill_rect, CornerRadius::same(12), colors.0);
            painter.circle_filled(
                Pos2::new(pill_rect.left() + 15.0, pill_rect.center().y),
                4.0,
                colors.1,
            );
            painter.galley(
                Pos2::new(
                    pill_rect.left() + 23.0,
                    pill_rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                colors.1,
            );
        }
        theme::text_in(
            &painter,
            at(LEFT, NAME_Y, NAME_WIDTH.min(content()), 50.0),
            Align2::LEFT_CENTER,
            &name,
            theme::bold(38.0),
            theme::WHITE,
        );
        // Two lines at most (a longer sentence is cut).
        let mut job = egui::text::LayoutJob::single_section(
            line,
            egui::TextFormat::simple(theme::regular(15.0), theme::ON_PAINTING_MUTED),
        );
        job.wrap = egui::text::TextWrapping {
            max_width: LINE_WIDTH.min(content()),
            max_rows: 2,
            break_anywhere: false,
            overflow_character: Some('…'),
        };
        painter.galley(
            at(LEFT, LINE_Y + 2.0, 0.0, 0.0).min,
            painter.layout_job(job),
            theme::ON_PAINTING_MUTED,
        );
        let [gx, gy, gw, gh] = GO_BUTTON;
        let go = at(gx, gy, gw, gh);
        let device = match device {
            _ if logged_out => {
                if theme::gold_button(ui, go, tr("Log in")) {
                    self.send(Action::Account);
                }
                return;
            }
            None => return,
            Some(device) => device,
        };
        if !device.this_pc {
            let label = if device.online {
                tr("Connect")
            } else {
                tr("Wake up")
            };
            if theme::gold_button(ui, go, label) {
                self.send(if device.online {
                    Action::Connect(device.id.clone())
                } else {
                    Action::Wake(device.id.clone())
                });
            }
        }
        // Another device of the account controls it (the user, 2026-11-26): the banner under the painting, with
        // Disconnect; the rest of the page below it.
        let below = if device.controlled_by.is_empty() {
            0.0
        } else {
            self.banner(ui, page, &device);
            BANNER_SPACE
        };
        self.actions(ui, page, &device, below);
        // The latest connections to it from this PC: a card each.
        let recent_y = RECENT_Y + below;
        theme::text_in(
            &painter,
            at(LEFT, recent_y, content(), 24.0),
            Align2::LEFT_CENTER,
            tr("Recent connections"),
            theme::bold(16.0),
            theme::TEXT,
        );
        let rows: Vec<_> = shown
            .connections
            .iter()
            .filter(|row| row.device_id == device.id)
            // Three at the first size; more as the window grows taller.
            .take(3 + (taller() / RECENT_ROW).max(0.0) as usize)
            .collect();
        if rows.is_empty() {
            let empty = if device.this_pc {
                tr("Sessions from this PC to your other devices are listed on their pages.")
            } else {
                tr("No connections from this PC yet.")
            };
            theme::text_in(
                &painter,
                at(LEFT, recent_y + 30.0, content(), 22.0),
                Align2::LEFT_CENTER,
                empty,
                theme::regular(12.0),
                theme::SECONDARY,
            );
        }
        let height = RECENT_ROW - 6.0;
        for (index, row) in rows.into_iter().enumerate() {
            let y = recent_y + 32.0 + index as f32 * RECENT_ROW;
            let card = at(LEFT, y, content(), height);
            painter.rect_filled(card, CornerRadius::same(10), theme::WHITE);
            painter.rect_stroke(
                card,
                CornerRadius::same(10),
                Stroke::new(1.0_f32, theme::CARD_EDGE),
                StrokeKind::Inside,
            );
            theme::icon(
                &painter,
                Icon::Clock,
                at(LEFT + 14.0, y + (height - 18.0) / 2.0, 18.0, 18.0),
                theme::ICON_INK,
            );
            theme::text_in(
                &painter,
                at(LEFT + 44.0, y, content() / 2.0 - 140.0, height),
                Align2::LEFT_CENTER,
                &device.name,
                theme::regular(14.0),
                theme::TEXT,
            );
            theme::text_in(
                &painter,
                at(LEFT + content() / 2.0 - 90.0, y, 180.0, height),
                Align2::CENTER_CENTER,
                &row.when,
                theme::regular(14.0),
                theme::SECONDARY,
            );
            theme::text_in(
                &painter,
                at(LEFT + content() - 156.0, y, 140.0, height),
                Align2::RIGHT_CENTER,
                &row.length,
                theme::regular(14.0),
                theme::SECONDARY,
            );
        }
    }

    /// The "being controlled" banner under the painting (as the Windows main window's): a pale blue band, a screen, the
    /// label, a divider, the sentence, Disconnect on the right.
    fn banner(&mut self, ui: &mut egui::Ui, page: Rect, device: &MainDevice) {
        let painter = ui.painter().clone();
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Rect::from_min_size(page.min + Vec2::new(x, y), Vec2::new(w, h))
        };
        let [bx, by, bw, bh] = banner();
        let band = at(bx, by, bw, bh);
        painter.rect_filled(band, CornerRadius::same(10), BANNER_BACK);
        painter.rect_stroke(
            band,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, BANNER_EDGE),
            StrokeKind::Inside,
        );
        let (label, words) = crate::model::controlled_banner();
        theme::icon(
            &painter,
            Icon::Devices,
            Rect::from_center_size(
                Pos2::new(band.left() + 26.0, band.center().y),
                Vec2::splat(18.0),
            ),
            theme::ACCENT,
        );
        let galley = theme::fitted(&painter, label, theme::bold(14.0), theme::ACCENT, 160.0);
        let label_right = band.left() + 46.0 + galley.size().x;
        painter.galley(
            Pos2::new(band.left() + 46.0, band.center().y - galley.size().y / 2.0),
            galley,
            theme::ACCENT,
        );
        painter.line_segment(
            [
                Pos2::new(label_right + 12.0, band.top() + 14.0),
                Pos2::new(label_right + 12.0, band.bottom() - 14.0),
            ],
            Stroke::new(1.0_f32, BANNER_EDGE),
        );
        let end = Rect::from_min_size(
            Pos2::new(band.right() - 114.0, band.center().y - 14.0),
            Vec2::new(102.0, 28.0),
        );
        // The sentence on one line where it fits (Chinese), else wrapped onto two, centred in the band.
        let area = Rect::from_min_max(
            Pos2::new(label_right + 26.0, band.top()),
            Pos2::new(end.left() - 10.0, band.bottom()),
        );
        let galley = painter.layout(
            words.to_string(),
            theme::regular(12.0),
            theme::ACCENT,
            area.width(),
        );
        painter.galley(
            Pos2::new(area.left(), area.center().y - galley.size().y / 2.0),
            galley,
            theme::ACCENT,
        );
        if theme::button(ui, end, tr("Disconnect"), true) {
            self.send(Action::EndControl(device.id.clone()));
        }
    }

    /// The tools under the painting, a card each: Send files, Command line, Viewing mode, More (each where it can be used
    /// now).
    fn actions(&mut self, ui: &mut egui::Ui, page: Rect, device: &MainDevice, below: f32) {
        let row = Rect::from_min_size(
            page.min + Vec2::new(actions()[0], actions()[1] + below),
            Vec2::new(actions()[2], actions()[3]),
        );
        let painter = ui.painter().clone();
        let other = !device.this_pc;
        let cells = [
            (Icon::Files, tr("Send files"), other && device.online),
            (Icon::Terminal, tr("Command line"), other && device.online),
            (Icon::Watch, tr("Viewing mode"), other && device.online),
            (Icon::More, tr("More"), other),
        ];
        let gaps = TOOL_GAP * (cells.len() - 1) as f32;
        let width = (row.width() - gaps) / cells.len() as f32;
        for (index, (glyph, label, enabled)) in cells.into_iter().enumerate() {
            let cell = Rect::from_min_size(
                row.min + Vec2::new(index as f32 * (width + TOOL_GAP), 0.0),
                Vec2::new(width, row.height()),
            );
            let response = if enabled {
                theme::hit(ui, cell, ("action", index))
            } else {
                ui.interact(cell, ui.id().with(("action", index)), egui::Sense::hover())
            };
            // The card: a soft shadow under it, white (lighter blue under the pointer), a faint edge.
            painter.rect_filled(
                cell.translate(Vec2::new(0.0, 2.0)),
                CornerRadius::same(12),
                theme::CARD_SHADOW,
            );
            let fill = if enabled && response.hovered() {
                theme::CARD_HOVER
            } else {
                theme::WHITE
            };
            painter.rect_filled(cell, CornerRadius::same(12), fill);
            painter.rect_stroke(
                cell,
                CornerRadius::same(12),
                Stroke::new(1.0_f32, theme::CARD_EDGE),
                StrokeKind::Inside,
            );
            let color = if enabled {
                theme::TEXT
            } else {
                theme::DISABLED
            };
            let galley = theme::fitted(&painter, label, theme::regular(14.0), color, width - 50.0);
            let total = 18.0 + 10.0 + galley.size().x;
            let x = cell.center().x - total / 2.0;
            theme::icon(
                &painter,
                glyph,
                Rect::from_center_size(Pos2::new(x + 9.0, cell.center().y), Vec2::splat(18.0)),
                if enabled {
                    theme::ICON_INK
                } else {
                    theme::DISABLED
                },
            );
            painter.galley(
                Pos2::new(x + 28.0, cell.center().y - galley.size().y / 2.0),
                galley,
                color,
            );
            if enabled && response.clicked() {
                match glyph {
                    Icon::Files => self.send(Action::Files(device.id.clone())),
                    Icon::Terminal => self.send(Action::Terminal(device.id.clone())),
                    Icon::Watch => self.send(Action::Watch(device.id.clone())),
                    _ => self.more_open = Some(device.id.clone()),
                }
            }
        }

    }

    fn help(&mut self, ui: &mut egui::Ui, page: Rect, shown: &Shown) {
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Rect::from_min_size(page.min + Vec2::new(x, y), Vec2::new(w, h))
        };
        let painter = ui.painter().clone();
        self.heading(
            &painter,
            page,
            Page::Help.title(),
            Page::Help.subtitle(&shown.settings),
        );
        theme::text_in(
            &painter,
            at(LEFT, 98.0, content(), 24.0),
            Align2::LEFT_CENTER,
            tr("Let someone help this PC"),
            theme::bold(16.0),
            theme::TEXT,
        );
        let card = at(LEFT, 128.0, content(), 132.0);
        painter.rect_filled(card, CornerRadius::same(12), theme::CARD);
        painter.rect_stroke(
            card,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, theme::DIVIDER),
            StrokeKind::Inside,
        );
        let half = content() * 0.5;
        match &shown.help {
            Some((help_id, code)) => {
                theme::text_in(
                    &painter,
                    at(LEFT + 20.0, 138.0, 260.0, 18.0),
                    Align2::LEFT_CENTER,
                    tr("Help ID"),
                    theme::regular(12.0),
                    theme::SECONDARY,
                );
                theme::text_in(
                    &painter,
                    at(LEFT + 20.0, 156.0, 280.0, 44.0),
                    Align2::LEFT_CENTER,
                    help_id,
                    theme::bold(30.0),
                    theme::TEXT,
                );
                theme::text_in(
                    &painter,
                    at(LEFT + half + 6.0, 138.0, 260.0, 18.0),
                    Align2::LEFT_CENTER,
                    tr("Code"),
                    theme::regular(12.0),
                    theme::SECONDARY,
                );
                theme::text_in(
                    &painter,
                    at(LEFT + half + 6.0, 156.0, 280.0, 44.0),
                    Align2::LEFT_CENTER,
                    &queqiao_core::invitation::halved_code(code),
                    theme::bold(30.0),
                    theme::ACCENT,
                );
                let buttons = [
                    (tr("Copy invitation"), Action::CopyInvitation),
                    (tr("New code"), Action::HelpNewCode),
                    (tr("New help ID"), Action::NewHelpId),
                    (tr("Stop"), Action::HelpClose),
                ];
                let step = (content() - 28.0) / 4.0;
                for (index, (label, action)) in buttons.into_iter().enumerate() {
                    if theme::button(
                        ui,
                        at(LEFT + 20.0 + index as f32 * step, 208.0, step - 12.0, 34.0),
                        label,
                        true,
                    ) {
                        self.send(action);
                    }
                }
            }
            None => {
                let text = tr(
                    "Copy the invitation and send it to someone you trust. The code changes after use. Select Stop to close the invitation.",
                );
                let galley = painter.layout(
                    text.to_string(),
                    theme::regular(14.0),
                    theme::SECONDARY,
                    content() - 40.0,
                );
                painter.galley(
                    page.min + Vec2::new(LEFT + 20.0, 148.0),
                    galley,
                    theme::SECONDARY,
                );
                if theme::button(
                    ui,
                    at(LEFT + 20.0, 208.0, content() - 40.0, 34.0),
                    tr("Create invitation"),
                    true,
                ) {
                    self.send(Action::Choose(MENU_HELP));
                }
            }
        }
        theme::text_in(
            &painter,
            at(LEFT, 290.0, content(), 24.0),
            Align2::LEFT_CENTER,
            tr("Help someone"),
            theme::bold(16.0),
            theme::TEXT,
        );
        let card = at(LEFT, 320.0, content(), 120.0);
        painter.rect_filled(card, CornerRadius::same(12), theme::CARD);
        painter.rect_stroke(
            card,
            CornerRadius::same(12),
            Stroke::new(1.0, theme::DIVIDER),
            StrokeKind::Inside,
        );
        theme::text_in(
            &painter,
            at(LEFT + 20.0, 332.0, 200.0, 18.0),
            Align2::LEFT_CENTER,
            tr("Help ID"),
            theme::regular(12.0),
            theme::SECONDARY,
        );
        theme::text_in(
            &painter,
            at(LEFT + half - 66.0, 332.0, 200.0, 18.0),
            Align2::LEFT_CENTER,
            tr("Code"),
            theme::regular(12.0),
            theme::SECONDARY,
        );
        let fields = super::lists::help_fields(ui, &mut self.help_id, &mut self.code);
        let id_response = ui.put(
            at(LEFT + 20.0, 356.0, half - 98.0, 32.0),
            egui::TextEdit::singleline(&mut self.help_id)
                .id(fields[0])
                .font(theme::regular(14.0))
                .margin(Vec2::new(8.0, 6.0)),
        );
        let code_response = ui.put(
            at(LEFT + half - 66.0, 356.0, half - 97.0, 32.0),
            egui::TextEdit::singleline(&mut self.code)
                .id(fields[1])
                .font(theme::regular(14.0))
                .margin(Vec2::new(8.0, 6.0)),
        );
        // A link opened (macOS) fills both.
        if let Some((help_id, code)) = self.shown.lock().ok().and_then(|mut s| s.fill_help.take()) {
            self.help_id = help_id;
            self.code = queqiao_core::invitation::halved_code(&code);
        }
        // Also accept a link entered as text without a paste event.
        let changed = if id_response.changed() {
            Some(&self.help_id)
        } else if code_response.changed() {
            Some(&self.code)
        } else {
            None
        };
        if let Some((id, code)) = changed.and_then(|text| queqiao_core::invitation::parse(text)) {
            self.help_id = id;
            self.code = queqiao_core::invitation::halved_code(&code);
        }
        let enter = (id_response.lost_focus() || code_response.lost_focus())
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if (theme::button(
            ui,
            at(LEFT + content() - 151.0, 355.0, 131.0, 34.0),
            tr("Connect"),
            true,
        ) || enter)
            && !self.help_id.trim().is_empty()
        {
            self.send(Action::HelpSomeone {
                help_id: self.help_id.chars().filter(char::is_ascii_digit).collect(),
                code: crate::model::normalize_code(&self.code),
            });
        }
        let hint = tr(
            "Paste their invitation into either field. Check the ID and code, then select Connect.",
        );
        let galley = painter.layout(
            hint.to_string(),
            theme::regular(12.0),
            theme::SECONDARY,
            content() - 40.0,
        );
        painter.galley(page.min + Vec2::new(LEFT + 20.0, 400.0), galley, theme::SECONDARY);
    }

    fn transfers(&mut self, ui: &mut egui::Ui, page: Rect, shown: &Shown) {
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Rect::from_min_size(page.min + Vec2::new(x, y), Vec2::new(w, h))
        };
        let painter = ui.painter().clone();
        self.heading(
            &painter,
            page,
            Page::Transfers.title(),
            Page::Transfers.subtitle(&shown.settings),
        );
        if shown.transfers.is_empty() {
            let text = tr(
                "Nothing yet: files sent in a session (drag them onto its window) and files received appear here.",
            );
            let galley = painter.layout(
                text.to_string(),
                theme::regular(14.0),
                theme::SECONDARY,
                content(),
            );
            painter.galley(page.min + Vec2::new(LEFT, 110.0), galley, theme::SECONDARY);
        }
        let list = at(LEFT, 100.0, content(), 372.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("transfers")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    for row in &shown.transfers {
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(list.width(), 52.0),
                            egui::Sense::hover(),
                        );
                        let painter = ui.painter();
                        let square = Rect::from_min_size(
                            rect.min + Vec2::new(12.0, 10.0),
                            Vec2::splat(32.0),
                        );
                        painter.rect_filled(square, CornerRadius::same(6), theme::CARD);
                        theme::icon(
                            painter,
                            if row.received {
                                Icon::Received
                            } else {
                                Icon::Sent
                            },
                            square.shrink(8.0),
                            theme::ACCENT,
                        );
                        theme::text_in(
                            painter,
                            Rect::from_min_size(
                                rect.min + Vec2::new(58.0, 8.0),
                                Vec2::new(rect.width() - 70.0, 20.0),
                            ),
                            Align2::LEFT_CENTER,
                            &row.name,
                            theme::regular(14.0),
                            theme::TEXT,
                        );
                        theme::text_in(
                            painter,
                            Rect::from_min_size(
                                rect.min + Vec2::new(58.0, 28.0),
                                Vec2::new(rect.width() - 70.0, 18.0),
                            ),
                            Align2::LEFT_CENTER,
                            &row.detail,
                            theme::regular(12.0),
                            theme::SECONDARY,
                        );
                        painter.line_segment(
                            [
                                rect.left_bottom() + Vec2::new(58.0, -1.0),
                                rect.right_bottom() - Vec2::new(0.0, 1.0),
                            ],
                            Stroke::new(1.0_f32, theme::DIVIDER),
                        );
                    }
                });
        });
        if theme::button(
            ui,
            at(LEFT, 492.0, 180.0, 34.0),
            tr("Open received files"),
            true,
        ) {
            self.send(Action::OpenReceived);
        }
        if theme::button(
            ui,
            at(LEFT + 192.0, 492.0, 140.0, 34.0),
            tr("Clear the list"),
            !shown.transfers.is_empty(),
        ) {
            self.send(Action::ClearTransfers);
        }
    }

    /// Settings: the title, the tabs (a short gold line under the chosen one), then its cards, as on Windows.
    fn settings(&mut self, ui: &mut egui::Ui, page: Rect, shown: &Shown) {
        #[cfg(target_os = "macos")]
        self.read_permissions(shown);
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Rect::from_min_size(page.min + Vec2::new(x, y), Vec2::new(w, h))
        };
        let painter = ui.painter().clone();
        theme::text_in(
            &painter,
            at(LEFT, 20.0, content(), 40.0),
            Align2::LEFT_CENTER,
            Page::Settings.title(),
            theme::bold(26.0),
            theme::TEXT,
        );
        let mut x = LEFT;
        for tab in Tab::ALL {
            let galley =
                theme::fitted(&painter, tab.title(), theme::bold(16.0), theme::TEXT, 200.0);
            let width = galley.size().x;
            let place = at(x, 66.0, width, 30.0);
            let response = theme::hit(ui, place.expand2(Vec2::new(8.0, 4.0)), ("tab", tab.title()));
            let chosen = tab == shown.tab;
            painter.galley(
                Pos2::new(place.left(), place.center().y - galley.size().y / 2.0),
                galley,
                if chosen {
                    theme::TEXT
                } else {
                    theme::SECONDARY
                },
            );
            if chosen {
                painter.rect_filled(
                    Rect::from_center_size(
                        Pos2::new(place.center().x, page.top() + 100.0),
                        Vec2::new(24.0, 4.0),
                    ),
                    CornerRadius::same(2),
                    theme::GOLD,
                );
            }
            if response.clicked()
                && let Ok(mut state) = self.shown.lock()
            {
                state.tab = tab;
            }
            x += width + 30.0;
        }
        painter.line_segment(
            [
                page.min + Vec2::new(LEFT, 106.0),
                page.min + Vec2::new(LEFT + content(), 106.0),
            ],
            Stroke::new(1.0_f32, theme::DIVIDER),
        );
        let area = at(LEFT, 112.0, content() + 16.0, height() - 124.0);
        let rows = crate::settings::rows(shown.tab, &shown.settings);
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("settings", shown.tab.title()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_enabled_ui(!shown.locked, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                        let mut index = 0;
                        while index < rows.len() {
                            let mut end = index + 1;
                            while end < rows.len() && rows[end].sub {
                                end += 1;
                            }
                            if index > 0 {
                                ui.add_space(10.0);
                            }
                            egui::Frame::new()
                                .fill(theme::WHITE)
                                .stroke(Stroke::new(1.0_f32, theme::DIVIDER))
                                .corner_radius(12)
                                .show(ui, |ui| {
                                    ui.set_width(content());
                                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                                    for (offset, row) in rows[index..end].iter().enumerate() {
                                        self.setting(ui, row, index + offset, offset > 0);
                                    }
                                });
                            index = end;
                        }
                        ui.add_space(8.0);
                    });
                });
        });
    }

    /// One card's row: its icon, title, the line under it, and its control on the right.
    fn setting(
        &mut self,
        ui: &mut egui::Ui,
        row: &crate::settings::Row,
        index: usize,
        line_above: bool,
    ) {
        let height = if row.detail.is_empty() { 52.0 } else { 68.0 };
        let (rect, _) = ui.allocate_exact_size(Vec2::new(content(), height), egui::Sense::hover());
        let painter = ui.painter().clone();
        if line_above {
            painter.line_segment(
                [
                    rect.left_top() + Vec2::new(56.0, 0.0),
                    rect.right_top() - Vec2::new(18.0, 0.0),
                ],
                Stroke::new(1.0_f32, theme::DIVIDER),
            );
        }
        if let Some(glyph) = settings_icon(row.glyph) {
            theme::icon(
                &painter,
                glyph,
                Rect::from_center_size(
                    Pos2::new(rect.left() + 30.0, rect.center().y),
                    Vec2::splat(18.0),
                ),
                theme::TEXT,
            );
        }
        let right = rect.right() - 18.0;
        // The control, laid out from the right; the title stops before it.
        let control_width = match &row.control {
            Control::Switch { .. } => 84.0,
            Control::Choice { .. } => 200.0,
            Control::Buttons(buttons) => buttons.len() as f32 * 150.0,
            Control::Keys { keys, .. } => 40.0 + keys.len() as f32 * 56.0,
            Control::Permission { open, .. } => 124.0 + if open.is_some() { 96.0 } else { 0.0 },
        };
        let title_width = (right - control_width - 16.0 - (rect.left() + 56.0)).max(80.0);
        let (title_y, detail_y) = if row.detail.is_empty() {
            (rect.center().y, 0.0)
        } else {
            (rect.top() + 24.0, rect.top() + 46.0)
        };
        theme::text_in(
            &painter,
            Rect::from_center_size(
                Pos2::new(rect.left() + 56.0 + title_width / 2.0, title_y),
                Vec2::new(title_width, 22.0),
            ),
            Align2::LEFT_CENTER,
            &row.title,
            theme::regular(14.0),
            theme::TEXT,
        );
        if !row.detail.is_empty() {
            theme::text_in(
                &painter,
                Rect::from_center_size(
                    Pos2::new(rect.left() + 56.0 + title_width / 2.0, detail_y),
                    Vec2::new(title_width, 20.0),
                ),
                Align2::LEFT_CENTER,
                &row.detail,
                theme::regular(12.0),
                theme::SECONDARY,
            );
        }
        let middle = rect.center().y;
        match &row.control {
            Control::Switch { id, on } => {
                let place = Rect::from_min_size(
                    Pos2::new(right - 44.0, middle - 12.0),
                    Vec2::new(44.0, 24.0),
                );
                let response = ui.put(place, |ui: &mut egui::Ui| theme::switch(ui, *on));
                if response.clicked() {
                    self.send(Action::Choose(*id));
                }
                theme::text_in(
                    &painter,
                    Rect::from_min_size(
                        Pos2::new(right - 84.0, middle - 10.0),
                        Vec2::new(32.0, 20.0),
                    ),
                    Align2::RIGHT_CENTER,
                    if *on { tr("On") } else { tr("Off") },
                    theme::regular(12.0),
                    theme::SECONDARY,
                );
            }
            Control::Choice { value, options } => {
                let place = Rect::from_min_size(
                    Pos2::new(right - 200.0, middle - 16.0),
                    Vec2::new(200.0, 32.0),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(place), |ui| {
                    theme::light(ui);
                    egui::ComboBox::from_id_salt(("settings choice", index))
                        .selected_text(value)
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for (id, label, chosen) in options {
                                if ui.selectable_label(*chosen, label).clicked() {
                                    self.send(Action::Choose(*id));
                                }
                            }
                        });
                });
            }
            Control::Buttons(buttons) => {
                let mut x = right;
                for (id, label) in buttons.iter().rev() {
                    let galley =
                        theme::fitted(&painter, label, theme::regular(14.0), theme::TEXT, 300.0);
                    let width = galley.size().x + 32.0;
                    x -= width;
                    // Told apart by their ids: a page may have several with the same words.
                    if theme::keyed_button(
                        ui,
                        Rect::from_min_size(Pos2::new(x, middle - 16.0), Vec2::new(width, 32.0)),
                        label,
                        true,
                        ("settings button", *id),
                    ) {
                        self.send(Action::Choose(*id));
                    }
                    x -= 10.0;
                }
            }
            Control::Permission { signal, open } => {
                let mut x = right;
                // "Open..." while not allowed, each with its own id (one shared id let only the last be clicked).
                if let Some(id) = open {
                    let label = tr("Open...");
                    let galley =
                        theme::fitted(&painter, label, theme::regular(14.0), theme::TEXT, 300.0);
                    let width = galley.size().x + 32.0;
                    x -= width;
                    if theme::keyed_button(
                        ui,
                        Rect::from_min_size(Pos2::new(x, middle - 16.0), Vec2::new(width, 32.0)),
                        label,
                        true,
                        ("settings button", *id),
                    ) {
                        self.send(Action::Choose(*id));
                    }
                    x -= 12.0;
                }
                // The signal: a tinted pill, its dot and word in the signal's colour.
                let (dot, ink) = match signal {
                    Signal::Allowed => theme::SIGNAL_GREEN,
                    Signal::Missing => theme::SIGNAL_RED,
                    Signal::Optional => theme::SIGNAL_AMBER,
                    Signal::Unknown | Signal::ManualCheck => theme::SIGNAL_GREY,
                };
                let word = signal.word();
                let galley = theme::fitted(&painter, word, theme::regular(13.0), ink, 200.0);
                let width = galley.size().x + 36.0;
                let pill = Rect::from_min_size(
                    Pos2::new(x - width, middle - 13.0),
                    Vec2::new(width, 26.0),
                );
                painter.rect_filled(pill, CornerRadius::same(13), dot.gamma_multiply(0.14));
                painter.circle_filled(Pos2::new(pill.left() + 15.0, middle), 4.5, dot);
                theme::text_in(
                    &painter,
                    Rect::from_min_max(
                        Pos2::new(pill.left() + 25.0, pill.top()),
                        Pos2::new(pill.right() - 11.0, pill.bottom()),
                    ),
                    Align2::LEFT_CENTER,
                    word,
                    theme::regular(13.0),
                    ink,
                );
            }
            Control::Keys { id, keys } => {
                let pencil =
                    Rect::from_min_size(Pos2::new(right - 30.0, middle - 15.0), Vec2::splat(30.0));
                let response = theme::hit(ui, pencil, ("keys", *id));
                if response.hovered() {
                    painter.rect_filled(pencil, CornerRadius::same(6), theme::CARD);
                }
                draw_pencil(&painter, pencil.shrink(8.0), theme::SECONDARY);
                if response.clicked() {
                    self.send(Action::Choose(*id));
                }
                if keys.is_empty() {
                    theme::text_in(
                        &painter,
                        Rect::from_min_size(
                            Pos2::new(right - 160.0, middle - 12.0),
                            Vec2::new(120.0, 24.0),
                        ),
                        Align2::RIGHT_CENTER,
                        tr("Not set"),
                        theme::regular(12.0),
                        theme::SECONDARY,
                    );
                }
                let mut x = right - 38.0;
                for key in keys.iter().rev() {
                    let galley =
                        theme::fitted(&painter, key, theme::regular(12.0), theme::ACCENT, 120.0);
                    let width = (galley.size().x + 18.0).max(30.0);
                    x -= width;
                    let chip =
                        Rect::from_min_size(Pos2::new(x, middle - 12.0), Vec2::new(width, 24.0));
                    painter.rect_filled(chip, CornerRadius::same(6), theme::PILL_SELF.0);
                    painter.galley(chip.center() - galley.size() / 2.0, galley, theme::ACCENT);
                    x -= 6.0;
                }
            }
        }
    }
}

/// Settings' card icons (Segoe MDL2 code points on Windows) as the shapes drawn here.
fn settings_icon(glyph: &str) -> Option<Icon> {
    Some(match glyph {
        "\u{E7E8}" => Icon::Wake,
        "\u{E895}" | "\u{E896}" => Icon::Transfers,
        "\u{E946}" | "\u{E774}" | "\u{E839}" | "\u{E7F4}" => Icon::Devices,
        "\u{E716}" | "\u{E8BD}" => Icon::Help,
        "\u{E8B7}" | "\u{E77F}" => Icon::Files,
        "\u{E756}" | "\u{E765}" => Icon::Terminal,
        "\u{E72E}" => Icon::Settings,
        _ => return None,
    })
}

/// A pencil (Change), drawn.
fn draw_pencil(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.3_f32, color);
    let (a, b) = (
        rect.left_bottom() + Vec2::new(1.0, -1.0),
        rect.right_top() + Vec2::new(-2.0, 2.0),
    );
    painter.line_segment([a, b], stroke);
    painter.line_segment([a + Vec2::new(3.0, 0.0), b + Vec2::new(3.0, 0.0)], stroke);
    painter.line_segment([b, b + Vec2::new(3.0, 0.0)], stroke);
    painter.line_segment([a, a + Vec2::new(3.0, 0.0)], stroke);
}

/// Tests: the Devices page for each of main_art.rs's made-up accounts, pictured as <name>.bmp in `folder` (on the
/// display in DISPLAY: a test X server); their names.
pub(crate) fn save_samples(folder: &std::path::Path) -> std::io::Result<Vec<&'static str>> {
    let shown = Arc::new(Mutex::new(Shown {
        page: Page::Devices,
        user: String::new(),
        account: AccountState::Online,
        devices: Vec::new(),
        transfers: Vec::new(),
        connections: Vec::new(),
        help: None,
        settings: crate::settings::Shown::default(),
        tab: crate::settings::Tab::default(),
        locked: false,
        fill_help: None,
    }));
    let (sender, _actions) = std::sync::mpsc::channel();
    let view = MainView::new(shown.clone(), sender, Arc::new(AtomicBool::new(true)));
    let window = super::gui::open(Box::new(view)).map_err(std::io::Error::other)?;
    let mut names = Vec::new();
    for sample in crate::main_art::samples() {
        if let Ok(mut now) = shown.lock() {
            now.user = sample.user.to_string();
            now.account = sample.account;
            now.devices = sample.devices;
            now.connections = sample.connections;
            now.page = sample.page;
        }
        super::gui::repaint();
        std::thread::sleep(std::time::Duration::from_millis(900));
        window.save_picture(&folder.join(format!("{}.bmp", sample.name)))?;
        names.push(sample.name);
    }
    Ok(names)
}

impl View for MainView {
    fn builder(&self) -> egui::ViewportBuilder {
        let mut builder = egui::ViewportBuilder::default()
            .with_title(tr("Queqiao"))
            .with_inner_size([WIDTH, HEIGHT])
            .with_min_inner_size([WIDTH, HEIGHT])
            .with_resizable(true);
        if let Some((width, height, rgba)) = super::icon::icon(64) {
            builder = builder.with_icon(egui::IconData {
                rgba,
                width,
                height,
            });
        }
        builder
    }

    fn draw(&mut self, ctx: &egui::Context) -> bool {
        if !self.open.load(Ordering::Relaxed) {
            return false;
        }
        let screen = ctx.screen_rect();
        SIZE.set((screen.width().max(WIDTH), screen.height().max(HEIGHT)));
        let Ok(shown) = self.shown.lock().map(|shown| shown.clone()) else {
            return true;
        };
        // The title in the language in use (it can change in Settings while the window is open).
        let title = tr("Queqiao");
        if self.title != title {
            self.title = title;
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.to_string()));
        }
        if self.pictures.is_none() {
            let load = |name: &str, image: Option<(u32, u32, Vec<u8>)>| {
                image.map(|(width, height, rgba)| {
                    ctx.load_texture(
                        name,
                        egui::ColorImage::from_rgba_unmultiplied(
                            [width as usize, height as usize],
                            &rgba,
                        ),
                        egui::TextureOptions::LINEAR,
                    )
                })
            };
            self.pictures = Some(Pictures {
                logo: load("queqiao-logo", super::icon::icon(64)),
            });
        }
        egui::SidePanel::left("sidebar")
            .exact_width(SIDEBAR)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(theme::SIDE_BG))
            .show(ctx, |ui| self.sidebar(ui, &shown));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::WHITE))
            .show(ctx, |ui| {
                theme::light(ui);
                let page = ui.max_rect();
                match shown.page {
                    Page::Devices => self.devices(ui, page, &shown),
                    Page::Help => self.help(ui, page, &shown),
                    Page::Transfers => self.transfers(ui, page, &shown),
                    Page::Settings => self.settings(ui, page, &shown),
                }
            });
        if let Some(id)=self.more_open.clone() {
            use crate::{device_tools::{self,Tool},mapping::Hit};
            let Some(device)=shown.devices.iter().find(|d| d.id==id && !d.this_pc) else {self.more_open=None;return true;};
            let scene=device_tools::scene(&device.name,device.online);
            let mut hit=None;
            let modal=egui::Modal::new(egui::Id::new("device tools")).frame(egui::Frame::NONE).show(ctx,|ui|{
                let (r,_)=ui.allocate_exact_size(egui::vec2(device_tools::WIDTH as f32,device_tools::HEIGHT as f32),egui::Sense::hover());
                super::mapping::paint(ui.painter(),r.min,&scene);
                for button in &scene.buttons {
                    let [x,y,w,h]=button.area;
                    let rect=Rect::from_min_size(r.min+egui::vec2(x as f32,y as f32),egui::vec2(w as f32,h as f32));
                    if button.enabled {
                        let response=ui.interact(rect,ui.id().with(button.hit),egui::Sense::click());
                        response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,&button.name));
                        if response.has_focus() || response.hovered(){ui.painter().rect_stroke(rect,8,Stroke::new(1.,theme::ACCENT),StrokeKind::Inside);}
                        if response.clicked(){hit=Some(button.hit);}
                    }
                }
            });
            if modal.should_close() || hit.is_some(){self.more_open=None;}
            if let Some(Hit::DeviceTool(tool))=hit {
                self.send(match tool {
                    Tool::Mapping=>Action::PortMapping(id),Tool::Rename=>Action::Rename(id),Tool::Remove=>Action::Remove(id),
                    Tool::Wake=>Action::Wake(id),Tool::Restart=>Action::RestartDevice(id),Tool::ShutDown=>Action::ShutDownDevice(id),
                });
            }
        }
        true
    }

    fn closed(&mut self) {
        // Closed: Queqiao goes on in the tray (as on Windows).
        self.open.store(false, Ordering::Relaxed);
    }
}
