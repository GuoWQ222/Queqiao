//! Shared C1 layout. Coordinates are device-independent pixels; the system adapters supply
//! text rendering, editable fields and focusable buttons.
use queqiao_core::text::tr;

#[derive(Clone, Default, Debug)]
pub struct MappingDraft {
    pub name: String,
    pub local: String,
    pub host: String,
    pub port: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct MappingRow {
    pub id: u32,
    pub name: String,
    pub local: u16,
    pub host: String,
    pub port: u16,
    pub connections: usize,
    pub error: Option<String>,
}

pub enum MappingAction {
    Add(MappingDraft),
    Remove(u32),
    Close,
    StopAll,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Grid,
    Add,
    Detail(u32),
    Confirm,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum Hit {
    Close,
    Cancel,
    Add,
    Rule(u32),
    Submit,
    Remove(u32),
    Previous,
    Next,
    Background,
    Stop,
    DeviceTool(crate::device_tools::Tool),
}

pub(crate) struct State {
    pub device: String,
    pub ready: bool,
    pub rows: Vec<MappingRow>,
    pub pane: Pane,
    pub page: usize,
    pub draft: MappingDraft,
    pub error: String,
    pub pending: bool,
}

impl State {
    pub fn new(device: &str) -> Self {
        Self {
            device: device.into(),
            ready: false,
            rows: Vec::new(),
            pane: Pane::Grid,
            page: 0,
            draft: MappingDraft::default(),
            error: String::new(),
            pending: false,
        }
    }

    pub fn set_rows(&mut self, rows: Vec<MappingRow>) {
        self.rows = rows;
        self.page = self.page.min(self.rows.len() / 6);
        if matches!(self.pane, Pane::Detail(id) if !self.rows.iter().any(|r| r.id == id)) {
            self.pane = Pane::Grid;
        }
    }

    pub fn navigate(&mut self, hit: Hit) -> Option<MappingAction> {
        match (self.pane, hit) {
            (Pane::Grid, Hit::Close) if self.rows.is_empty() => return Some(MappingAction::Close),
            (Pane::Grid, Hit::Close) => self.pane = Pane::Confirm,
            (Pane::Confirm, Hit::Background) => return Some(MappingAction::Close),
            (Pane::Confirm, Hit::Stop) => return Some(MappingAction::StopAll),
            (_, Hit::Cancel | Hit::Close) if !self.pending => self.pane = Pane::Grid,
            (Pane::Grid, Hit::Previous) => self.page = self.page.saturating_sub(1),
            (Pane::Grid, Hit::Next) => self.page = (self.page + 1).min(self.rows.len() / 6),
            (Pane::Grid, Hit::Add) if self.ready => {
                self.draft = MappingDraft {
                    local: "0".into(),
                    host: "127.0.0.1".into(),
                    ..Default::default()
                };
                self.error.clear();
                self.pane = Pane::Add;
            }
            (Pane::Add, Hit::Submit) if self.ready && !self.pending => {
                self.pending = true;
                return Some(MappingAction::Add(self.draft.clone()));
            }
            (Pane::Grid, Hit::Rule(id)) if self.rows.iter().any(|r| r.id == id) => {
                self.pane = Pane::Detail(id)
            }
            (Pane::Detail(id), Hit::Remove(chosen)) if id == chosen => {
                self.pane = Pane::Grid;
                return Some(MappingAction::Remove(id));
            }
            _ => {}
        }
        None
    }

