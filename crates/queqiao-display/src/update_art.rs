//! The update window's picture and words (the user, 2026-12-05: a design picture of their own, "This is absolutely
//! better for update page"), the same on Windows (GDI: update_window.rs) and on Linux and macOS (egui:
//! desktop/update.rs). Queqiao is the magpie bridge of the old story: once a year the magpies make a bridge over the
//! Milky Way, and the herd boy (Altair, 牛郎星) and the weaver girl (Vega, 织女星) meet on it.
//!
//! Above, a night sky: the two stars at either end of an arch where six magpies fly; the ones the download has reached
//! are black and white with gold streamers, a sparkling gold trail behind them, the rest faint outlines on a dotted
//! line; in the middle how far it is, what is happening and the versions. Below, a light panel: the download's
//! figures, what is new, a line on when it installs and the buttons.
//!
//! [`layout`] places everything (96-DPI units, a `WIDTH` x `HEIGHT` area, measuring words with the system's own
//! fonts), [`picture`] paints all but the words (tiny-skia: smooth edges, gradients and glows, the same on every
//! system), and each system writes the words on it with its own text. Colours are 0xRRGGBB.

use queqiao_core::text::{tr, trf};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, Transform,
};

/// The window's inside at 96 DPI, and the sky's height at its top.
pub const WIDTH: i32 = 600;
pub const HEIGHT: i32 = 420;
const HERO: f32 = 180.0;

/// The title bar (Windows 11 colours it).
#[cfg_attr(not(windows), allow(dead_code))]
pub const TITLE_BAR: u32 = 0x14_1938;
/// The sky, top to bottom.
const SKY_TOP: u32 = 0x16_1B4E;
const SKY_BOTTOM: u32 = 0x25_2A73;
/// Gold (the trail, a lit magpie's streamers), its sparkles; the magpies not reached yet.
const GOLD: u32 = 0xF6_C454;
const SPARK: u32 = 0xFF_E6A3;
const DIM: u32 = 0x90_96E0;
/// A lit magpie's black and white.
const INK_BIRD: u32 = 0x11_142B;
const WING: u32 = 0xFF_FFFF;
const FAR_WING: u32 = 0xD8_DBEA;
const BEAK: u32 = 0x3A_3D52;
/// Altair (gold) and Vega (blue-white).
const ALTAIR: u32 = 0xFF_D77A;
const VEGA: u32 = 0xDC_E6FF;
/// Words on the sky: the large ones, the stars' names, the versions' pill.
const ON_SKY: u32 = 0xFF_FFFF;
const STAR_NAME: u32 = 0xE4_E6F6;
const PILL_TEXT: u32 = 0xE9_EBFA;
/// The panel, its words, the quieter words, its icons, its rules, the notes' bullets.
const PANEL: u32 = 0xFF_FFFF;
const INK: u32 = 0x1D_2233;
const MUTED: u32 = 0x5B_6177;
const ICON: u32 = 0x2E_3450;
const RULE: u32 = 0xE7_E9F0;
const BULLET: u32 = 0xF0_B445;
/// The gold button, pressed; its words. The other button's outline. An error.
const BUTTON: u32 = 0xF0_B447;
const BUTTON_PRESSED: u32 = 0xD9_9C2F;
const ON_BUTTON: u32 = 0x1D_1A12;
const OUTLINE: u32 = 0xC9_CCD8;
const ERROR: u32 = 0xD6_4545;

/// Altair, Vega, and the arch between them (a quadratic curve through this control point).
const ALTAIR_AT: (f32, f32) = (70.0, 104.0);
const VEGA_AT: (f32, f32) = (530.0, 104.0);
const ARCH_CONTROL: (f32, f32) = (300.0, -30.0);
/// Where on the arch the six magpies fly (0 at Altair, 1 at Vega).
const MAGPIES: [f32; 6] = [0.13, 0.28, 0.44, 0.60, 0.75, 0.88];
/// The buttons' line, height, and the right edge they end at.
const BUTTONS_Y: f32 = 370.0;
const BUTTON_HEIGHT: f32 = 32.0;
const RIGHT: f32 = 576.0;

/// Where an update the person asked for is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateStage {
    Checking,
    /// A later version found: offered, nothing downloaded until the person chooses "Download and install".
    Available,
    Downloading,
    Verifying,
    Installing,
    UpToDate,
    /// The later version was tried here and put back.
    Skipped,
    Failed,
}

/// What the update window shows.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateView {
    pub stage: UpdateStage,
    /// This version.
    pub current: String,
    /// The later version (once found).
    pub version: String,
    pub notes: String,
    /// Bytes downloaded, of the installer's size; bytes a second.
    pub done: u64,
    pub total: u64,
    pub speed: f64,
    /// Why it failed.
    pub error: String,
}

impl UpdateView {
    /// A look starting from `current`.
    pub fn checking(current: &str) -> UpdateView {
        UpdateView {
            stage: UpdateStage::Checking,
            current: current.to_string(),
            version: String::new(),
            notes: String::new(),
            done: 0,
            total: 0,
            speed: 0.0,
            error: String::new(),
        }
    }

    /// Whether the picture moves (the window redraws itself now and then).
    pub fn animated(&self) -> bool {
        !matches!(self.stage, UpdateStage::Skipped | UpdateStage::Failed)
    }

    /// How much of the arch is gold.
    fn fraction(&self) -> f32 {
        match self.stage {
            UpdateStage::Downloading if self.total > 0 => {
                (self.done as f64 / self.total as f64).clamp(0.0, 1.0) as f32
            }
            UpdateStage::Checking
            | UpdateStage::Available
            | UpdateStage::Downloading
            | UpdateStage::Skipped
            | UpdateStage::Failed => 0.0,
            UpdateStage::Verifying | UpdateStage::Installing | UpdateStage::UpToDate => 1.0,
        }
    }
}

