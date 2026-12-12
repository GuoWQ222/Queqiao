//! The session loop's watchdog, and the viewer's own session log (`viewer_details.log` in Queqiao's data folder).
//!
//! A person's viewer stopped taking clicks for seconds at a time after Super Screen came on (2026-12-02): the agent
//! heard nothing from it for up to 8.5 s, and the viewer kept no record of what it was doing. The session loop handles
//! window events (every button), the network's events, decoding and showing pictures, one after another: one step that
//! blocks stops all of them. Each step marks itself here ([`Watchdog::step`]); a thread of its own looks every CHECK,
//! and a step that has gone on for STUCK is written to the log at once (and every STUCK_AGAIN after, while it lasts),
//! then how long it took in all once it ends. The lines are written as they happen, so a viewer that had to be ended
//! by force still leaves them. The initial path diagnostics and the final report use [`Watchdog::write_lines`].

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A step that has gone on this long is written down.
const STUCK: Duration = Duration::from_millis(1000);
/// And again this often while it lasts.
const STUCK_AGAIN: Duration = Duration::from_secs(5);
/// How often the watchdog looks.
const CHECK: Duration = Duration::from_millis(200);
/// The log keeps about this much: whole sessions dropped from the front.
const KEPT: usize = 512 * 1024;

#[derive(Clone, Copy)]
struct Step {
    name: &'static str,
    /// A number that tells the step apart (a menu item's id, a message's kind), 0 for none.
    detail: u32,
    since: Instant,
    /// When it was last written down as stuck.
    told: Option<Instant>,
}

struct Shared {
    started: Instant,
    step: Mutex<Step>,
    stop: AtomicBool,
    file: Mutex<Option<std::fs::File>>,
}

impl Shared {
    fn write(&self, line: &str) {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(file) = file.as_mut() {
            let _ = file.write_all(format!("{line}\r\n").as_bytes());
            let _ = file.flush();
        }
    }

    fn describe(&self, step: &Step) -> String {
        if step.detail == 0 {
            step.name.to_string()
        } else {
            format!("{} ({:#x})", step.name, step.detail)
        }
    }

    fn at(&self, when: Instant) -> u128 {
        when.saturating_duration_since(self.started).as_millis()
    }
}

pub(crate) struct Watchdog {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The viewer's session log, `None` where there is no data folder.
fn log_path() -> Option<PathBuf> {
    let folder = queqiao_account::data_folder().ok()?;
    Some(folder.join(if cfg!(feature = "test-switches") {
        "viewer_details.test.log"
    } else {
        "viewer_details.log"
    }))
}

/// The log kept to about KEPT: whole sessions ("=== " lines) dropped from the front.
fn trimmed(mut text: String) -> String {
    while text.len() > KEPT {
        match text.get(3..).and_then(|rest| rest.find("=== ")) {
            Some(next) => {
                text.drain(..next + 3);
            }
            None => {
                text.clear();
            }
        }
    }
    text
}

impl Watchdog {
    /// A session's watchdog: its first line `=== <header>` in the log, its thread started.
    pub(crate) fn start(header: &str, started: Instant) -> Watchdog {
        let file = log_path().and_then(|path| {
            if let Ok(text) = std::fs::read_to_string(&path)
                && text.len() > KEPT
            {
                let _ = std::fs::write(&path, trimmed(text));
            }
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok()
        });
        let shared = Arc::new(Shared {
            started,
            step: Mutex::new(Step {
                name: "starting",
                detail: 0,
                since: Instant::now(),
                told: None,
            }),
            stop: AtomicBool::new(false),
            file: Mutex::new(file),
        });
        shared.write(&format!("=== {header}"));
        let watching = shared.clone();
        let thread = std::thread::Builder::new()
            .name("queqiao-viewer-watchdog".into())
            .spawn(move || {
                while !watching.stop.load(Ordering::Relaxed) {
                    std::thread::sleep(CHECK);
                    let now = Instant::now();
                    let stuck = {
                        let mut step = watching
                            .step
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let due = match step.told {
                            None => now.saturating_duration_since(step.since) >= STUCK,
                            Some(told) => now.saturating_duration_since(told) >= STUCK_AGAIN,
                        };
                        if due {
                            step.told = Some(now);
                            Some(*step)
                        } else {
                            None
                        }
                    };
                    if let Some(step) = stuck {
                        watching.write(&format!(
                            "{} ms: the session loop is stuck in {}: {} ms so far",
                            watching.at(now),
                            watching.describe(&step),
                            now.saturating_duration_since(step.since).as_millis()
                        ));
                    }
                }
            })
            .ok();
        Watchdog { shared, thread }
    }

