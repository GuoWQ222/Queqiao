//! Scroll only the server rows of the Network submenu. The original commands,
//! labels and order come from the same menu as the other session controls.
use crate::PanelItem;
use queqiao_core::account::same_relay_name;
use queqiao_core::relay_monitor::{Reading, RelayMonitor};
use queqiao_core::text::{relay_place, tr};

#[derive(Clone, Debug, PartialEq)]
pub struct RelayMenu {
    pub monitor: RelayMonitor,
    /// Original command ID, untranslated server name, currently offered.
    pub nodes: Vec<(u16, String, bool)>,
    pub always: u16,
    pub auto: u16,
}

pub(crate) const WIDTH: i32 = 264;
const PAD: i32 = 8;
const HEADING: i32 = 26;
const SEPARATOR: i32 = 9;
const ITEM: i32 = 30;
const GUTTER: i32 = 12;
pub(crate) const NOTE_WIDTH: i32 = WIDTH - 52;

// The same night ink, marks and text as the rest of the session menu.
pub(crate) const INK: u32 = 0x141a3b;
pub(crate) const HOVER: u32 = 0x263169;
pub(crate) const GOLD: u32 = 0xe3b45a;
pub(crate) const TEXT: u32 = 0xeef0fa;
pub(crate) const MUTED: u32 = 0xa9b1d6;
pub(crate) const DIM: u32 = 0x666e99;
pub(crate) const DIVIDER: u32 = 0x2e3666;
const GREEN: u32 = 0x5ce6ab;
const YELLOW: u32 = 0xffd266;
const ORANGE: u32 = 0xffa35e;
const RED: u32 = 0xff797e;

