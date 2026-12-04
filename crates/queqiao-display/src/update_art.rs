//! The update window's picture and words (the user, 2026-12-05: "Redesign the updating GUI page, show the progress,
//! make it more beautiful and artistic"), the same on Windows (GDI: update_window.rs) and on Linux and macOS (egui:
//! desktop/update.rs). Queqiao is the magpie bridge of the old story: once a year the magpies make a bridge over the
//! Milky Way, and the herd boy (Altair) and the weaver girl (Vega) meet on it. Here the night sky shows the two stars
//! on either side and the magpies' arch between them, which turns gold magpie by magpie as the new version comes down;
//! complete, it carries the update across. Drawn in a 560 x 400 area at 96 DPI; colours are 0xRRGGBB.

use queqiao_core::text::{tr, trf};

/// The drawing area at 96 DPI.
pub const WIDTH: i32 = 560;
pub const HEIGHT: i32 = 400;

/// The sky, top to bottom; the Milky Way's haze.
pub const SKY_TOP: u32 = 0x0D_1330;
pub const SKY_BOTTOM: u32 = 0x2B_2155;
/// The magpies lit, their glow, unlit.
pub const GOLD: u32 = 0xF4_C455;
pub const GOLD_DEEP: u32 = 0x9C_6F25;
pub const MAGPIE_DIM: u32 = 0x4B_5280;
/// Altair (warm) and Vega (blue-white).
pub const ALTAIR: u32 = 0xFF_E9C4;
pub const VEGA: u32 = 0xCF_E2FF;
/// Words: the heading, the lines under it, an error; the notes' panel and its frame; the dark text on gold.
pub const TEXT: u32 = 0xF5_F2FB;
pub const MUTED: u32 = 0xA7_A4C9;
pub const ERROR: u32 = 0xFF_9A9A;
pub const PANEL: u32 = 0x1F_2550;
pub const PANEL_EDGE: u32 = 0x3A_4178;
pub const ON_GOLD: u32 = 0x1B_1631;

/// The magpies of the arch.
pub const MAGPIES: usize = 19;
/// The arch: its middle's x, its feet's y, its half width, its height.
const ARCH: (f64, f64, f64, f64) = (280.0, 206.0, 190.0, 104.0);

/// Where an update the person asked for is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateStage {
    Checking,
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

    fn fraction(&self) -> f64 {
        match self.stage {
            UpdateStage::Downloading if self.total > 0 => {
                (self.done as f64 / self.total as f64).clamp(0.0, 1.0)
            }
            UpdateStage::Checking | UpdateStage::Skipped | UpdateStage::Failed => 0.0,
            UpdateStage::Downloading => 0.0,
            _ => 1.0,
        }
    }
}

