//! A virtual screen's description as one word on a command line or a line on a pipe (macOS: the parent hands it to
//! the helper process that holds the screen; see mac.rs). Plain code, so tested on every system.
//!
//! The form: numbers separated by commas, `id,width,height,refresh,width_mm,height_mm,hidpi` and then three more
//! (`width,height,refresh`) for each further mode, e.g. `1,2560,1440,60,597,336,1,1920,1080,60`.

/// A virtual screen to make: its id, preferred mode, physical size, HiDPI, further modes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spec {
    pub id: u32,
    /// Width, height (pixels), refresh rate (Hz).
    pub preferred: (u32, u32, u32),
    pub size_mm: (u32, u32),
    pub hidpi: bool,
    pub extra: Vec<(u32, u32, u32)>,
}

/// At most this many further modes (as MonitorConfig keeps).
const MAX_EXTRA: usize = 16;

impl Spec {
    pub fn to_word(&self) -> String {
        let mut numbers = vec![
            self.id,
            self.preferred.0,
            self.preferred.1,
            self.preferred.2,
            self.size_mm.0,
            self.size_mm.1,
            u32::from(self.hidpi),
        ];
        for (width, height, refresh) in self.extra.iter().take(MAX_EXTRA) {
            numbers.extend([*width, *height, *refresh]);
        }
        numbers
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }

    /// None when it is not one (missing or extra numbers, not a number, HiDPI other than 0 or 1).
    pub fn parse(word: &str) -> Option<Spec> {
        let numbers: Vec<u32> = word
            .trim()
            .split(',')
            .map(|part| part.trim().parse().ok())
            .collect::<Option<_>>()?;
        if numbers.len() < 7
            || !(numbers.len() - 7).is_multiple_of(3)
            || numbers.len() > 7 + 3 * MAX_EXTRA
        {
            return None;
        }
        let hidpi = match numbers[6] {
            0 => false,
            1 => true,
            _ => return None,
        };
        Some(Spec {
            id: numbers[0],
            preferred: (numbers[1], numbers[2], numbers[3]),
            size_mm: (numbers[4], numbers[5]),
            hidpi,
            extra: numbers[7..]
                .as_chunks::<3>()
                .0
                .iter()
                .map(|[width, height, refresh]| (*width, *height, *refresh))
                .collect(),
        })
    }
}

/// What the helper says on its output, one line each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// The screen is made and online: its display id and how many modes it was given.
    Ready { display: u32, modes: u32 },
    /// New modes taken: how many.
    Taken { modes: u32 },
    /// Something failed: why.
    Failed(String),
    /// macOS ended the screen itself (its termination handler ran).
    Ended,
}

impl Said {
    pub fn to_line(&self) -> String {
        match self {
            Said::Ready { display, modes } => format!("ready {display} {modes}"),
            Said::Taken { modes } => format!("taken {modes}"),
            Said::Failed(why) => format!("failed {}", why.replace('\n', " ")),
            Said::Ended => "ended".into(),
        }
    }

    pub fn parse(line: &str) -> Option<Said> {
        let line = line.trim_end();
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let number = |text: &str| text.trim().parse::<u32>().ok();
        match word {
            "ready" => {
                let (display, modes) = rest.split_once(' ')?;
                Some(Said::Ready {
                    display: number(display)?,
                    modes: number(modes)?,
                })
            }
            "taken" => Some(Said::Taken {
                modes: number(rest)?,
            }),
            "failed" => Some(Said::Failed(rest.to_string())),
            "ended" if rest.is_empty() => Some(Said::Ended),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_reads_back_as_written() {
        let spec = Spec {
            id: 1,
            preferred: (2560, 1440, 60),
            size_mm: (597, 336),
            hidpi: true,
            extra: vec![(1920, 1080, 60), (1280, 720, 30)],
        };
        assert_eq!(
            spec.to_word(),
            "1,2560,1440,60,597,336,1,1920,1080,60,1280,720,30"
        );
        assert_eq!(Spec::parse(&spec.to_word()), Some(spec));
        let plain = Spec {
            id: 7,
            preferred: (1920, 1080, 60),
            size_mm: (508, 286),
            hidpi: false,
            extra: Vec::new(),
        };
        assert_eq!(Spec::parse(&plain.to_word()), Some(plain));
    }

    #[test]
    fn a_damaged_spec_is_refused() {
        assert_eq!(Spec::parse(""), None);
        assert_eq!(Spec::parse("1,2560,1440,60,597,336"), None);
        assert_eq!(Spec::parse("1,2560,1440,60,597,336,1,1920"), None);
        assert_eq!(Spec::parse("1,2560,1440,60,597,336,2"), None);
        assert_eq!(Spec::parse("1,2560,x,60,597,336,1"), None);
        assert_eq!(Spec::parse("1,2560,-1,60,597,336,1"), None);
        let too_many = format!("1,2560,1440,60,597,336,1{}", ",800,600,60".repeat(17));
        assert_eq!(Spec::parse(&too_many), None);
    }

    #[test]
    fn the_helpers_lines_read_back() {
        for said in [
            Said::Ready {
                display: 3,
                modes: 4,
            },
            Said::Taken { modes: 2 },
            Said::Failed("macOS did not take the modes".into()),
            Said::Ended,
        ] {
            assert_eq!(Said::parse(&said.to_line()), Some(said));
        }
        assert_eq!(
            Said::parse("failed two\nlines"),
            Some(Said::Failed("two\nlines".into()))
        );
        assert_eq!(
            Said::parse(&Said::Failed("two\nlines".into()).to_line()),
            Some(Said::Failed("two lines".into()))
        );
        assert_eq!(Said::parse("ready 3"), None);
        assert_eq!(Said::parse("something else"), None);
    }
}