    /// The session loop starts `name` (`detail`: what tells it apart, 0 for nothing). A step written down as stuck is
    /// written again with how long it took in all.
    pub(crate) fn step(&self, name: &'static str, detail: u32) {
        let now = Instant::now();
        let ended = {
            let mut step = self
                .shared
                .step
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let ended = step.told.map(|_| *step);
            *step = Step {
                name,
                detail,
                since: now,
                told: None,
            };
            ended
        };
        if let Some(ended) = ended {
            self.shared.write(&format!(
                "{} ms: the session loop was stuck in {} for {} ms in all",
                self.shared.at(now),
                self.shared.describe(&ended),
                now.saturating_duration_since(ended.since).as_millis()
            ));
        }
    }

    /// A line in the log now.
    pub(crate) fn note(&self, line: &str) {
        self.shared
            .write(&format!("{} ms: {line}", self.shared.at(Instant::now())));
    }

    /// Write this portion of the session report under one lock and flush.
    pub(crate) fn write_lines(&self, lines: &[String]) {
        let mut file = self
            .shared
            .file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(file) = file.as_mut() {
            let mut out = std::io::BufWriter::new(file);
            for line in lines {
                let _ = writeln!(out, "{line}\r");
            }
            let _ = out.flush();
        }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_sessions_are_dropped_from_the_front() {
        let session = |n: usize| format!("=== session {n}\r\n{}\r\n", "x".repeat(200 * 1024));
        let text: String = (0..4).map(session).collect();
        let kept = trimmed(text);
        assert!(kept.len() <= KEPT);
        assert!(kept.starts_with("=== session 2"));
        assert!(kept.contains("=== session 3"));
        // Small logs stay as they are.
        assert_eq!(trimmed("=== a\r\nb\r\n".into()), "=== a\r\nb\r\n");
    }

    #[test]
    fn a_step_that_blocks_is_written_down_and_how_long_it_took() {
        let started = Instant::now();
        let shared = Arc::new(Shared {
            started,
            step: Mutex::new(Step {
                name: "decode",
                detail: 0,
                since: started,
                told: None,
            }),
            stop: AtomicBool::new(false),
            file: Mutex::new(None),
        });
        let watchdog = Watchdog {
            shared: shared.clone(),
            thread: None,
        };
        // The watchdog's look (as its thread does): written down once past STUCK, not before.
        let look = |now: Instant| {
            let mut step = shared.step.lock().unwrap();
            let due = match step.told {
                None => now.saturating_duration_since(step.since) >= STUCK,
                Some(told) => now.saturating_duration_since(told) >= STUCK_AGAIN,
            };
            if due {
                step.told = Some(now);
            }
            due
        };
        assert!(!look(started + Duration::from_millis(500)));
        assert!(look(started + Duration::from_millis(1200)));
        assert!(!look(started + Duration::from_millis(2000)));
        assert!(look(started + Duration::from_millis(6300)));
        // The next step: the stuck one ends (told), the new one starts fresh.
        watchdog.step("show", 0);
        let step = *shared.step.lock().unwrap();
        assert_eq!(step.name, "show");
        assert!(step.told.is_none());
    }
}