/// Tests: the window in each of its stages, with made-up figures, and the name of each picture.
pub fn samples() -> Vec<(&'static str, UpdateView)> {
    let base = UpdateView::checking("0.1.0");
    let total = 31_457_280;
    let found = UpdateView {
        version: "0.2.0".into(),
        notes:
            "Sharper pictures at the same data rate. Android updates itself. A new update window."
                .into(),
        total,
        ..base.clone()
    };
    vec![
        ("update_checking", base.clone()),
        (
            "update_downloading",
            UpdateView {
                stage: UpdateStage::Downloading,
                done: total * 37 / 100,
                speed: 1_887_437.0,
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
}

impl UpdateAction {
    pub fn label(self) -> &'static str {
        match self {
            UpdateAction::Hide => tr("Hide"),
            UpdateAction::Close => tr("Close"),
            UpdateAction::Retry => tr("Try again"),
        }
    }
}

/// The window's buttons, the main one (gold) first.
pub fn buttons(view: &UpdateView) -> (Option<UpdateAction>, Option<UpdateAction>) {
    match view.stage {
        UpdateStage::Checking | UpdateStage::Downloading | UpdateStage::Verifying => {
            (Some(UpdateAction::Hide), None)
        }
        // Queqiao itself closes for the install.
        UpdateStage::Installing => (None, None),
        UpdateStage::UpToDate | UpdateStage::Skipped => (Some(UpdateAction::Close), None),
        UpdateStage::Failed => (Some(UpdateAction::Retry), Some(UpdateAction::Close)),
    }
}

/// The large words in the arch: how much has come, or the version.
pub fn centre(view: &UpdateView) -> String {
    match view.stage {
        UpdateStage::Downloading => format!("{}%", (view.fraction() * 100.0).floor() as u32),
        UpdateStage::Verifying => "100%".into(),
        UpdateStage::Installing | UpdateStage::Skipped => view.version.clone(),
        UpdateStage::UpToDate => view.current.clone(),
        UpdateStage::Checking | UpdateStage::Failed => String::new(),
    }
}

/// The heading under the arch.
pub fn heading(view: &UpdateView) -> String {
    let version = [("version", view.version.as_str())];
    match view.stage {
        UpdateStage::Checking => tr("Looking for a newer Queqiao").into(),
        UpdateStage::Downloading => trf("Downloading Queqiao {version}", &version),
        UpdateStage::Verifying => trf("Checking Queqiao {version}", &version),
        UpdateStage::Installing => trf("Installing Queqiao {version}", &version),
        UpdateStage::UpToDate => tr("Queqiao is up to date").into(),
        UpdateStage::Skipped => trf("Queqiao {version} is held back", &version),
        UpdateStage::Failed => tr("The update did not come through").into(),
    }
}

/// The line under the heading.
pub fn detail(view: &UpdateView) -> String {
    match view.stage {
        UpdateStage::Checking => trf(
            "Version {version} on this PC; asking where updates are published.",
            &[("version", &view.current)],
        ),
        UpdateStage::Downloading => {
            let mut line = trf(
                "{done} of {total}",
                &[
                    ("done", &crate::model::size_text(view.done)),
                    ("total", &crate::model::size_text(view.total)),
                ],
            );
            if view.speed > 0.0 {
                line.push_str(" · ");
                line.push_str(&crate::model::size_text(view.speed as u64));
                line.push_str("/s");
                let left = view.total.saturating_sub(view.done) as f64 / view.speed;
                line.push_str(" · ");
                line.push_str(&time_left(left));
            }
            line
        }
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
        UpdateStage::Skipped => {
            tr("It did not start on this PC and was put back. Queqiao waits for a later version.")
                .into()
        }
        UpdateStage::Failed => view.error.clone(),
    }
}

/// "about 12 s left", "about 3 min left".
fn time_left(seconds: f64) -> String {
    if seconds < 60.0 {
        trf(
            "about {seconds} s left",
            &[("seconds", &(seconds.ceil().max(1.0) as u64).to_string())],
        )
    } else {
        trf(
            "about {minutes} min left",
            &[("minutes", &((seconds / 60.0).ceil() as u64).to_string())],
        )
    }
}

/// The notes' panel: its title and text, when the later version says what changed.
pub fn notes(view: &UpdateView) -> Option<(&'static str, String)> {
    let shown = matches!(
        view.stage,
        UpdateStage::Downloading | UpdateStage::Verifying | UpdateStage::Installing
    );
    let text = view.notes.split_whitespace().collect::<Vec<_>>().join(" ");
    (shown && !text.is_empty()).then(|| (tr("What's new"), text))
}

/// The top line's right side: from this version to the later one.
pub fn versions(view: &UpdateView) -> String {
    if view.version.is_empty() || view.stage == UpdateStage::UpToDate {
        trf("Version {version}", &[("version", &view.current)])
    } else {
        format!("{}  →  {}", view.current, view.version)
    }
}

/// The `index`th magpie's place.
pub fn magpie(index: usize) -> (f64, f64) {
    let (middle, feet, half, height) = ARCH;
    let t = index as f64 / (MAGPIES - 1) as f64;
    let angle = std::f64::consts::PI * (1.0 - t);
    (middle + half * angle.cos(), feet - height * angle.sin())
}

/// Altair, at the arch's left foot, and Vega at its right.
pub fn legend_stars() -> [(f64, f64, u32); 2] {
    let (middle, feet, half, _) = ARCH;
    [
        (middle - half - 30.0, feet + 4.0, ALTAIR),
        (middle + half + 30.0, feet + 4.0, VEGA),
    ]
}

/// How gold the `index`th magpie is (0: unlit, 1: gold) at `tick` (25 a second): checking, a glimmer runs along the
/// arch; downloading, they turn gold one by one, the next one coming in; then all gold.
pub fn magpie_glow(view: &UpdateView, index: usize, tick: u32) -> f64 {
    let i = index as f64;
    match view.stage {
        UpdateStage::Checking => {
            let span = MAGPIES as f64 + 8.0;
            let wave = (f64::from(tick) * 0.3) % span - 4.0;
            (1.0 - (i - wave).abs() / 3.0).max(0.0) * 0.85
        }
        UpdateStage::Skipped | UpdateStage::Failed => 0.0,
        _ => {
            let lit = view.fraction() * MAGPIES as f64;
            if i + 1.0 <= lit {
                1.0
            } else if i < lit {
                let pulse = 0.75 + 0.25 * (f64::from(tick) * 0.25).sin();
                (lit - i) * pulse
            } else {
                0.0
            }
        }
    }
}

/// A light running along a gold arch while it is checked and installed (0 to 1 over the `index`th magpie).
pub fn magpie_shine(view: &UpdateView, index: usize, tick: u32) -> f64 {
    if !matches!(
        view.stage,
        UpdateStage::Verifying | UpdateStage::Installing | UpdateStage::UpToDate
    ) {
        return 0.0;
    }
    let span = MAGPIES as f64 + 14.0;
    let at = (f64::from(tick) * 0.35) % span - 4.0;
    (1.0 - (index as f64 - at).abs() / 2.5).max(0.0)
}

/// Whether the two stars meet: the bridge is complete.
pub fn met(view: &UpdateView) -> bool {
    matches!(
        view.stage,
        UpdateStage::Verifying | UpdateStage::Installing | UpdateStage::UpToDate
    )
}

/// A star of the sky: its place, size and brightness, and when it twinkles.
pub struct Star {
    pub x: f64,
    pub y: f64,
    pub radius: f64,
    pub bright: f64,
    phase: f64,
}

impl Star {
    /// How bright it is at `tick` (0 to 1).
    pub fn at(&self, tick: u32) -> f64 {
        self.bright * (0.62 + 0.38 * (f64::from(tick) * 0.09 + self.phase).sin())
    }
}

/// The sky's stars, always the same: scattered over the upper part, and thicker along the Milky Way, a band from
/// lower left to upper right behind the arch.
pub fn stars() -> Vec<Star> {
    let mut seed: u32 = 0x5EED_1A7E;
    let mut next = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed >> 8) / f64::from(1u32 << 24)
    };
    let mut stars = Vec::new();
    for _ in 0..46 {
        stars.push(Star {
            x: 8.0 + next() * (f64::from(WIDTH) - 16.0),
            y: 40.0 + next() * 180.0,
            radius: if next() > 0.85 { 1.6 } else { 0.9 },
            bright: 0.35 + next() * 0.65,
            phase: next() * 6.3,
        });
    }
    // The Milky Way: from (40, 250) to (520, 40), about 60 wide.
    for _ in 0..90 {
        let along = next();
        let across = (next() - 0.5) * 60.0 * (0.4 + next());
        let (x, y) = (40.0 + along * 480.0, 250.0 - along * 210.0);
        stars.push(Star {
            x: x + across * 0.4,
            y: y + across * 0.9,
            radius: 0.7,
            bright: 0.18 + next() * 0.35,
            phase: next() * 6.3,
        });
    }
    stars
}