/// Tests: the window in each of its stages, with made-up figures, and the name of each picture.
pub fn samples() -> Vec<(&'static str, UpdateView)> {
    let base = UpdateView::checking("0.1.0");
    let total = 31_457_280;
    let found = UpdateView {
        version: "0.2.0".into(),
        notes: "Smoother pictures at high frame rates\nAndroid updates itself\nA new update window"
            .into(),
        total,
        ..base.clone()
    };
    vec![
        ("update_checking", base.clone()),
        (
            "update_available",
            UpdateView {
                stage: UpdateStage::Available,
                ..found.clone()
            },
        ),
        (
            "update_downloading",
            UpdateView {
                stage: UpdateStage::Downloading,
                done: total * 68 / 100,
                speed: 4.0 * 1024.0 * 1024.0,
                ..found.clone()
            },
        ),
        (
            "update_verifying",
            UpdateView {
                stage: UpdateStage::Verifying,
                done: total,
                ..found.clone()
            },
        ),
        (
            "update_installing",
            UpdateView {
                stage: UpdateStage::Installing,
                done: total,
                ..found
            },
        ),
        (
            "update_latest",
            UpdateView {
                stage: UpdateStage::UpToDate,
                ..base.clone()
            },
        ),
        (
            "update_skipped",
            UpdateView {
                stage: UpdateStage::Skipped,
                version: "0.2.0".into(),
                ..base.clone()
            },
        ),
        (
            "update_failed",
            UpdateView {
                stage: UpdateStage::Failed,
                error: "The update feed could not be reached: the connection timed out.".into(),
                ..base
            },
        ),
    ]
}

/// What a button of the window does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateAction {
    /// The window goes; the update goes on by itself.
    Hide,
    Close,
    Retry,
    /// "Download and install": the version offered (the window stays and shows it coming).
    Install,
}

impl UpdateAction {
    pub fn label(self, stage: UpdateStage) -> &'static str {
        match (self, stage) {
            (UpdateAction::Hide, UpdateStage::Downloading) => tr("Download in background"),
            (UpdateAction::Hide, _) => tr("Continue in background"),
            (UpdateAction::Close, UpdateStage::Available) => tr("Not now"),
            (UpdateAction::Close, _) => tr("Close"),
            (UpdateAction::Retry, _) => tr("Try again"),
            (UpdateAction::Install, _) => tr("Download and install"),
        }
    }
}

/// The window's buttons, the main one (gold) first.
pub fn buttons(view: &UpdateView) -> (Option<UpdateAction>, Option<UpdateAction>) {
    match view.stage {
        UpdateStage::Checking | UpdateStage::Downloading | UpdateStage::Verifying => {
            (Some(UpdateAction::Hide), None)
        }
        // Nothing is installed unless the person chooses it (the user, 2026-12-05: "ask for user's approval first").
        UpdateStage::Available => (Some(UpdateAction::Install), Some(UpdateAction::Close)),
        // Queqiao itself closes for the install.
        UpdateStage::Installing => (None, None),
        UpdateStage::UpToDate | UpdateStage::Skipped => (Some(UpdateAction::Close), None),
        UpdateStage::Failed => (Some(UpdateAction::Retry), Some(UpdateAction::Close)),
    }
}

/// The large words in the sky: how much has come, or a version (checking: pulsing dots, drawn).
pub fn centre(view: &UpdateView) -> String {
    match view.stage {
        UpdateStage::Downloading => format!("{}%", (view.fraction() * 100.0).floor() as u32),
        UpdateStage::Verifying => "100%".into(),
        UpdateStage::Available | UpdateStage::Installing | UpdateStage::Skipped => {
            view.version.clone()
        }
        UpdateStage::UpToDate => view.current.clone(),
        UpdateStage::Checking | UpdateStage::Failed => String::new(),
    }
}

/// The heading under them.
pub fn heading(view: &UpdateView) -> &'static str {
    match view.stage {
        UpdateStage::Checking => tr("Checking for updates"),
        UpdateStage::Available => tr("A new version is ready"),
        UpdateStage::Downloading => tr("Downloading the update"),
        UpdateStage::Verifying => tr("Checking the update"),
        UpdateStage::Installing => tr("Installing the update"),
        UpdateStage::UpToDate => tr("Queqiao is up to date"),
        UpdateStage::Skipped => tr("This version is held back"),
        UpdateStage::Failed => tr("The update did not come through"),
    }
}

/// The pill under the heading: from this version to the later one, or this one.
pub fn versions(view: &UpdateView) -> String {
    if view.version.is_empty() || view.stage == UpdateStage::UpToDate {
        trf("Version {version}", &[("version", &view.current)])
    } else {
        format!("{} → {}", view.current, view.version)
    }
}

/// The panel's first line where the download's figures are not shown.
pub fn detail(view: &UpdateView) -> String {
    match view.stage {
        UpdateStage::Checking => trf(
            "Version {version} on this PC; asking where updates are published.",
            &[("version", &view.current)],
        ),
        UpdateStage::Available => trf(
            "The download is {size}. It is checked before it is installed.",
            &[("size", &crate::model::size_text(view.total))],
        ),
        UpdateStage::Downloading => size_done(view),
        UpdateStage::Verifying => {
            tr("Its signature and checksum are checked before it is installed.").into()
        }
        UpdateStage::Installing => {
            tr("Queqiao closes for a moment and starts again by itself.").into()
        }
        UpdateStage::UpToDate => trf(
            "Version {version} is the latest.",
            &[("version", &view.current)],
        ),
        UpdateStage::Skipped => tr("It did not start on this PC and was put back.").into(),
        UpdateStage::Failed => view.error.clone(),
    }
}

fn size_done(view: &UpdateView) -> String {
    trf(
        "{done} of {total}",
        &[
            ("done", &crate::model::size_text(view.done)),
            ("total", &crate::model::size_text(view.total)),
        ],
    )
}

/// The download's speed and time left ("—" before a second of it).
fn speed_and_time(view: &UpdateView) -> (String, String) {
    if view.speed <= 0.0 {
        return ("—".into(), "—".into());
    }
    let speed = format!("{}/s", crate::model::size_text(view.speed as u64));
    let seconds = view.total.saturating_sub(view.done) as f64 / view.speed;
    let left = if seconds < 60.0 {
        trf(
            "{seconds} s left",
            &[("seconds", &(seconds.ceil().max(1.0) as u64).to_string())],
        )
    } else {
        trf(
            "{minutes} min left",
            &[("minutes", &((seconds / 60.0).ceil() as u64).to_string())],
        )
    };
    (speed, left)
}