fn latency_color(ms: u32) -> u32 {
    match ms {
        0..=50 => GREEN,
        51..=100 => YELLOW,
        101..=150 => ORANGE,
        _ => RED,
    }
}
fn usage_color(pct: u16) -> u32 {
    match pct {
        0..=49 => GREEN,
        50..=69 => YELLOW,
        70..=89 => ORANGE,
        _ => RED,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Always,
    Auto,
    Refresh,
    Node(usize),
    Track,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Result {
    Stay,
    Choose(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Face {
    Label,
    Heading,
    Detail,
    Metric,
    Symbol,
}
pub(crate) enum Paint {
    Box([i32; 4], i32, u32),
    Label([i32; 4], String, Face, i32, u32),
}

struct OptionRow {
    label: String,
    note: String,
    top: i32,
    height: i32,
}
impl OptionRow {
    fn new(
        items: &[PanelItem],
        id: u16,
        fallback: &'static str,
        measure: &impl Fn(&str) -> i32,
    ) -> Self {
        let (label, note) = items
            .iter()
            .find_map(|item| match item {
                PanelItem::Action {
                    id: action,
                    label,
                    detail,
                    ..
                } if *action == id => Some((label.clone(), detail.clone())),
                _ => None,
            })
            .unwrap_or_else(|| (tr(fallback).into(), String::new()));
        let height = ITEM
            + if note.is_empty() {
                0
            } else {
                measure(&note) + 6
            };
        Self {
            label,
            note,
            top: 0,
            height,
        }
    }
    fn end(&self) -> i32 {
        self.top + self.height
    }
}

pub(crate) struct Picker {
    menu: RelayMenu,
    samples: Vec<Reading>,
    preferred: Option<usize>,
    always: bool,
    connection: OptionRow,
    automatic: OptionRow,
    offset: usize,
    row: i32,
    rows: usize,
    focus: Option<Hit>,
    pressed: Option<Hit>,
    drag: Option<i32>,
}

impl Picker {
    pub fn new(
        menu: &RelayMenu,
        items: &[PanelItem],
        checked: impl Fn(u16) -> bool,
        limit: i32,
        measure: impl Fn(&str) -> i32,
    ) -> Self {
        let mut connection =
            OptionRow::new(items, menu.always, "Connect via a relay server", &measure);
        let mut automatic = OptionRow::new(items, menu.auto, "Automatic", &measure);
        let total = menu.nodes.len().max(1);
        let chrome = 2 * PAD + 2 * HEADING + SEPARATOR;
        // On small or highly scaled displays keep the actions and omit just
        // their explanatory paragraphs before reducing the available rows.
        if chrome + connection.height + automatic.height + ITEM * total.min(3) as i32 > limit {
            for row in [&mut connection, &mut automatic] {
                row.note.clear();
                row.height = ITEM;
            }
        }
        connection.top = PAD + HEADING;
        automatic.top = connection.end() + SEPARATOR + HEADING;
        let available = (limit - automatic.end() - PAD).max(1);
        let row = available.min(ITEM);
        let rows = total.min((available / row) as usize);
        let preferred = menu.nodes.iter().position(|&(id, _, _)| checked(id));
        let (_, samples) = menu.monitor.cached();
        Self {
            menu: menu.clone(),
            samples,
            preferred,
            always: checked(menu.always),
            connection,
            automatic,
            offset: 0,
            row,
            rows,
            focus: None,
            pressed: None,
            drag: None,
        }
    }

    pub fn tick(&mut self) -> bool {
        let (_, samples) = self.menu.monitor.snapshot();
        if self.samples == samples {
            return false;
        }
        self.samples = samples;
        true
    }
    fn top(&self) -> i32 {
        self.automatic.end()
    }
    fn bottom(&self) -> i32 {
        self.top() + self.rows as i32 * self.row
    }
    pub fn height(&self) -> i32 {
        self.bottom() + PAD
    }
    fn scroll_max(&self) -> usize {
        self.menu.nodes.len().saturating_sub(self.rows)
    }
    fn thumb(&self) -> (i32, i32) {
        let track = self.bottom() - self.top();
        let h = (track * self.rows as i32 / self.menu.nodes.len().max(1) as i32)
            .max(16)
            .min(track);
        (
            self.top() + (track - h) * self.offset as i32 / self.scroll_max().max(1) as i32,
            h,
        )
    }
    pub fn scroll(&mut self, amount: i32) {
        self.offset = self
            .offset
            .saturating_add_signed(amount as isize)
            .min(self.scroll_max());
        if matches!(self.focus, Some(Hit::Node(_))) {
            self.focus = None;
        }
    }
    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if !(0..WIDTH).contains(&x) {
            return None;
        }
        if (self.connection.top..self.connection.end()).contains(&y) {
            return Some(Hit::Always);
        }
        if (self.automatic.top..self.top()).contains(&y) {
            return Some(Hit::Auto);
        }
        if (self.automatic.top - HEADING..self.automatic.top).contains(&y) && x >= WIDTH - 42 {
            return Some(Hit::Refresh);
        }
        if !(self.top()..self.bottom()).contains(&y) {
            return None;
        }
        if x >= WIDTH - GUTTER && self.scroll_max() > 0 {
            return Some(Hit::Track);
        }
        let i = self.offset + ((y - self.top()) / self.row) as usize;
        self.menu
            .nodes
            .get(i)
            .filter(|node| node.2)
            .map(|_| Hit::Node(i))
    }
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub fn pointer(&mut self, x: i32, y: i32) -> bool {
        if let Some(grab) = self.drag {
            let travel = self.bottom() - self.top() - self.thumb().1;
            let pos = (y - self.top() - grab).clamp(0, travel);
            self.offset = ((pos * self.scroll_max() as i32 + travel / 2) / travel.max(1)) as usize;
            return true;
        }
        let hit = self.hit(x, y);
        let changed = hit != self.focus;
        self.focus = hit;
        changed
    }
    pub fn press(&mut self, x: i32, y: i32) {
        self.pressed = self.hit(x, y);
        if self.pressed == Some(Hit::Track) {
            self.focus = None;
            let (top, h) = self.thumb();
            self.drag = Some(if (top..top + h).contains(&y) {
                y - top
            } else {
                h / 2
            });
        }
        self.pointer(x, y);
    }
    pub fn release(&mut self, x: i32, y: i32) -> Result {
        self.drag = None;
        let hit = self.hit(x, y);
        if self.pressed.take() == hit {
            self.activate(hit)
        } else {
            Result::Stay
        }
    }
    pub fn step(&mut self, down: bool) {
        let mut sequence = vec![Hit::Always, Hit::Auto];
        sequence.extend(
            self.menu
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| node.2)
                .map(|(i, _)| Hit::Node(i)),
        );
        let n = sequence.len();
        let current = self
            .focus
            .and_then(|f| sequence.iter().position(|x| *x == f));
        let next = if down {
            current.map_or(0, |i| (i + 1) % n)
        } else {
            (current.unwrap_or(0) + n - 1) % n
        };
        self.focus = Some(sequence[next]);
        if let Hit::Node(i) = sequence[next] {
            self.offset = self.offset.min(i).max((i + 1).saturating_sub(self.rows));
        }
    }
    pub fn enter(&mut self) -> Result {
        self.activate(self.focus)
    }
    fn activate(&self, hit: Option<Hit>) -> Result {
        match hit {
            Some(Hit::Always) => Result::Choose(self.menu.always),
            Some(Hit::Auto) => Result::Choose(self.menu.auto),
            Some(Hit::Node(i)) if self.menu.nodes[i].2 => Result::Choose(self.menu.nodes[i].0),
            Some(Hit::Refresh) => {
                self.menu.monitor.refresh();
                Result::Stay
            }
            _ => Result::Stay,
        }
    }
    pub fn paint(&self, mut draw: impl FnMut(Paint)) {
        use Paint::{Box as B, Label as L};
        let on = |hit| self.focus == Some(hit);
        let heading = |y, caption: &str| {
            L(
                [16, y + 3, WIDTH - 60, HEADING - 3],
                caption.into(),
                Face::Heading,
                -1,
                MUTED,
            )
        };
        let dot = |y| B([18, y + ITEM / 2 - 3, 7, 7], 4, GOLD);
        draw(B([0, 0, WIDTH, self.height()], 0, INK));
        draw(heading(PAD, tr("Connection")));
        draw(B(
            [14, self.connection.end() + SEPARATOR / 2, WIDTH - 28, 1],
            0,
            DIVIDER,
        ));
        let title = self.automatic.top - HEADING;
        draw(heading(title, tr("Relay server")));
        draw(L(
            [WIDTH - 40, title, 36, HEADING],
            "↻".into(),
            Face::Symbol,
            0,
            if on(Hit::Refresh) { GOLD } else { MUTED },
        ));
        for (row, hit) in [
            (&self.connection, Hit::Always),
            (&self.automatic, Hit::Auto),
        ] {
            if on(hit) {
                draw(B([6, row.top + 1, WIDTH - 12, row.height - 2], 6, HOVER));
            }
            match hit {
                Hit::Always => {
                    let x = WIDTH - 48;
                    let y = row.top + (ITEM - 18) / 2;
                    draw(B(
                        [x, y, 34, 18],
                        9,
                        if self.always { GOLD } else { 0x515e86 },
                    ));
                    draw(B(
                        [x + if self.always { 18 } else { 2 }, y + 2, 14, 14],
                        7,
                        if self.always { INK } else { TEXT },
                    ));
                }
                Hit::Auto if self.preferred.is_none() => draw(dot(row.top)),
                _ => {}
            }
            let (left, width) = if hit == Hit::Always {
                (16, WIDTH - 72)
            } else {
                (38, NOTE_WIDTH)
            };
            draw(L(
                [left, row.top, width, ITEM],
                row.label.clone(),
                Face::Label,
                -1,
                TEXT,
            ));
            if !row.note.is_empty() {
                draw(L(
                    [left, row.top + ITEM - 4, NOTE_WIDTH, row.height - ITEM + 4],
                    row.note.clone(),
                    Face::Detail,
                    -1,
                    MUTED,
                ));
            }
        }
        if self.menu.nodes.is_empty() {
            draw(L(
                [38, self.top(), NOTE_WIDTH, self.row],
                tr("No relay server to choose from").into(),
                Face::Label,
                -1,
                DIM,
            ));
        }
        for (j, (_, name, available)) in self
            .menu
            .nodes
            .iter()
            .skip(self.offset)
            .take(self.rows)
            .enumerate()
        {
            let i = self.offset + j;
            let y = self.top() + j as i32 * self.row;
            if on(Hit::Node(i)) {
                draw(B([6, y + 1, WIDTH - 17, self.row - 2], 6, HOVER));
            }
            if self.preferred == Some(i) {
                draw(dot(y));
            }
            let sample = self
                .samples
                .iter()
                .find(|r| *available && same_relay_name(&r.name, name));
            let (ms, delay) = sample.and_then(|r| r.ms).map_or_else(
                || ("—".into(), MUTED),
                |ms| (format!("{ms}ms"), latency_color(ms)),
            );
            let (pct, usage) = sample.and_then(|r| r.load).map_or_else(
                || ("—".into(), MUTED),
                |pct| (format!("{pct}%"), usage_color(pct)),
            );
            draw(L(
                [38, y, 99, self.row],
                relay_place(name),
                Face::Label,
                -1,
                if *available { TEXT } else { DIM },
            ));
            draw(L([139, y, 56, self.row], ms, Face::Metric, 1, delay));
            draw(L([199, y, 47, self.row], pct, Face::Metric, 1, usage));
        }
        if self.scroll_max() > 0 {
            let (top, len) = self.thumb();
            draw(B(
                [WIDTH - 8, self.top(), 3, self.bottom() - self.top()],
                2,
                DIVIDER,
            ));
            draw(B(
                [WIDTH - 8, top, 3, len],
                2,
                if self.dragging() || on(Hit::Track) {
                    GOLD
                } else {
                    DIM
                },
            ));
        }
    }
}

#[cfg(test)]
pub(crate) fn test_menu() -> RelayMenu {
    use queqiao_core::account::{NamedRelay, RelayRtt};
    let monitor = RelayMonitor::default();
    monitor.set_path(Some(String::new()));
    let mut names = vec![];
    let mut rtts = vec![];
    let mut usage = vec![];
    let mut nodes = vec![];
    for (i, name) in [
        "beijing",
        "beijing-2",
        "beijing-3",
        "beijing-4",
        "shanghai",
        "shanghai-2",
        "guangzhou",
        "guangzhou-2",
        "guangzhou-3",
        "chengdu",
        "chengdu-2",
        "hangzhou",
        "wuhan",
        "wuhan-2",
        "heyuan",
        "wulanchabu",
        "hong-kong",
        "hong-kong-2",
        "hong-kong-3",
        "los-angeles-1",
        "los-angeles-2",
    ]
    .iter()
    .enumerate()
    {
        let address = format!("127.0.0.1:{}", 3478 + i);
        names.push(NamedRelay {
            name: name.to_string(),
            address: address.clone(),
            tcp: false,
        });
        nodes.push((200 + 16 * i as u16, name.to_string(), true));
        let (ms, pct) = match i {
            1 => (18, 24),
            4 => (26, 38),
            8 => (35, 63),
            15 => (41, 0),
            18 => (153, 24),
            19 => (189, 74),
            20 => (216, 100),
            _ => (70 + i as u32, 88),
        };
        rtts.push(RelayRtt {
            relay: address.clone(),
            ms,
            penalty_ms: 0,
        });
        usage.push((address, pct));
    }
    monitor.publish(&names, &rtts, &usage);
    RelayMenu {
        monitor,
        nodes,
        always: 10,
        auto: 20,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picker(limit: i32) -> Picker {
        let items = [
            PanelItem::check(10, tr("Connect via a relay server")).detail(tr(
                "Prefer direct, relay if needed.\nChanges reconnect this session.",
            )),
            PanelItem::radio(20, tr("Automatic"))
                .detail(tr("Pick a relay near both devices\nwith enough bandwidth.")),
        ];
        Picker::new(&test_menu(), &items, |_| false, limit, |_| 32)
    }
    #[test]
    fn full_menu_scrolls_in_original_order_and_keeps_options_fixed() {
        for (h, scale) in [
            (728, 1.),
            (720, 1.5),
            (1000, 1.25),
            (672, 2.),
            (1360, 1.75),
            (2160, 1.),
        ] {
            let limit = (h as f64 * 0.6 / scale).floor() as i32;
            let mut p = picker(limit);
            assert!(p.height() <= limit);
            assert!(p.rows >= 2);
            assert_eq!(p.hit(40, p.top() + 4), Some(Hit::Node(0)));
            let auto_y = p.automatic.top + 5;
            p.scroll(100);
            assert_eq!(p.hit(40, p.connection.top + 2), Some(Hit::Always));
            assert_eq!(p.hit(40, auto_y), Some(Hit::Auto));
            p.press(40, p.bottom() - 3);
            assert_eq!(p.release(40, p.bottom() - 3), Result::Choose(520));
            if p.scroll_max() > 0 {
                p.press(WIDTH - 6, p.thumb().0 + 1);
                p.pointer(WIDTH - 6, 0);
                p.release(WIDTH - 6, 0);
                assert_eq!(p.offset, 0);
                p.step(true);
                assert_eq!(p.enter(), Result::Choose(10));
            }
            p.focus = Some(Hit::Auto);
            for i in 0..21 {
                p.step(true);
                assert_eq!(p.enter(), Result::Choose(200 + i * 16));
                assert!((p.offset..p.offset + p.rows).contains(&(i as usize)));
            }
        }
    }
    #[test]
    fn two_metrics_are_independent_numeric_and_fit_even_on_the_last_row() {
        let mut p = picker(440);
        p.scroll(100);
        let mut labels = vec![];
        p.paint(|op| match op {
            Paint::Label([x, y, w, h], s, face, _, c) => {
                assert!(x >= 0 && y >= 0 && x + w <= WIDTH && y + h <= p.height());
                if face == Face::Metric {
                    labels.push((s, c));
                }
            }
            Paint::Box(_, _, _) => {}
        });
        assert_eq!(labels.len(), p.rows * 2);
        assert!(
            labels
                .windows(2)
                .any(|s| s == [("153ms".into(), RED), ("24%".into(), GREEN)])
        );
        assert_eq!(labels.last(), Some(&("100%".into(), RED)));
        assert_eq!(
            [50, 51, 100, 101, 150, 151].map(latency_color),
            [GREEN, YELLOW, YELLOW, ORANGE, ORANGE, RED]
        );
        assert_eq!(
            [49, 50, 69, 70, 89, 90].map(usage_color),
            [GREEN, YELLOW, YELLOW, ORANGE, ORANGE, RED]
        );
    }
    #[test]
    fn switch_and_label_use_the_same_command_on_or_off() {
        for enabled in [false, true] {
            let mut p = Picker::new(&test_menu(), &[], |id| id == 10 && enabled, 432, |_| 0);
            let y = p.connection.top + ITEM / 2;
            for x in [24, WIDTH - 28] {
                p.press(x, y);
                assert_eq!(p.release(x, y), Result::Choose(10));
            }
            let mut knob = None;
            p.paint(|op| {
                if let Paint::Box([x, _, 14, 14], _, _) = op {
                    knob = Some(x)
                }
            });
            assert_eq!(knob, Some(WIDTH - 48 + if enabled { 18 } else { 2 }));
        }
    }
    #[test]
    fn unavailable_is_not_idle_or_selectable() {
        let mut p = picker(440);
        p.menu.nodes[0].2 = false;
        assert_eq!(p.hit(50, p.top() + 3), None);
        p.menu.monitor.publish(&[], &[], &[]);
        assert!(p.tick());
        let mut count = 0;
        p.paint(|op| {
            if let Paint::Label(_, s, Face::Metric, _, color) = op {
                assert_eq!(s, "—");
                assert_eq!(color, MUTED);
                count += 1;
            }
        });
        assert_eq!(count, p.rows * 2);
    }
}