    pub fn submitted(&mut self, result: Result<(), String>) {
        self.pending = false;
        match result {
            Ok(()) => {
                self.page = self.rows.len() / 6;
                self.pane = Pane::Grid;
            }
            Err(error) => self.error = error,
        }
    }
}

pub(crate) const WIDTH: i32 = 696;
pub(crate) const HEIGHT: i32 = 520;
pub(crate) const NAVY: u32 = 0x192342;
pub(crate) const PAPER: u32 = 0xFAF6F1;
pub(crate) const INK: u32 = 0x192341;
pub(crate) const GOLD: u32 = 0xD7A443;
pub(crate) const CARD: u32 = 0xFFFCF8;
pub(crate) const EDGE: u32 = 0xDFD7CC;
const MUTED: u32 = 0x63697A;
const RED: u32 = 0xAC3F3A;
const GREEN: u32 = 0x298557;
pub(crate) type Area = [i32; 4];
pub(crate) enum Shape {
    Box(Area, i32, u32, u32),
    Text(Area, String, i32, u32, bool, bool),
    RuleTitle(Area, String, u32, u32),
    Line(Vec<(i32, i32)>, u32, i32),
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Button {
    pub hit: Hit,
    pub area: Area,
    pub name: String,
    pub enabled: bool,
}

#[derive(Default)]
pub(crate) struct Scene {
    pub shapes: Vec<Shape>,
    pub buttons: Vec<Button>,
    pub fields: Vec<Area>,
}
impl Scene {
    pub(crate) fn box_at(&mut self, area: Area, radius: i32, color: u32, edge: u32) {
        self.shapes.push(Shape::Box(area, radius, color, edge));
    }
    pub(crate) fn text(
        &mut self,
        area: Area,
        text: impl Into<String>,
        size: i32,
        color: u32,
        bold: bool,
        centered: bool,
    ) {
        self.shapes
            .push(Shape::Text(area, text.into(), size, color, bold, centered));
    }
    pub(crate) fn line(&mut self, pts: &[(i32, i32)], color: u32, width: i32) {
        self.shapes.push(Shape::Line(pts.to_vec(), color, width));
    }
    pub(crate) fn hit(&mut self, hit: Hit, area: Area, name: &str, enabled: bool) {
        self.buttons.push(Button {
            hit,
            area,
            name: name.into(),
            enabled,
        });
    }
    fn button(&mut self, hit: Hit, area: Area, name: &str, color: u32, ink: u32, enabled: bool) {
        self.box_at(area, 7, color, if color == GOLD { GOLD } else { EDGE });
        self.text(
            area,
            name,
            14,
            if enabled { ink } else { MUTED },
            true,
            true,
        );
        self.hit(hit, area, name, enabled);
    }
    pub(crate) fn header(&mut self, [x, y, w, h]: Area, title: &str, main: Option<(&str, &str, bool)>) {
        self.box_at([x, y, w, h], 0, NAVY, NAVY);
        let ridges: &[(&[(i32, i32)], u32)] = &[
            (
                &[
                    (0, 35),
                    (14, 34),
                    (35, 30),
                    (48, 25),
                    (61, 23),
                    (75, 17),
                    (83, 15),
                    (90, 16),
                    (106, 23),
                    (126, 26),
                    (149, 32),
                ],
                0x92733E,
            ),
            (
                &[
                    (48, 35),
                    (64, 32),
                    (84, 25),
                    (100, 18),
                    (114, 13),
                    (122, 9),
                    (129, 3),
                    (136, 0),
                    (143, 1),
                    (153, 8),
                    (165, 12),
                    (175, 19),
                    (189, 24),
                    (205, 27),
                ],
                0xCEA145,
            ),
            (
                &[
                    (68, 35),
                    (88, 30),
                    (107, 21),
                    (121, 16),
                    (134, 8),
                    (140, 7),
                    (150, 13),
                    (164, 20),
                    (183, 25),
                ],
                0x4E5973,
            ),
        ];
        for &(ridge, color) in ridges {
            let points: Vec<_> = ridge
                .iter()
                .map(|(dx, py)| (x + w - 243 + dx, y + h - 39 + py))
                .collect();
            self.line(&points, color, 1);
        }
        self.box_at([x, y + h - 2, w, 2], 0, GOLD, GOLD);
        self.text(
            [x + 20, y, if main.is_some() { 155 } else { w - 80 }, h - 2],
            title,
            if main.is_some() { 23 } else { 19 },
            0xFFFFFF,
            true,
            false,
        );
        if let Some((name, label, online)) = main {
            self.line(&[(x + 174, y + 16), (x + 174, y + h - 16)], 0x68728D, 1);
            self.text(
                [x + 188, y, 142, h - 2],
                name,
                17,
                0xFFFFFF,
                false,
                false,
            );
            self.box_at([x + 338, y + (h - 26) / 2, 102, 26], 13, 0x26384B, 0x435468);
            self.box_at(
                [x + 347, y + h / 2 - 4, 8, 8],
                4,
                if online { 0x62C989 } else { MUTED },
                if online { 0x62C989 } else { MUTED },
            );
            self.text([x + 359, y, 76, h], label, 12, 0xF1F7F3, false, true);
        }
        let close = [x + w - 38, y + 5, 32, h - 12];
        self.text(close, "×", 23, 0xFAF6F1, false, true);
        self.hit(Hit::Close, close, tr("Close"), true);
    }
    fn service_icon(&mut self, x: i32, y: i32, port: u16) {
        let first = self.shapes.len();
        let stroke = |s: &mut Self, pts: &[(i32, i32)], c: u32| {
            let pts: Vec<_> = pts.iter().map(|(dx, dy)| (x + dx, y + dy)).collect();
            s.line(&pts, c, 2);
        };
        match port {
            22 | 80 | 8000 | 8080 | 3000 => {
                self.box_at([x, y + 2, 46, 34], 5, CARD, INK);
                stroke(self, &[(0, 11), (45, 11)], INK);
                for dx in [5, 10, 15] {
                    self.box_at([x + dx, y + 6, 3, 3], 1, GOLD, GOLD);
                }
                if port == 22 {
                    stroke(self, &[(10, 17), (16, 22), (10, 27)], GOLD);
                    stroke(self, &[(21, 27), (29, 27)], GOLD);
                } else {
                    self.box_at([x + 14, y + 14, 19, 19], 10, CARD, GOLD);
                    stroke(self, &[(15, 23), (31, 23)], GOLD);
                    stroke(
                        self,
                        &[
                            (23, 15),
                            (20, 19),
                            (20, 27),
                            (23, 32),
                            (26, 27),
                            (26, 19),
                            (23, 15),
                        ],
                        GOLD,
                    );
                }
            }
            3306 | 5432 | 6379 | 27017 => {
                self.box_at([x + 7, y + 6, 32, 26], 6, CARD, INK);
                self.box_at([x + 7, y + 2, 32, 11], 6, CARD, INK);
                stroke(self, &[(8, 17), (14, 20), (31, 20), (38, 17)], GOLD);
                stroke(self, &[(8, 24), (14, 27), (31, 27), (38, 24)], GOLD);
            }
            21 | 139 | 445 | 2049 => {
                stroke(
                    self,
                    &[
                        (1, 32),
                        (1, 6),
                        (16, 6),
                        (21, 11),
                        (44, 11),
                        (44, 32),
                        (1, 32),
                    ],
                    INK,
                );
                stroke(self, &[(29, 21), (36, 21)], GOLD);
            }
            _ => {
                self.box_at([x + 1, y + 2, 44, 26], 4, CARD, INK);
                stroke(self, &[(22, 29), (22, 34)], INK);
                stroke(self, &[(13, 35), (32, 35)], INK);
                stroke(
                    self,
                    &[(13, 15), (19, 15), (22, 10), (25, 19), (28, 15), (32, 15)],
                    GOLD,
                );
            }
        }
        // Enlarge the service glyph uniformly, keeping the two-colour stroke legible at 100% DPI.
        let zoom = |v: i32| (v * 3 + 1) / 2;
        for shape in &mut self.shapes[first..] {
            match shape {
                Shape::Box([left, top, w, h], radius, _, _) => {
                    *left = x + zoom(*left - x);
                    *top = y + zoom(*top - y);
                    *w = zoom(*w);
                    *h = zoom(*h);
                    *radius = zoom(*radius);
                }
                Shape::Line(points, _, width) => {
                    for (left, top) in points {
                        *left = x + zoom(*left - x);
                        *top = y + zoom(*top - y);
                    }
                    *width = zoom(*width);
                }
                _ => {}
            }
        }
    }
    fn tile(&mut self, [x, y, w, h]: Area, row: Option<&MappingRow>, ready: bool) {
        self.box_at([x, y + 2, w, h], 11, 0xEEE8E1, 0xEEE8E1);
        self.box_at([x, y, w, h], 11, CARD, EDGE);
        if let Some(row) = row {
            self.service_icon(x + w / 2 - 34, y + 31, row.port);
            let signal = if row.error.is_some() { RED } else { GREEN };
            self.shapes.push(Shape::RuleTitle(
                [x + 10, y + 99, w - 20, 32],
                row.name.clone(),
                INK,
                signal,
            ));
            self.box_at([x + 15, y + 146, w - 30, 30], 7, 0xF0ECE7, 0xF0ECE7);
            self.text(
                [x + 15, y + 146, w - 30, 30],
                format!("{}  →  {}", row.local, row.port),
                17,
                INK,
                false,
                true,
            );
            self.hit(
                Hit::Rule(row.id),
                [x, y, w, h],
                &format!("{} · {} → {}", row.name, row.local, row.port),
                true,
            );
        } else {
            let c = if ready { GOLD } else { MUTED };
            self.line(&[(x + w / 2 - 21, y + 73), (x + w / 2 + 21, y + 73)], c, 5);
            self.line(&[(x + w / 2, y + 52), (x + w / 2, y + 94)], c, 5);
            self.text(
                [x + 5, y + 117, w - 10, 32],
                tr("Add rule"),
                20,
                if ready { INK } else { MUTED },
                true,
                true,
            );
            self.hit(Hit::Add, [x, y, w, h], tr("Add rule"), ready);
        }
    }
    fn grid(&mut self, state: &State) {
        self.box_at([0, 0, WIDTH, HEIGHT], 0, PAPER, PAPER);
        self.header([0, 0, WIDTH, 65], tr("Port mapping"), Some((&state.device, if state.ready {tr("Connected")} else {tr("Connecting…")}, state.ready)));
        if state.rows.is_empty() {
            self.text(
                [32, 121, WIDTH - 64, 31],
                tr("No mapping rules yet"),
                16,
                MUTED,
                false,
                true,
            );
            self.tile([242, 177, 212, 193], None, state.ready);
        } else {
            for index in state.page * 6..(state.rows.len() + 1).min((state.page + 1) * 6) {
                let i = (index % 6) as i32;
                self.tile(
                    [20 + (i % 3) * 222, 88 + (i / 3) * 203, 212, 192],
                    state.rows.get(index),
                    state.ready,
                );
            }
        }
        let pages = state.rows.len() / 6 + 1;
        self.text(
            [21, 489, 390, 24],
            if state.ready {
                "TCP · 127.0.0.1"
            } else {
                tr("Waiting for the device to connect…")
            },
            12,
            MUTED,
            false,
            false,
        );
        if pages > 1 {
            self.button(
                Hit::Previous,
                [544, 487, 32, 28],
                "‹",
                CARD,
                INK,
                state.page > 0,
            );
            self.text(
                [577, 487, 63, 28],
                format!("{} / {}", state.page + 1, pages),
                13,
                INK,
                false,
                true,
            );
            self.button(
                Hit::Next,
                [641, 487, 32, 28],
                "›",
                CARD,
                INK,
                state.page + 1 < pages,
            );
        }
    }
    fn modal(&mut self, area: Area, title: &str) {
        // Flatten the disabled backdrop before painting the live dialog.
        let dim = |rgb: &mut u32| {
            let mix =
                |shift: u32| (((*rgb >> shift) & 255) * 45 + ((NAVY >> shift) & 255) * 55) / 100;
            *rgb = (mix(16) << 16) | (mix(8) << 8) | mix(0);
        };
        for shape in &mut self.shapes {
            match shape {
                Shape::Box(_, _, c, b) => {
                    dim(c);
                    dim(b)
                }
                Shape::Text(_, _, _, c, _, _) | Shape::Line(_, c, _) => dim(c),
                Shape::RuleTitle(_, _, ink, signal) => {
                    dim(ink);
                    dim(signal);
                }
            }
        }
        self.buttons.clear();
        let [x, y, w, h] = area;
        self.box_at([x - 1, y + 4, w + 2, h], 9, 0x555969, 0x555969);
        self.box_at(area, 8, PAPER, EDGE);
        self.header([x, y, w, 45], title, None);
    }
    pub fn layout(state: &State) -> Scene {
        let mut s = Scene::default();
        s.grid(state);
        match state.pane {
            Pane::Grid => {}
            Pane::Add => {
                s.modal([125, 86, 446, 346], tr("Add mapping rule"));
                for (i, key) in [
                    "Name",
                    "Local port (0 = auto)",
                    "Target address",
                    "Target port",
                ]
                .iter()
                .enumerate()
                {
                    let y = 145 + i as i32 * 44;
                    s.text([145, y, 162, 31], tr(key), 14, INK, false, false);
                    s.box_at([316, y, 232, 31], 5, 0xFFFFFF, EDGE);
                    s.fields.push([316, y, 232, 31]);
                }
                s.text([145, 320, 402, 39], &state.error, 13, RED, false, false);
                s.button(
                    Hit::Cancel,
                    [147, 377, 123, 36],
                    tr("Cancel"),
                    CARD,
                    INK,
                    !state.pending,
                );
                s.button(
                    Hit::Submit,
                    [375, 377, 172, 36],
                    tr("Add and enable"),
                    GOLD,
                    INK,
                    state.ready && !state.pending,
                );
            }
            Pane::Detail(id) => {
                if let Some(row) = state.rows.iter().find(|r| r.id == id) {
                    s.modal([117, 106, 462, 306], &row.name);
                    let target = if row.host.contains(':') {
                        format!("[{}]:{}", row.host, row.port)
                    } else {
                        format!("{}:{}", row.host, row.port)
                    };
                    for (i, (label, value)) in [
                        (tr("Local endpoint"), format!("127.0.0.1:{}", row.local)),
                        (tr("Target address"), target),
                        (tr("Open connections"), row.connections.to_string()),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let y = 168 + i as i32 * 36;
                        s.text([139, y, 135, 30], label, 14, MUTED, false, false);
                        s.text([279, y, 276, 30], value, 16, INK, true, false);
                    }
                    s.text(
                        [139, 281, 418, 51],
                        row.error.as_deref().unwrap_or(tr("Listening")),
                        14,
                        if row.error.is_some() { RED } else { GREEN },
                        false,
                        false,
                    );
                    s.button(
                        Hit::Remove(id),
                        [138, 355, 162, 36],
                        tr("Remove rule"),
                        CARD,
                        RED,
                        true,
                    );
                    s.button(
                        Hit::Cancel,
                        [439, 355, 117, 36],
                        tr("Close"),
                        GOLD,
                        INK,
                        true,
                    );
                }
            }
            Pane::Confirm => {
                s.modal([123, 165, 450, 187], tr("Close mapping window?"));
                s.text([145,222,406,60],tr("Running in the background keeps current connections open. Stopping all mappings disconnects them and removes this session’s rules."),15,INK,false,false);
                s.button(
                    Hit::Cancel,
                    [141, 300, 99, 33],
                    tr("Cancel"),
                    CARD,
                    INK,
                    true,
                );
                s.button(
                    Hit::Stop,
                    [249, 300, 150, 33],
                    tr("Stop all mappings"),
                    CARD,
                    RED,
                    true,
                );
                s.button(
                    Hit::Background,
                    [408, 300, 147, 33],
                    tr("Run in background"),
                    GOLD,
                    INK,
                    true,
                );
            }
        }
        s
    }
}