/// The notes' block: its title and lines (what the later version says changed; else a word on updates, or on what
/// to do when it failed).
/// The notes' lines the window shows, three at most. Notes may hold one block per language, an empty line between
/// them (the releases' notes: Chinese, then English): the block in the window's language is shown, else the first
/// (found 2026-12-05: an English desktop showed the Chinese lines, and without a Chinese font only boxes); notes in
/// one language are shown whole. A first
/// line that only names the version ("鹊桥 0.3.0", "Queqiao 0.3.0") is left out, the window shows the version; so is
/// each line's own list mark ("·", "-"...), the window draws its own.
fn note_lines(notes: &str, version: &str, chinese: bool) -> Vec<String> {
    let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
    for line in notes.lines().map(str::trim) {
        if !line.is_empty() {
            blocks.last_mut().expect("a block").push(line);
        } else if blocks.last().is_some_and(|block| !block.is_empty()) {
            blocks.push(Vec::new());
        }
    }
    blocks.retain(|block| !block.is_empty());
    let has_chinese = |block: &&Vec<&str>| {
        block
            .iter()
            .any(|line| line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
    };
    let in_language = blocks.iter().any(|block| has_chinese(&block) == chinese);
    let shown: Vec<&str> = blocks
        .iter()
        .filter(|block| !in_language || has_chinese(block) == chinese)
        .flatten()
        .copied()
        .collect();
    let heading = |line: &str| {
        !version.is_empty()
            && line.contains(version)
            && line.chars().count() <= version.chars().count() + 16
    };
    let lines = match shown.as_slice() {
        [first, rest @ ..] if !rest.is_empty() && heading(first) => rest,
        all => all,
    };
    lines
        .iter()
        .map(|line| {
            line.trim_start_matches(['-', '*', '•', '·', '・'])
                .trim()
                .to_string()
        })
        .filter(|line| !line.is_empty())
        .take(3)
        .collect()
}

pub fn notes(view: &UpdateView) -> (&'static str, Vec<String>) {
    let chinese = queqiao_core::text::language() == queqiao_core::text::Language::Chinese;
    let lines = note_lines(&view.notes, &view.version, chinese);
    match view.stage {
        UpdateStage::Failed => (
            tr("What you can do"),
            vec![
                tr("Check this PC's connection to the internet, then try again.").into(),
                tr("Or leave it: Queqiao tries again by itself tomorrow.").into(),
            ],
        ),
        UpdateStage::Available
        | UpdateStage::Downloading
        | UpdateStage::Verifying
        | UpdateStage::Installing
            if !lines.is_empty() =>
        {
            (tr("What's new"), lines)
        }
        _ => (
            tr("About updates"),
            vec![
                tr("Every update is signed by Queqiao and checked before it is installed.").into(),
                tr("Queqiao looks for a newer version once a day by itself.").into(),
            ],
        ),
    }
}

/// The line beside the buttons.
pub fn footer(view: &UpdateView) -> String {
    match view.stage {
        UpdateStage::Checking => tr("Nothing is installed without your OK").into(),
        // Shorter: two buttons beside it.
        UpdateStage::Available => tr("Installed only if you agree").into(),
        UpdateStage::Downloading | UpdateStage::Verifying => {
            tr("Installs as soon as it is checked").into()
        }
        UpdateStage::Installing => tr("Your settings and devices stay as they are").into(),
        UpdateStage::UpToDate => tr("Checked just now").into(),
        UpdateStage::Skipped => trf(
            "This PC stays on version {version}",
            &[("version", &view.current)],
        ),
        UpdateStage::Failed => tr("Nothing was changed on this PC").into(),
    }
}

/// Words to write on the picture, in 96-DPI units.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub text: String,
    /// Its left end, or its middle when `centred`; the middle of its line (of its lines).
    pub x: f32,
    pub y: f32,
    /// Its height (pixels at 96 DPI) and weight.
    pub size: f32,
    pub bold: bool,
    pub color: u32,
    pub centred: bool,
    /// The most it may take across: longer is cut short with "…" (one row) or wrapped (two rows).
    pub width: f32,
    pub rows: u8,
}

impl Label {
    fn new(text: impl Into<String>, (x, y): (f32, f32), size: f32, color: u32) -> Label {
        Label {
            text: text.into(),
            x,
            y,
            size,
            bold: false,
            color,
            centred: false,
            width: 520.0,
            rows: 1,
        }
    }

    fn bold(self) -> Label {
        Label { bold: true, ..self }
    }

    fn centred(self, width: f32) -> Label {
        Label {
            centred: true,
            width,
            ..self
        }
    }

    fn width(self, width: f32) -> Label {
        Label { width, ..self }
    }
}

/// A button: what it does, where it is (x, y, width, height), gold or not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Button {
    pub action: UpdateAction,
    pub area: [f32; 4],
    pub main: bool,
}

impl Button {
    /// Whether (x, y) is on it (egui finds its buttons itself).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let [left, top, width, height] = self.area;
        x >= left && x < left + width && y >= top && y < top + height
    }
}

/// The mouse over a button (its index in [`Layout::buttons`]), pressed or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hot {
    pub index: usize,
    pub pressed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Icon {
    Download,
    Speed,
    Clock,
    Info,
    Check,
    Warning,
}

/// Where everything goes for one view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub labels: Vec<Label>,
    pub buttons: Vec<Button>,
    icons: Vec<(Icon, f32, f32)>,
    /// The versions' pill's width; the bullets' lines; the figures' columns shown.
    pill: f32,
    bullets: Vec<f32>,
    columns: bool,
}

