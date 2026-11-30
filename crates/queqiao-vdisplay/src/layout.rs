//! The screens' arrangement before Super Screen changed it (macOS): each screen's place on the desktop and whether it
//! mirrored another, written to a file before the change and put back from it afterwards. The file outlives a crash:
//! the next start finds it and puts the arrangement back (`mac::topology::pending_restore`), as Windows keeps the
//! person's own layout in its display database.
//!
//! Screens are matched by number first and by identity (vendor, model, serial) after: macOS may number a screen anew
//! when it comes back (after sleep, or plugged in again).

/// One screen as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The display's number then (CGDirectDisplayID).
    pub id: u32,
    /// "vendor-model-serial", the same for the same screen whatever its number.
    pub identity: String,
    /// Its top-left corner on the desktop (points; the main screen's is 0, 0).
    pub origin: (i32, i32),
    /// The display it mirrored (its number then), 0 for none.
    pub mirror_of: u32,
}

/// The arrangement: every screen that was online, except Queqiao's own virtual ones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub screens: Vec<Placed>,
}

const HEADER: &str = "queqiao screen layout 1";

impl Layout {
    /// The file's text: a header, then a line per screen (number, identity, x, y, mirrored display).
    pub fn to_text(&self) -> String {
        let mut text = format!("{HEADER}\n");
        for screen in &self.screens {
            let identity: String = screen
                .identity
                .chars()
                .map(|c| if c.is_whitespace() { '_' } else { c })
                .collect();
            text.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                screen.id, identity, screen.origin.0, screen.origin.1, screen.mirror_of
            ));
        }
        text
    }

    /// Read back from the file's text; None when it is not one (another version, or damaged).
    pub fn from_text(text: &str) -> Option<Layout> {
        let mut lines = text.lines();
        if lines.next()? != HEADER {
            return None;
        }
        let mut screens = Vec::new();
        for line in lines.filter(|line| !line.trim().is_empty()) {
            let parts: Vec<&str> = line.split('\t').collect();
            let [id, identity, x, y, mirror_of] = parts[..] else {
                return None;
            };
            screens.push(Placed {
                id: id.parse().ok()?,
                identity: identity.to_string(),
                origin: (x.parse().ok()?, y.parse().ok()?),
                mirror_of: mirror_of.parse().ok()?,
            });
        }
        Some(Layout { screens })
    }

    /// The saved screens found among those online now (`now`): for each, its number now.
    /// A screen keeps its number when that number is still the same screen; otherwise the screen of the same
    /// identity not yet matched takes its place. Screens that are gone are left out.
    pub fn matched(&self, now: &[Placed]) -> Vec<(Placed, u32)> {
        // Each saved screen's number now, in the saved order.
        let mut found: Vec<Option<u32>> = vec![None; self.screens.len()];
        // Same number and identity first, so that a renumbered twin cannot take another's number.
        for (index, saved) in self.screens.iter().enumerate() {
            if now
                .iter()
                .any(|screen| screen.id == saved.id && screen.identity == saved.identity)
            {
                found[index] = Some(saved.id);
            }
        }
        for (index, saved) in self.screens.iter().enumerate() {
            if found[index].is_some() {
                continue;
            }
            let free = now.iter().find(|screen| {
                screen.identity == saved.identity && !found.contains(&Some(screen.id))
            });
            if let Some(screen) = free {
                found[index] = Some(screen.id);
            }
        }
        // The mirrored display's number now as well (0 when it is gone: the screen then stands on its own).
        let renumber = |old: u32| {
            self.screens
                .iter()
                .zip(&found)
                .find(|(placed, _)| placed.id == old)
                .and_then(|(_, id)| *id)
                .unwrap_or(0)
        };
        self.screens
            .iter()
            .zip(&found)
            .filter_map(|(placed, id)| {
                let mut placed = placed.clone();
                if placed.mirror_of != 0 {
                    placed.mirror_of = renumber(placed.mirror_of);
                }
                Some((placed, (*id)?))
            })
            .collect()
    }

    /// Whether the screens online now stand as saved (places and mirrors); screens that are gone are not counted.
    pub fn holds(&self, now: &[Placed]) -> bool {
        self.matched(now).iter().all(|(saved, id)| {
            now.iter()
                .find(|screen| screen.id == *id)
                .is_none_or(|screen| {
                    screen.mirror_of == saved.mirror_of
                    // A mirror's origin is its master's: only a screen on its own has a place of its own.
                    && (saved.mirror_of != 0 || screen.origin == saved.origin)
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: u32, identity: &str, origin: (i32, i32), mirror_of: u32) -> Placed {
        Placed {
            id,
            identity: identity.into(),
            origin,
            mirror_of,
        }
    }

    fn layout() -> Layout {
        Layout {
            screens: vec![
                Placed {
                    id: 1,
                    identity: "610-41012-0".into(),
                    origin: (0, 0),
                    mirror_of: 0,
                },
                Placed {
                    id: 3,
                    identity: "4268-41234-16843009".into(),
                    origin: (1512, -200),
                    mirror_of: 0,
                },
                Placed {
                    id: 5,
                    identity: "1552-9300-7".into(),
                    origin: (0, 0),
                    mirror_of: 1,
                },
            ],
        }
    }

    #[test]
    fn a_layout_reads_back_as_written() {
        let saved = layout();
        assert_eq!(Layout::from_text(&saved.to_text()), Some(saved));
        assert_eq!(Layout::from_text("something else\n1\t2\t3\t4\t5\n"), None);
        assert_eq!(Layout::from_text(&format!("{HEADER}\n1\tx\t0\n")), None);
        assert_eq!(
            Layout::from_text(&format!("{HEADER}\n")),
            Some(Layout::default())
        );
    }

    #[test]
    fn screens_are_found_again_by_number_then_by_identity() {
        let saved = layout();
        // The external screen came back as 7; the mirror's master kept its number; screen 5 is gone.
        let now = vec![
            screen(1, "610-41012-0", (0, 0), 0),
            screen(7, "4268-41234-16843009", (0, 0), 0),
        ];
        let matched = saved.matched(&now);
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[0].1, 1);
        assert_eq!(matched[1].1, 7);
        assert_eq!(matched[1].0.origin, (1512, -200));
        // A mirror whose master is gone stands on its own.
        let now = vec![screen(9, "1552-9300-7", (0, 0), 0)];
        let matched = saved.matched(&now);
        assert_eq!(matched.len(), 1);
        assert_eq!((matched[0].1, matched[0].0.mirror_of), (9, 0));
        // Renumbered master: the mirror follows it.
        let now = vec![
            screen(2, "610-41012-0", (0, 0), 0),
            screen(5, "1552-9300-7", (0, 0), 0),
        ];
        let matched = saved.matched(&now);
        assert_eq!(matched[1].0.mirror_of, 2);
    }

    #[test]
    fn a_number_taken_by_another_screen_is_not_reused() {
        let saved = Layout {
            screens: vec![
                Placed {
                    id: 2,
                    identity: "a".into(),
                    origin: (0, 0),
                    mirror_of: 0,
                },
                Placed {
                    id: 3,
                    identity: "b".into(),
                    origin: (1920, 0),
                    mirror_of: 0,
                },
            ],
        };
        // Screen "a" is now 3 and "b" is now 2.
        let now = vec![screen(3, "a", (0, 0), 0), screen(2, "b", (0, 0), 0)];
        let matched = saved.matched(&now);
        assert!(matched.contains(&(saved.screens[0].clone(), 3)));
        assert!(matched.contains(&(saved.screens[1].clone(), 2)));
    }

    #[test]
    fn the_layout_holds_only_when_places_and_mirrors_match() {
        let saved = layout();
        let now = |places: [((i32, i32), u32); 3]| {
            let [a, b, c] = places;
            vec![
                screen(1, "610-41012-0", a.0, a.1),
                screen(3, "4268-41234-16843009", b.0, b.1),
                screen(5, "1552-9300-7", c.0, c.1),
            ]
        };
        assert!(saved.holds(&now([((0, 0), 0), ((1512, -200), 0), ((0, 0), 1)])));
        // Still mirroring the virtual screen (number 9).
        assert!(!saved.holds(&now([((0, 0), 9), ((0, 0), 9), ((0, 0), 9)])));
        // Moved.
        assert!(!saved.holds(&now([((0, 0), 0), ((1920, 0), 0), ((0, 0), 1)])));
        // A mirror's own origin does not count.
        assert!(saved.holds(&now([((0, 0), 0), ((1512, -200), 0), ((5, 5), 1)])));
    }
}