/// `from` moved towards `to` by `amount` (0 to 1), as 0xRRGGBB.
pub fn mix(from: u32, to: u32, amount: f64) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let a = f64::from((from >> shift) & 0xFF);
        let b = f64::from((to >> shift) & 0xFF);
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// A magpie in flight around (0, 0): its body, then its wings as a line through these points (x right, y down),
/// `size` 1 for the arch's magpies.
pub const WINGS: [(f64, f64); 5] = [
    (-9.0, -1.0),
    (-4.5, -4.5),
    (0.0, 0.0),
    (4.5, -4.5),
    (9.0, -1.0),
];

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

    #[test]
    fn the_arch_fills_as_the_download_comes() {
        let half = view(UpdateStage::Downloading, 50, 100);
        let lit = (0..MAGPIES)
            .filter(|&i| magpie_glow(&half, i, 0) >= 1.0)
            .count();
        assert_eq!(lit, MAGPIES / 2);
        assert_eq!(centre(&half), "50%");
        let none = view(UpdateStage::Downloading, 0, 100);
        assert!((0..MAGPIES).all(|i| magpie_glow(&none, i, 7) == 0.0));
        let done = view(UpdateStage::Verifying, 100, 100);
        assert!((0..MAGPIES).all(|i| magpie_glow(&done, i, 3) == 1.0));
        assert!(met(&done) && !met(&half));
        // The feet of the arch are level, its top in the middle.
        let (left, right, top) = (magpie(0), magpie(MAGPIES - 1), magpie(MAGPIES / 2));
        assert!((left.1 - right.1).abs() < 1e-9 && top.1 < left.1);
        assert!((top.0 - 280.0).abs() < 1e-9);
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
        let going = UpdateView {
            speed: 1024.0 * 1024.0,
            notes: "Faster\n  pictures".into(),
            ..view(UpdateStage::Downloading, 10 << 20, 70 << 20)
        };
        // In the PC's language (the table's words for it).
        assert!(detail(&going).contains(&trf("about {minutes} min left", &[("minutes", "1")])));
        assert_eq!(
            notes(&going).map(|(_, text)| text),
            Some("Faster pictures".into())
        );
        assert!(notes(&view(UpdateStage::Checking, 0, 0)).is_none());
        assert_eq!(versions(&going), "0.1.0  →  0.2.0");
        assert_eq!(mix(0x000000, 0xFFFFFF, 0.5), 0x808080);
        assert_eq!(stars().len(), 136);
    }
}