/// Places the view's words, icons and buttons; `measure` gives how wide words are (96-DPI units) at a size, bold or
/// not, in the system's font.
pub fn layout(view: &UpdateView, measure: &dyn Fn(&str, f32, bool) -> f32) -> Layout {
    let mut labels = vec![
        Label::new(tr("Altair"), (ALTAIR_AT.0, 123.0), 12.0, STAR_NAME).centred(120.0),
        Label::new(tr("Vega"), (VEGA_AT.0, 123.0), 12.0, STAR_NAME).centred(120.0),
    ];
    let big = centre(view);
    if !big.is_empty() {
        labels.push(
            Label::new(big, (300.0, 86.0), 48.0, ON_SKY)
                .bold()
                .centred(320.0),
        );
    }
    labels.push(
        Label::new(heading(view), (300.0, 127.0), 18.0, ON_SKY)
            .bold()
            .centred(540.0),
    );
    let pill_text = versions(view);
    let pill = (measure(&pill_text, 13.0, false) + 28.0).min(320.0);
    labels.push(Label::new(pill_text, (300.0, 156.0), 13.0, PILL_TEXT).centred(300.0));
    let mut icons = Vec::new();
    // The panel's first line: the download's figures in three columns, or one line.
    let row = 207.0;
    let columns = view.stage == UpdateStage::Downloading && view.total > 0;
    if columns {
        let (speed, left) = speed_and_time(view);
        for ((icon, text), middle) in [
            (Icon::Download, size_done(view)),
            (Icon::Speed, speed),
            (Icon::Clock, left),
        ]
        .into_iter()
        .zip([105.0, 300.0, 495.0])
        {
            let width = measure(&text, 14.0, false).min(150.0);
            let start = middle - (26.0 + width) / 2.0;
            icons.push((icon, start + 9.0, row));
            labels.push(Label::new(text, (start + 26.0, row), 14.0, INK).width(152.0));
        }
    } else {
        let failed = view.stage == UpdateStage::Failed;
        let text = detail(view);
        let width = measure(&text, 13.0, false);
        let color = if failed { ERROR } else { MUTED };
        if width <= 520.0 {
            let start = 300.0 - (26.0 + width) / 2.0;
            let icon = match view.stage {
                UpdateStage::Failed => Icon::Warning,
                UpdateStage::Verifying | UpdateStage::Installing | UpdateStage::UpToDate => {
                    Icon::Check
                }
                _ => Icon::Info,
            };
            icons.push((icon, start + 9.0, row));
            labels.push(Label::new(text, (start + 26.0, row), 13.0, color).width(width + 4.0));
        } else {
            labels.push(Label {
                rows: 2,
                ..Label::new(text, (300.0, row), 13.0, color).centred(548.0)
            });
        }
    }
    // What is new (or a word on updates).
    let (title, lines) = notes(view);
    labels.push(
        Label::new(title, (28.0, 256.0), 18.0, INK)
            .bold()
            .width(540.0),
    );
    let mut bullets = Vec::new();
    for (index, line) in lines.into_iter().enumerate() {
        let y = 283.0 + index as f32 * 24.0;
        bullets.push(y);
        labels.push(Label::new(line, (44.0, y), 13.0, INK).width(530.0));
    }
    // The buttons from the right, as wide as their words need; the line beside them.
    let mut placed = Vec::new();
    let mut right = RIGHT;
    let (main, other) = buttons(view);
    for (action, gold) in [(main, true), (other, false)] {
        let Some(action) = action else {
            continue;
        };
        let words = action.label(view.stage);
        let width = (measure(words, 14.0, gold) + 44.0).max(120.0);
        labels.push(
            Label {
                bold: gold,
                ..Label::new(
                    words,
                    (right - width / 2.0, BUTTONS_Y + BUTTON_HEIGHT / 2.0),
                    14.0,
                    if gold { ON_BUTTON } else { INK },
                )
            }
            .centred(width - 8.0),
        );
        placed.push(Button {
            action,
            area: [right - width, BUTTONS_Y, width, BUTTON_HEIGHT],
            main: gold,
        });
        right -= width + 12.0;
    }
    icons.push((Icon::Info, 36.0, 386.0));
    labels.push(Label::new(footer(view), (52.0, 386.0), 12.0, MUTED).width(right - 56.0));
    Layout {
        labels,
        buttons: placed,
        icons,
        pill,
        bullets,
        columns,
    }
}

/// The picture of `view` laid out as `layout` at `tick` (25 a second), `scale` pixels to the unit, `hot` the button
/// under the mouse: all but the words. RGBA, premultiplied (opaque).
pub fn picture(
    view: &UpdateView,
    layout: &Layout,
    tick: u32,
    scale: f32,
    hot: Option<Hot>,
) -> Option<Pixmap> {
    let width = (WIDTH as f32 * scale).round() as u32;
    let height = (HEIGHT as f32 * scale).round() as u32;
    let mut canvas = Canvas {
        pixmap: Pixmap::new(width.max(1), height.max(1))?,
        s: scale,
    };
    canvas.pixmap.fill(color(PANEL, 1.0));
    sky(&mut canvas, tick);
    arch(&mut canvas, view, tick);
    // The versions' pill; the checking's pulsing dots in place of the large words.
    let pill = rounded(300.0 - layout.pill / 2.0, 145.0, layout.pill, 22.0, 11.0);
    canvas.fill(pill, ON_SKY, 0.13);
    if view.stage == UpdateStage::Checking {
        for index in 0..3 {
            let phase = tick as f32 * 0.22 - index as f32 * 0.9;
            let alpha = 0.35 + 0.65 * (0.5 + 0.5 * phase.sin());
            canvas.circle(284.0 + index as f32 * 16.0, 90.0, 4.0, ON_SKY, alpha);
        }
    }
    // The panel: its rules, the figures' columns, icons, bullets.
    canvas.line(&[(24.0, 232.0), (576.0, 232.0)], RULE, 1.0, 1.0);
    canvas.line(&[(24.0, 352.0), (576.0, 352.0)], RULE, 1.0, 1.0);
    if layout.columns {
        for x in [202.0, 398.0] {
            canvas.line(&[(x, 196.0), (x, 218.0)], RULE, 1.0, 1.0);
        }
    }
    for &(icon, x, y) in &layout.icons {
        draw_icon(&mut canvas, icon, x, y);
    }
    for &y in &layout.bullets {
        canvas.fill(rounded(28.0, y - 3.0, 6.0, 6.0, 1.5), BULLET, 1.0);
    }
    // The buttons: gold, or white with an outline; lighter under the mouse, darker pressed.
    for (index, button) in layout.buttons.iter().enumerate() {
        let state = hot.filter(|hot| hot.index == index);
        let [x, y, w, h] = button.area;
        if button.main {
            canvas.fill(
                rounded(x + 1.0, y + 2.0, w - 2.0, h, h / 2.0),
                BUTTON_PRESSED,
                0.25,
            );
            let fill = match state {
                Some(Hot { pressed: true, .. }) => BUTTON_PRESSED,
                Some(_) => mix(BUTTON, 0xFF_FFFF, 0.14),
                None => BUTTON,
            };
            canvas.fill(rounded(x, y, w, h, h / 2.0), fill, 1.0);
        } else {
            let fill = match state {
                Some(Hot { pressed: true, .. }) => 0xE9_EBF1,
                Some(_) => 0xF4_F5F9,
                None => PANEL,
            };
            canvas.fill(rounded(x, y, w, h, h / 2.0), fill, 1.0);
            canvas.stroke(
                rounded(x + 0.5, y + 0.5, w - 1.0, h - 1.0, (h - 1.0) / 2.0),
                OUTLINE,
                1.0,
                1.0,
            );
        }
    }
    Some(canvas.pixmap)
}

