//! A virtual screen kept the only one while the system settles (Super Screen on macOS and Windows). Plain code over
//! two calls, so tested on every system.
//!
//! Learnt on Windows (2026-11-30): a moment after the virtual screen was made the only one, the system may turn the
//! PC's own screens on again as it finishes setting the new one up. So the arrangement is looked at for a while and
//! made again each time another screen comes on, until none has for a quiet spell.

use std::time::{Duration, Instant};

/// How long to watch, how long a quiet spell is, how often to look, and how often to make it again at most.
#[derive(Clone, Copy, Debug)]
pub struct Settle {
    pub total: Duration,
    pub quiet: Duration,
    pub step: Duration,
    pub most: u32,
}

impl Default for Settle {
    /// As on Windows: up to 6 s, quiet for 1.5 s, looked at every 100 ms, made again at most 5 times.
    fn default() -> Settle {
        Settle {
            total: Duration::from_secs(6),
            quiet: Duration::from_millis(1500),
            step: Duration::from_millis(100),
            most: 5,
        }
    }
}

/// Watches `others_on` (whether another screen shows anything but the virtual one; an error: not known now) and calls
/// `again` (make the virtual screen the only one) whenever it is true. How many times it was made again; an error when
/// other screens stay on at the end, or `again` fails.
pub fn keep_only(
    settle: Settle,
    mut others_on: impl FnMut() -> Result<bool, String>,
    mut again: impl FnMut() -> Result<(), String>,
) -> Result<u32, String> {
    let started = Instant::now();
    let mut quiet_since = Instant::now();
    let mut times = 0u32;
    while started.elapsed() < settle.total {
        match others_on() {
            Ok(true) if times < settle.most => {
                times += 1;
                again()?;
                quiet_since = Instant::now();
            }
            Ok(true) => break,
            Ok(false) if quiet_since.elapsed() >= settle.quiet => break,
            // Not on now, or the configuration changing in between: looked at again.
            _ => {}
        }
        std::thread::sleep(settle.step);
    }
    if others_on().unwrap_or(false) {
        return Err(if cfg!(windows) {
            format!(
                "Windows kept this PC's own screens on beside the virtual screen ({times} times made the only one again)"
            )
        } else {
            format!(
                "this Mac's own screens stayed on beside the virtual screen ({times} times made the only one again)"
            )
        });
    }
    Ok(times)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn quick() -> Settle {
        Settle {
            total: Duration::from_millis(200),
            quiet: Duration::from_millis(20),
            step: Duration::from_millis(1),
            most: 3,
        }
    }

    #[test]
    fn a_screen_that_comes_back_once_is_put_off_again() {
        // On at the second look only.
        let looks = Cell::new(0);
        let again = Cell::new(0);
        let result = keep_only(
            quick(),
            || {
                looks.set(looks.get() + 1);
                Ok(looks.get() == 2)
            },
            || {
                again.set(again.get() + 1);
                Ok(())
            },
        );
        assert_eq!(result, Ok(1));
        assert_eq!(again.get(), 1);
    }

    #[test]
    fn a_screen_that_keeps_coming_back_fails_after_the_most() {
        let again = Cell::new(0);
        let result = keep_only(
            quick(),
            || Ok(true),
            || {
                again.set(again.get() + 1);
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(again.get(), 3);
    }

    #[test]
    fn quiet_from_the_start_ends_soon_and_a_failure_to_rearrange_is_told() {
        let started = Instant::now();
        assert_eq!(keep_only(quick(), || Ok(false), || Ok(())), Ok(0));
        assert!(started.elapsed() < Duration::from_millis(150));
        assert_eq!(
            keep_only(quick(), || Ok(true), || Err("refused".into())),
            Err("refused".into())
        );
    }
}
