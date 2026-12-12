//! The device tools popup uses the same artwork on all three desktops.
use crate::mapping::{CARD, EDGE, GOLD, Hit, INK, NAVY, PAPER, Scene};
use queqiao_core::text::tr;

pub(crate) const WIDTH: i32 = 610;
pub(crate) const HEIGHT: i32 = 332;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Tool {
    Mapping,
    Rename,
    Remove,
    Wake,
    Restart,
    ShutDown,
}

impl Tool {
    pub fn enabled(self, online: bool) -> bool {
        match self {
            Self::Wake => !online,
            Self::Rename | Self::Remove => true,
            _ => online,
        }
    }
    fn label(self) -> &'static str {
        tr(match self {
            Self::Mapping => "Port mapping",
            Self::Rename => "Rename",
            Self::Remove => "Remove from account",
            Self::Wake => "Wake up",
            Self::Restart => "Restart",
            Self::ShutDown => "Shut down",
        })
    }
}

pub(crate) fn scene(name: &str, online: bool) -> Scene {
    let mut scene = Scene::default();
    scene.box_at([0, 0, WIDTH, HEIGHT], 0, PAPER, EDGE);
    scene.header(
        [0, 0, WIDTH, 62],
        tr("Device tools"),
        Some((name, tr(if online { "Online" } else { "Offline" }), online)),
    );
    for (index, tool) in [
        Tool::Mapping,
        Tool::Rename,
        Tool::Remove,
        Tool::Wake,
        Tool::Restart,
        Tool::ShutDown,
    ]
    .into_iter()
    .enumerate()
    {
        let x = 24 + index as i32 % 3 * 190;
        let y = 80 + index as i32 / 3 * 118;
        let tile = [x, y, 182, 105];
        let enabled = tool.enabled(online);
        let paper = if enabled { CARD } else { 0xF2EFEC };
        let ink = if !enabled {
            0x999BA2
        } else if matches!(tool, Tool::Remove | Tool::ShutDown) {
            0xAD343C
        } else {
            NAVY
        };
        let gold = if enabled { GOLD } else { ink };
        scene.box_at(tile, 10, paper, EDGE);
        let cx = x + 91;
        let cy = y + 38;
        let mut line = |pts: &[(i32, i32)], color| {
            let points = pts
                .iter()
                .map(|(a, b)| (cx + a, cy + b))
                .collect::<Vec<_>>();
            scene.line(&points, color, 2);
        };
        match tool {
            Tool::Mapping => {
                line(&[(0, -6), (0, 2), (-16, 2), (-16, 9)], ink);
                line(&[(0, 2), (16, 2), (16, 9)], ink);
                for (dx, dy, c) in [(0, -12, gold), (-16, 12, ink), (16, 12, ink)] {
                    scene.box_at([cx + dx - 5, cy + dy - 5, 11, 11], 6, c, c);
                    scene.box_at([cx + dx - 3, cy + dy - 3, 7, 7], 4, paper, paper);
                }
            }
            Tool::Rename => {
                line(
                    &[
                        (-15, 14),
                        (-12, 5),
                        (9, -16),
                        (15, -10),
                        (-6, 12),
                        (-15, 14),
                    ],
                    ink,
                );
                line(&[(0, 14), (18, 14)], gold);
            }
            Tool::Remove => {
                line(
                    &[(-19, 14), (-18, 9), (-13, 4), (-7, 2), (0, 2), (5, 4)],
                    ink,
                );
                line(&[(-19, 14), (-1, 14)], ink);
                for (dx, dy, r) in [(-7, -8, 7), (11, 9, 8)] {
                    scene.box_at(
                        [cx + dx - r, cy + dy - r, r * 2 + 1, r * 2 + 1],
                        r + 1,
                        ink,
                        ink,
                    );
                    scene.box_at(
                        [cx + dx - r + 2, cy + dy - r + 2, r * 2 - 3, r * 2 - 3],
                        r - 1,
                        paper,
                        paper,
                    );
                }
                scene.line(&[(cx + 7, cy + 9), (cx + 15, cy + 9)], ink, 2);
            }
            Tool::Wake => {
                line(&[(-22, 12), (22, 12)], ink);
                line(
                    &[
                        (-13, 11),
                        (-12, 5),
                        (-8, 0),
                        (-3, -3),
                        (3, -3),
                        (8, 0),
                        (12, 5),
                        (13, 11),
                    ],
                    ink,
                );
                for (a, b) in [
                    ((0, -16), (0, -10)),
                    ((-14, -11), (-10, -7)),
                    ((14, -11), (10, -7)),
                    ((-22, 0), (-17, 2)),
                    ((22, 0), (17, 2)),
                ] {
                    line(&[a, b], gold);
                }
            }
            Tool::Restart | Tool::ShutDown => {
                let (start, end) = if tool == Tool::Restart {
                    (10, 309)
                } else {
                    (-55, 235)
                };
                let arc = (0..=32)
                    .map(|i| {
                        let angle =
                            (start as f64 + (end - start) as f64 * i as f64 / 32.).to_radians();
                        (
                            (16. * angle.cos()).round() as i32,
                            (16. * angle.sin()).round() as i32,
                        )
                    })
                    .collect::<Vec<_>>();
                line(&arc, ink);
                if tool == Tool::Restart {
                    line(&[(3, -10), (13, -10), (13, -20)], gold);
                } else {
                    line(&[(0, -19), (0, 0)], ink);
                }
            }
        }
        scene.text(
            [x + 3, y + 63, 176, 31],
            tool.label(),
            19,
            if enabled { INK } else { ink },
            true,
            true,
        );
        scene.hit(Hit::DeviceTool(tool), tile, tool.label(), enabled);
    }
    scene
}