/// The sky: its gradient, a glow high in the middle, twinkling stars and a few sparkles.
fn sky(canvas: &mut Canvas, tick: u32) {
    let s = canvas.s;
    let gradient = LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(0.0, HERO * s),
        vec![
            GradientStop::new(0.0, color(SKY_TOP, 1.0)),
            GradientStop::new(1.0, color(SKY_BOTTOM, 1.0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    );
    if let Some(shader) = gradient {
        let area = Rect::from_xywh(0.0, 0.0, WIDTH as f32, HERO).map(PathBuilder::from_rect);
        canvas.fill_with(area, shader);
    }
    // A glow high in the middle, kept to the sky.
    let glow = RadialGradient::new(
        Point::from_xy(300.0 * s, 40.0 * s),
        Point::from_xy(300.0 * s, 40.0 * s),
        300.0 * s,
        vec![
            GradientStop::new(0.0, color(0x3A_40A0, 0.30)),
            GradientStop::new(0.35, color(0x3A_40A0, 0.135)),
            GradientStop::new(1.0, color(0x3A_40A0, 0.0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    );
    if let Some(shader) = glow {
        let area = Rect::from_xywh(0.0, 0.0, WIDTH as f32, HERO).map(PathBuilder::from_rect);
        canvas.fill_with(area, shader);
    }
    let mut seed: u32 = 0x5EED_1A7E;
    let mut next = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    for _ in 0..95 {
        let (x, y) = (4.0 + next() * 592.0, 4.0 + next() * (HERO - 8.0));
        let radius = 0.45 + next() * next() * 1.1;
        let bright = 0.3 + next() * 0.7;
        let phase = next() * 6.3;
        let twinkle = 0.55 + 0.45 * (tick as f32 * 0.09 + phase).sin();
        canvas.circle(x, y, radius, ON_SKY, bright * twinkle);
    }
    for (x, y, size, phase) in [
        (148.0, 38.0, 4.0, 0.0),
        (468.0, 28.0, 3.5, 1.7),
        (560.0, 150.0, 3.0, 3.1),
        (30.0, 58.0, 3.0, 4.4),
        (396.0, 164.0, 2.6, 2.2),
        (226.0, 160.0, 2.4, 5.0),
    ] {
        let alpha = 0.35 + 0.35 * (tick as f32 * 0.07 + phase).sin();
        canvas.fill(sparkle(x, y, size, size * 0.18), ON_SKY, alpha);
    }
}

/// The arch: its stars, the trail as far as the download has come and the dotted rest, the magpies on it.
fn arch(canvas: &mut Canvas, view: &UpdateView, tick: u32) {
    let curve = Arch::new();
    let met = matches!(
        view.stage,
        UpdateStage::Verifying | UpdateStage::Installing | UpdateStage::UpToDate
    );
    for ((x, y), star) in [(ALTAIR_AT, ALTAIR), (VEGA_AT, VEGA)] {
        let size = if met { 1.25 } else { 1.0 };
        canvas.glow(x, y, 22.0 * size, star, 0.45);
        canvas.fill(sparkle(x, y, 11.0 * size, 1.5), star, 1.0);
        canvas.circle(x, y, 2.3, 0xFF_FFFF, 1.0);
    }
    // How far the gold goes, and where a light runs: checking, a light goes round and round lighting the magpies it
    // passes; when it is all gold, a light runs along it.
    let (gold, light) = match view.stage {
        UpdateStage::Checking => (0.0, Some(((tick % 60) as f32 / 60.0) * 1.3 - 0.15)),
        UpdateStage::Verifying | UpdateStage::Installing | UpdateStage::UpToDate => {
            (1.0, Some(((tick % 75) as f32 / 75.0) * 1.3 - 0.15))
        }
        _ => (view.fraction(), None),
    };
    // The dotted rest.
    let total = curve.length();
    let mut at = gold * total;
    while at < total {
        let (x, y, _) = curve.at_length(at);
        canvas.circle(x, y, 0.8, mix(SKY_BOTTOM, DIM, 0.8), 1.0);
        at += 6.5;
    }
    // The gold trail: a soft glow, a fine bright line, sparkles twinkling along it.
    if gold > 0.0 {
        let points = curve.points_to(gold);
        canvas.line(&points, GOLD, 0.08, 7.0);
        canvas.line(&points, GOLD, 0.18, 2.6);
        canvas.line(&points, SPARK, 0.55, 0.8);
        sparkles(canvas, &curve, 0.0, gold * total, tick, 1.0);
        if gold < 1.0 {
            let (x, y, _) = curve.at_length(gold * total);
            canvas.glow(x, y, 13.0, GOLD, 0.55);
            canvas.fill(sparkle(x, y, 6.5, 1.0), SPARK, 0.95);
        }
    }
    if let Some(light) = light {
        let (from, to) = ((light - 0.18).max(0.0), light.min(1.0));
        if to > from {
            sparkles(canvas, &curve, from * total, to * total, tick, 0.9);
            let (x, y, _) = curve.at_length(to * total);
            canvas.glow(x, y, 12.0, GOLD, 0.5);
        }
    }
    for &t in &MAGPIES {
        let reached = if t <= gold { 1.0 } else { 0.0 };
        let passing = light.map_or(0.0, |light| (1.0 - (t - light).abs() / 0.09).max(0.0));
        let (x, y) = Arch::point_at(t);
        let (dx, dy) = Arch::slope(t);
        let angle = dy.atan2(dx).to_degrees() * 0.6;
        magpie(canvas, x, y - 3.0, angle, f32::max(reached, passing));
    }
}

/// Twinkling gold sparkles along the arch from `from` to `to` (lengths along it), `strength` 0 to 1.
fn sparkles(canvas: &mut Canvas, curve: &Arch, from: f32, to: f32, tick: u32, strength: f32) {
    let mut at = (from / 3.2).ceil() * 3.2;
    while at <= to {
        let index = (at / 3.2) as u32;
        let hash = index.wrapping_mul(2_654_435_761);
        let random = |shift: u32| ((hash >> shift) & 0xFF) as f32 / 255.0;
        let (x, y, (nx, ny)) = curve.at_length(at);
        let off = (random(3) - 0.5) * 3.2;
        let radius = 0.45 + random(11) * 0.85;
        let twinkle = 0.5 + 0.5 * (tick as f32 * 0.35 + index as f32 * 2.1).sin();
        let alpha = (0.35 + 0.65 * twinkle) * strength;
        canvas.circle(
            x + nx * off,
            y + ny * off,
            radius,
            mix(GOLD, SPARK, random(19)),
            alpha,
        );
        at += 3.2;
    }
}

/// A magpie flying right at (x, y), turned by `angle` degrees: black and white with gold streamers when `lit` is 1,
/// a faint outline when 0. Its parts at its own scale (origin the body's middle, x right, y down).
fn magpie(canvas: &mut Canvas, x: f32, y: f32, angle: f32, lit: f32) {
    let place = Transform::from_translate(x, y)
        .pre_concat(Transform::from_rotate(angle))
        .pre_concat(Transform::from_scale(1.25, 1.25));
    let faint = mix(mix(SKY_TOP, SKY_BOTTOM, y / HERO), DIM, 0.6);
    let tone = |rgb: u32| mix(faint, rgb, lit);
    if lit > 0.0 {
        canvas.glow(x, y - 4.0, 18.0, GOLD, 0.3 * lit);
        // Gold streamers from the tail, fading as they go.
        for (curve, width) in [
            (
                [(-21.5, 6.5), (-30.0, 8.2), (-40.0, 7.0), (-52.0, 2.5)],
                1.8,
            ),
            (
                [(-21.0, 5.2), (-28.0, 3.5), (-36.0, 1.0), (-45.0, -3.0)],
                1.0,
            ),
            (
                [(-21.0, 7.6), (-29.0, 11.0), (-38.0, 12.0), (-47.0, 10.0)],
                0.9,
            ),
        ] {
            let mut points = curve.map(|(px, py)| Point::from_xy(px, py));
            place.map_points(&mut points);
            let mut builder = PathBuilder::new();
            builder.move_to(points[0].x, points[0].y);
            builder.cubic_to(
                points[1].x,
                points[1].y,
                points[2].x,
                points[2].y,
                points[3].x,
                points[3].y,
            );
            let s = canvas.s;
            let fade = LinearGradient::new(
                Point::from_xy(points[0].x * s, points[0].y * s),
                Point::from_xy(points[3].x * s, points[3].y * s),
                vec![
                    GradientStop::new(0.0, color(SPARK, 0.95 * lit)),
                    GradientStop::new(0.45, color(GOLD, 0.6 * lit)),
                    GradientStop::new(1.0, color(GOLD, 0.0)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            );
            if let Some(shader) = fade {
                canvas.stroke_with(builder.finish(), shader, width);
            }
        }
    }
    let part = |canvas: &mut Canvas, path: Option<Path>, rgb: u32| {
        canvas.fill(path.and_then(|path| path.transform(place)), tone(rgb), 1.0);
    };
    // A closed shape through points (x, y), each reached by a straight line, or by a curve through the control point
    // given with it.
    let shape = |points: &[Step]| {
        let mut builder = PathBuilder::new();
        builder.move_to(points[0].0, points[0].1);
        for &(px, py, control) in &points[1..] {
            match control {
                Some((cx, cy)) => builder.quad_to(cx, cy, px, py),
                None => builder.line_to(px, py),
            }
        }
        builder.close();
        builder.finish()
    };
    // The tail.
    part(
        canvas,
        shape(&[
            (-6.0, 1.2, None),
            (-21.0, 6.8, None),
            (-22.6, 5.4, Some((-23.5, 7.6))),
            (-6.0, -1.4, None),
        ]),
        INK_BIRD,
    );
    // The far wing and its dark tip.
    part(
        canvas,
        shape(&[
            (-1.0, -2.4, None),
            (-10.5, -15.5, Some((-6.5, -8.5))),
            (3.2, -3.0, Some((-5.5, -13.6))),
        ]),
        FAR_WING,
    );
    part(
        canvas,
        shape(&[
            (-10.5, -15.5, None),
            (-6.2, -12.6, Some((-8.6, -13.4))),
            (-7.6, -11.0, None),
            (-10.5, -15.5, Some((-9.2, -12.6))),
        ]),
        INK_BIRD,
    );
    // The body, its white belly, the head and beak.
    part(canvas, oval(0.0, 0.0, 7.6, 3.7), INK_BIRD);
    part(canvas, oval(1.6, 1.7, 4.8, 1.6), WING);
    part(canvas, PathBuilder::from_circle(7.4, -2.3, 3.1), INK_BIRD);
    part(
        canvas,
        shape(&[(10.0, -3.1, None), (13.6, -2.1, None), (10.0, -1.3, None)]),
        BEAK,
    );
    // The near wing, raised, and its dark tip.
    part(
        canvas,
        shape(&[
            (-2.2, -1.8, None),
            (1.2, -19.0, Some((-3.2, -10.5))),
            (6.2, -2.2, Some((4.6, -12.0))),
        ]),
        WING,
    );
    part(
        canvas,
        shape(&[
            (1.2, -19.0, None),
            (4.5, -12.8, Some((3.6, -15.2))),
            (2.4, -12.2, None),
            (1.2, -19.0, Some((1.0, -15.0))),
        ]),
        INK_BIRD,
    );
}

/// A point of a magpie's part: where to go, and a control point when it curves there.
type Step = (f32, f32, Option<(f32, f32)>);

fn draw_icon(canvas: &mut Canvas, icon: Icon, x: f32, y: f32) {
    let at = |points: &[(f32, f32)]| -> Vec<(f32, f32)> {
        points.iter().map(|&(px, py)| (x + px, y + py)).collect()
    };
    let width = 1.6;
    match icon {
        Icon::Download => {
            canvas.line(&at(&[(0.0, -7.0), (0.0, 2.5)]), ICON, 1.0, width);
            canvas.line(
                &at(&[(-4.0, -1.5), (0.0, 2.5), (4.0, -1.5)]),
                ICON,
                1.0,
                width,
            );
            canvas.line(
                &at(&[(-7.0, 2.0), (-7.0, 6.5), (7.0, 6.5), (7.0, 2.0)]),
                ICON,
                1.0,
                width,
            );
        }
        Icon::Speed => {
            let dial: Vec<(f32, f32)> = (0..=24)
                .map(|step| {
                    let angle = (150.0 + step as f32 * 10.0_f32).to_radians();
                    (x + 8.0 * angle.cos(), y + 2.0 + 8.0 * angle.sin())
                })
                .collect();
            canvas.line(&dial, ICON, 1.0, width);
            canvas.line(&at(&[(0.0, 2.0), (4.2, -3.2)]), ICON, 1.0, width);
            canvas.circle(x, y + 2.0, 1.5, ICON, 1.0);
        }
        Icon::Clock => {
            canvas.stroke(PathBuilder::from_circle(x, y, 7.5), ICON, 1.0, width);
            canvas.line(
                &at(&[(0.0, -4.2), (0.0, 0.0), (3.4, 2.0)]),
                ICON,
                1.0,
                width,
            );
        }
        Icon::Info => {
            canvas.stroke(PathBuilder::from_circle(x, y, 7.5), MUTED, 1.0, 1.3);
            canvas.circle(x, y - 3.4, 1.0, MUTED, 1.0);
            canvas.line(&at(&[(0.0, -0.8), (0.0, 3.8)]), MUTED, 1.0, 1.5);
        }
        Icon::Check => {
            canvas.stroke(PathBuilder::from_circle(x, y, 7.5), ICON, 1.0, 1.3);
            canvas.line(
                &at(&[(-3.4, 0.2), (-1.0, 2.6), (3.6, -2.4)]),
                ICON,
                1.0,
                width,
            );
        }
        Icon::Warning => {
            canvas.stroke(PathBuilder::from_circle(x, y, 7.5), ERROR, 1.0, 1.3);
            canvas.line(&at(&[(0.0, -4.0), (0.0, 1.0)]), ERROR, 1.0, width);
            canvas.circle(x, y + 3.7, 1.0, ERROR, 1.0);
        }
    }
}

/// The arch as a curve: points every 1/SAMPLES of its parameter, with the length from Altair to each.
struct Arch {
    points: Vec<(f32, f32, f32)>,
}

const SAMPLES: usize = 240;

impl Arch {
    fn new() -> Arch {
        let mut points = Vec::with_capacity(SAMPLES + 1);
        let mut length = 0.0;
        let mut last = Arch::point_at(0.0);
        for step in 0..=SAMPLES {
            let point = Arch::point_at(step as f32 / SAMPLES as f32);
            length += ((point.0 - last.0).powi(2) + (point.1 - last.1).powi(2)).sqrt();
            points.push((point.0, point.1, length));
            last = point;
        }
        Arch { points }
    }

    fn point_at(t: f32) -> (f32, f32) {
        let u = 1.0 - t;
        let (a, c, b) = (ALTAIR_AT, ARCH_CONTROL, VEGA_AT);
        (
            u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
            u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
        )
    }

    fn slope(t: f32) -> (f32, f32) {
        let (a, c, b) = (ALTAIR_AT, ARCH_CONTROL, VEGA_AT);
        (
            2.0 * (1.0 - t) * (c.0 - a.0) + 2.0 * t * (b.0 - c.0),
            2.0 * (1.0 - t) * (c.1 - a.1) + 2.0 * t * (b.1 - c.1),
        )
    }

    fn length(&self) -> f32 {
        self.points[SAMPLES].2
    }

    /// The point `length` along from Altair, and the unit normal there.
    fn at_length(&self, length: f32) -> (f32, f32, (f32, f32)) {
        let index = self
            .points
            .partition_point(|point| point.2 < length)
            .clamp(1, SAMPLES);
        let (x0, y0, l0) = self.points[index - 1];
        let (x1, y1, l1) = self.points[index];
        let part = if l1 > l0 {
            ((length - l0) / (l1 - l0)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (dx, dy) = (x1 - x0, y1 - y0);
        let norm = (dx * dx + dy * dy).sqrt().max(1e-6);
        (x0 + dx * part, y0 + dy * part, (-dy / norm, dx / norm))
    }

    /// The arch's points from Altair to `t`.
    fn points_to(&self, t: f32) -> Vec<(f32, f32)> {
        let last = ((t.clamp(0.0, 1.0) * SAMPLES as f32) as usize).max(1);
        self.points[..=last]
            .iter()
            .map(|&(x, y, _)| (x, y))
            .collect()
    }
}

/// tiny-skia's pixmap with what is drawn given in 96-DPI units (`s` pixels each).
struct Canvas {
    pixmap: Pixmap,
    s: f32,
}

impl Canvas {
    fn scaled(&self, path: Option<Path>) -> Option<Path> {
        path?.transform(Transform::from_scale(self.s, self.s))
    }

    fn fill(&mut self, path: Option<Path>, rgb: u32, alpha: f32) {
        self.fill_with(path, Shader::SolidColor(color(rgb, alpha)));
    }

    fn fill_with(&mut self, path: Option<Path>, shader: Shader) {
        if let Some(path) = self.scaled(path) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            self.pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    fn stroke(&mut self, path: Option<Path>, rgb: u32, alpha: f32, width: f32) {
        self.stroke_with(path, Shader::SolidColor(color(rgb, alpha)), width);
    }

    fn stroke_with(&mut self, path: Option<Path>, shader: Shader, width: f32) {
        if let Some(path) = self.scaled(path) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            let stroke = Stroke {
                width: width * self.s,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    /// A line through `points`, rounded at its ends and corners.
    fn line(&mut self, points: &[(f32, f32)], rgb: u32, alpha: f32, width: f32) {
        let Some(&(x, y)) = points.first() else {
            return;
        };
        let mut builder = PathBuilder::new();
        builder.move_to(x, y);
        for &(px, py) in &points[1..] {
            builder.line_to(px, py);
        }
        self.stroke(builder.finish(), rgb, alpha, width);
    }

    fn circle(&mut self, x: f32, y: f32, radius: f32, rgb: u32, alpha: f32) {
        self.fill(PathBuilder::from_circle(x, y, radius), rgb, alpha);
    }

    /// A soft light around (x, y), fading out at `radius`.
    fn glow(&mut self, x: f32, y: f32, radius: f32, rgb: u32, alpha: f32) {
        let s = self.s;
        let shader = RadialGradient::new(
            Point::from_xy(x * s, y * s),
            Point::from_xy(x * s, y * s),
            radius * s,
            vec![
                GradientStop::new(0.0, color(rgb, alpha)),
                GradientStop::new(0.35, color(rgb, alpha * 0.45)),
                GradientStop::new(1.0, color(rgb, 0.0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        );
        if let Some(shader) = shader {
            self.fill_with(PathBuilder::from_circle(x, y, radius), shader);
        }
    }
}

/// A four-pointed star around (x, y): arms `radius` long, `waist` wide at the middle.
fn sparkle(x: f32, y: f32, radius: f32, waist: f32) -> Option<Path> {
    let mut builder = PathBuilder::new();
    builder.move_to(x, y - radius);
    builder.quad_to(x + waist, y - waist, x + radius, y);
    builder.quad_to(x + waist, y + waist, x, y + radius);
    builder.quad_to(x - waist, y + waist, x - radius, y);
    builder.quad_to(x - waist, y - waist, x, y - radius);
    builder.close();
    builder.finish()
}

fn oval(x: f32, y: f32, rx: f32, ry: f32) -> Option<Path> {
    PathBuilder::from_oval(Rect::from_xywh(x - rx, y - ry, rx * 2.0, ry * 2.0)?)
}

/// A rectangle with rounded corners.
fn rounded(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let c = r * 0.5523;
    let mut builder = PathBuilder::new();
    builder.move_to(x + r, y);
    builder.line_to(x + w - r, y);
    builder.cubic_to(x + w - r + c, y, x + w, y + r - c, x + w, y + r);
    builder.line_to(x + w, y + h - r);
    builder.cubic_to(x + w, y + h - r + c, x + w - r + c, y + h, x + w - r, y + h);
    builder.line_to(x + r, y + h);
    builder.cubic_to(x + r - c, y + h, x, y + h - r + c, x, y + h - r);
    builder.line_to(x, y + r);
    builder.cubic_to(x, y + r - c, x + r - c, y, x + r, y);
    builder.close();
    builder.finish()
}

fn color(rgb: u32, alpha: f32) -> Color {
    Color::from_rgba8(
        (rgb >> 16) as u8,
        (rgb >> 8) as u8,
        rgb as u8,
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// `from` moved towards `to` by `amount` (0 to 1), as 0xRRGGBB.
pub fn mix(from: u32, to: u32, amount: f32) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let a = ((from >> shift) & 0xFF) as f32;
        let b = ((to >> shift) & 0xFF) as f32;
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(stage: UpdateStage, done: u64, total: u64) -> UpdateView {
        UpdateView {
            stage,
            done,
            total,
            version: "0.2.0".into(),
            ..UpdateView::checking("0.1.0")
        }
    }

    /// Words measured as 7 units a character.
    fn measure(text: &str, _size: f32, _bold: bool) -> f32 {
        text.chars().count() as f32 * 7.0
    }

    #[test]
    fn each_stage_has_its_words_and_buttons() {
        let failed = UpdateView {
            error: "no network".into(),
            ..view(UpdateStage::Failed, 0, 0)
        };
        assert_eq!(detail(&failed), "no network");
        assert_eq!(
            buttons(&failed),
            (Some(UpdateAction::Retry), Some(UpdateAction::Close))
        );
        assert_eq!(buttons(&view(UpdateStage::Installing, 1, 1)), (None, None));
        // Offered: nothing comes down before the person says so (the user, 2026-12-05).
        let offered = UpdateView {
            notes: "Faster pictures".into(),
            ..view(UpdateStage::Available, 0, 30 << 20)
        };
        assert_eq!(
            buttons(&offered),
            (Some(UpdateAction::Install), Some(UpdateAction::Close))
        );
        assert_eq!(
            UpdateAction::Close.label(UpdateStage::Available),
            tr("Not now")
        );
        assert_eq!(
            UpdateAction::Install.label(UpdateStage::Available),
            tr("Download and install")
        );
        assert_eq!(centre(&offered), "0.2.0");
        assert_eq!(versions(&offered), "0.1.0 → 0.2.0");
        assert_eq!(notes(&offered).1, vec!["Faster pictures".to_string()]);
        // The releases' notes: Chinese, then English, each with a heading and "·" marks.
        let both = "鹊桥 0.3.0\n· 更新前先询问\n· 更清晰\n\nQueqiao 0.3.0\n· Asks before updating\n· Sharper\n";
        assert_eq!(
            note_lines(both, "0.3.0", false),
            vec!["Asks before updating".to_string(), "Sharper".to_string()]
        );
        assert_eq!(
            note_lines(both, "0.3.0", true),
            vec!["更新前先询问".to_string(), "更清晰".to_string()]
        );
        // One language only: shown in either window, a line naming more than the version kept.
        assert_eq!(
            note_lines(
                "Queqiao 0.3.0 is faster on Wi-Fi\n· Smaller buttons",
                "0.3.0",
                true
            ),
            vec![
                "Queqiao 0.3.0 is faster on Wi-Fi".to_string(),
                "Smaller buttons".to_string()
            ]
        );
        let going = UpdateView {
            speed: 1024.0 * 1024.0,
            notes: "- Faster pictures\n\n  • Android updates itself\n".into(),
            ..view(UpdateStage::Downloading, 10 << 20, 70 << 20)
        };
        assert_eq!(centre(&going), "14%");
        // In the PC's language (the table's words for it).
        assert_eq!(
            speed_and_time(&going).1,
            trf("{minutes} min left", &[("minutes", "1")])
        );
        assert_eq!(
            notes(&going).1,
            vec![
                "Faster pictures".to_string(),
                "Android updates itself".to_string()
            ]
        );
        assert_eq!(notes(&view(UpdateStage::Checking, 0, 0)).1.len(), 2);
        assert_eq!(versions(&going), "0.1.0 → 0.2.0");
        assert_eq!(mix(0x000000, 0xFFFFFF, 0.5), 0x808080);
    }

    #[test]
    fn the_layout_places_the_figures_and_buttons() {
        let going = UpdateView {
            speed: 2048.0,
            ..view(UpdateStage::Downloading, 50, 100)
        };
        let placed = layout(&going, &measure);
        assert!(placed.columns);
        assert_eq!(placed.buttons.len(), 1);
        let button = placed.buttons[0];
        assert!(button.main && button.action == UpdateAction::Hide);
        // Right-aligned, and the footer stops short of it.
        assert!((button.area[0] + button.area[2] - RIGHT).abs() < 1e-3);
        assert!(button.contains(RIGHT - 2.0, BUTTONS_Y + 2.0) && !button.contains(10.0, 10.0));
        let footer = placed
            .labels
            .iter()
            .find(|label| label.text == super::footer(&going))
            .unwrap();
        assert!(footer.x + footer.width <= button.area[0]);
        let failed = layout(
            &UpdateView {
                error: "x".repeat(200),
                ..view(UpdateStage::Failed, 0, 0)
            },
            &measure,
        );
        assert_eq!(failed.buttons.len(), 2);
        assert!(failed.labels.iter().any(|label| label.rows == 2));
        assert!(!failed.columns);
    }

    #[test]
    fn the_picture_is_drawn_at_its_scale() {
        for (_, sample) in samples() {
            let placed = layout(&sample, &measure);
            let picture = picture(&sample, &placed, 7, 1.5, None).unwrap();
            assert_eq!((picture.width(), picture.height()), (900, 630));
            // The sky at the top is dark, the panel at the bottom white.
            let pixel = |x: u32, y: u32| {
                let at = ((y * picture.width() + x) * 4) as usize;
                picture.data()[at..at + 3].to_vec()
            };
            assert!(pixel(1, 1).iter().all(|&c| c < 0x60));
            assert_eq!(pixel(5, 620), vec![0xFF, 0xFF, 0xFF]);
        }
        // The arch rises from Altair to its top in the middle and comes down to Vega.
        let curve = Arch::new();
        let (left, top, right) = (
            Arch::point_at(0.0),
            Arch::point_at(0.5),
            Arch::point_at(1.0),
        );
        assert!((left.1 - right.1).abs() < 1e-3 && top.1 < left.1 - 50.0);
        assert!((curve.at_length(curve.length() / 2.0).0 - 300.0).abs() < 1.0);
    }
}
