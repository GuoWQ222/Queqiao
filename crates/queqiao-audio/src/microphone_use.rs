//! The viewer's microphone on this PC beyond playing it (the agent, while it comes): the virtual microphone made this
//! PC's default microphone for the session and put back after ([`DefaultMicrophone`]), and the programs recording,
//! on it or on another microphone ([`MicrophoneUsers`], watched by [`MicrophoneWatch`]).
//!
//! Why the default: most programs record from the default microphone (calls, recorders, browsers' sites), so they hear
//! the viewer without anyone choosing the virtual microphone in each of them. A program already recording keeps the
//! microphone it opened; the watch finds those (recording elsewhere) for the viewer to say "restart it there".
//! Each system's own calls are in wasapi.rs (Windows' audio policy and audio sessions), pulse.rs (the default source,
//! the source outputs) and coreaudio.rs (the default input; whether a device records somewhere).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

/// What making the virtual microphone the default changed, to put back when the session ends (and, after an agent that
/// ended without doing so, from the record file it kept: [`DefaultMicrophone::to_record`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultMicrophone {
    /// The virtual microphone: Windows' endpoint id, PulseAudio's source name, the Mac's device UID.
    pub ours: String,
    /// Each role's default before it, as (role, id): Windows keeps three (0 console, 1 multimedia, 2 communications),
    /// the others one (0). A role whose default was ours already is not in it: nothing to put back there.
    pub before: Vec<(u8, String)>,
}

impl DefaultMicrophone {
    /// Whether it changed nothing (the virtual microphone was the default in every role already).
    pub fn is_empty(&self) -> bool {
        self.before.is_empty()
    }

    /// As a record file keeps it: "ours", a tab and the id; then a line of role, tab and id for each role.
    pub fn to_record(&self) -> String {
        let mut text = format!("ours\t{}\n", self.ours);
        for (role, id) in &self.before {
            text.push_str(&format!("{role}\t{id}\n"));
        }
        text
    }

    /// A record file's text back; None when it is not one (no "ours" line, or a line that is neither).
    pub fn from_record(text: &str) -> Option<DefaultMicrophone> {
        let mut made = DefaultMicrophone::default();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let (key, id) = line.split_once('\t')?;
            if id.is_empty() {
                return None;
            }
            match key {
                "ours" => made.ours = id.to_string(),
                role => made.before.push((role.parse().ok()?, id.to_string())),
            }
        }
        (!made.ours.is_empty()).then_some(made)
    }
}

/// The programs recording on this PC (not this one): on the virtual microphone (`listening`), and on another microphone
/// (`elsewhere`: the program and the microphone's name). A program's name is empty where the system does not say who
/// records (macOS: only that a device records). Sorted, each once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MicrophoneUsers {
    pub listening: Vec<String>,
    pub elsewhere: Vec<(String, String)>,
}

impl MicrophoneUsers {
    /// Sorted, each once (a program with several streams counts once), without Queqiao's own programs.
    pub(crate) fn tidy(mut self) -> MicrophoneUsers {
        self.listening.retain(|program| !queqiao(program));
        self.elsewhere.retain(|(program, _)| !queqiao(program));
        self.listening.sort();
        self.listening.dedup();
        self.elsewhere.sort();
        self.elsewhere.dedup();
        self
    }
}

/// A program of Queqiao's own (a viewer on this PC sends its microphone from here): no program of the person's to tell
/// of. PulseAudio names every Queqiao stream "Queqiao"; Windows gives the programs' file names.
fn queqiao(program: &str) -> bool {
    let program = program.to_lowercase();
    program == "queqiao" || program.starts_with("queqiao-")
}

/// How often the watch looks at who records.
const WATCH_EVERY: Duration = Duration::from_millis(1500);

/// Who records on this PC while the viewer's microphone comes: looked at on a thread of its own every
/// [`WATCH_EVERY`] (the session's loop is never held up by it), each change kept for [`MicrophoneWatch::take`]. Ends
/// when dropped.
pub struct MicrophoneWatch {
    stop: Arc<AtomicBool>,
    changes: mpsc::Receiver<MicrophoneUsers>,
    thread: Option<JoinHandle<()>>,
}

impl MicrophoneWatch {
    /// Watches the programs recording, `ours` being the virtual microphone's name (`VirtualMicrophone::microphone`).
    /// The first look is always a change.
    pub fn start(ours: String) -> MicrophoneWatch {
        MicrophoneWatch::looking(move || crate::device::microphone_users(&ours))
    }

    fn looking(
        look: impl Fn() -> Result<MicrophoneUsers, String> + Send + 'static,
    ) -> MicrophoneWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let (send, changes) = mpsc::channel();
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("microphone watch".into())
            .spawn(move || {
                let mut last: Option<MicrophoneUsers> = None;
                while !stopped.load(Ordering::SeqCst) {
                    // A look that fails (the sound system busy or restarting) changes nothing.
                    if let Ok(now) = look() {
                        let now = now.tidy();
                        if last.as_ref() != Some(&now) {
                            if send.send(now.clone()).is_err() {
                                return;
                            }
                            last = Some(now);
                        }
                    }
                    // In short steps, so that dropping the watch does not wait long.
                    let mut slept = Duration::ZERO;
                    while slept < WATCH_EVERY && !stopped.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(100));
                        slept += Duration::from_millis(100);
                    }
                }
            })
            .ok();
        MicrophoneWatch {
            stop,
            changes,
            thread,
        }
    }

    /// The newest change since the last call, if there was one.
    pub fn take(&self) -> Option<MicrophoneUsers> {
        self.changes.try_iter().last()
    }
}

impl Drop for MicrophoneWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DefaultMicrophone, MicrophoneUsers, MicrophoneWatch};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn a_record_comes_back_as_it_was_kept() {
        let made = DefaultMicrophone {
            ours: "{0.0.1.00000000}.{a1b2}".into(),
            before: vec![(0, "{0.0.1.00000000}.{c3d4}".into()), (2, "headset".into())],
        };
        assert_eq!(
            DefaultMicrophone::from_record(&made.to_record()),
            Some(made)
        );
        // Nothing changed: still a record (of nothing to put back).
        let nothing = DefaultMicrophone {
            ours: "queqiao_microphone.monitor".into(),
            before: Vec::new(),
        };
        assert!(nothing.is_empty());
        assert_eq!(
            DefaultMicrophone::from_record(&nothing.to_record()),
            Some(nothing)
        );
        // Not records: empty, no "ours", a line that is neither, a role that is no number, an empty id.
        for text in [
            "",
            "0\tmicrophone\n",
            "ours\tcable\nsomething\n",
            "ours\tcable\nconsole\tmic\n",
            "ours\t\n",
        ] {
            assert_eq!(DefaultMicrophone::from_record(text), None, "{text:?}");
        }
    }

    #[test]
    fn users_are_sorted_and_each_once() {
        let users = MicrophoneUsers {
            listening: vec!["Zoom".into(), "Teams".into(), "Zoom".into()],
            elsewhere: vec![
                ("WeChat".into(), "Microphone (Realtek)".into()),
                ("WeChat".into(), "Microphone (Realtek)".into()),
                ("queqiao-viewer".into(), "Microphone (Realtek)".into()),
                ("Queqiao".into(), "Built-in Audio".into()),
            ],
        }
        .tidy();
        assert_eq!(users.listening, vec!["Teams", "Zoom"]);
        assert_eq!(users.elsewhere.len(), 1);
        // Not Queqiao's own: a name that only starts so.
        assert!(!super::queqiao("queqiao_audio-1f2e"));
    }

    /// The watch says the first look and each change, not looks that changed nothing or failed; dropped, it stops.
    #[test]
    fn the_watch_says_changes_only() {
        let looks = Arc::new(AtomicUsize::new(0));
        let counted = looks.clone();
        let watch = MicrophoneWatch::looking(move || {
            let n = counted.fetch_add(1, Ordering::SeqCst);
            match n {
                0 | 1 => Ok(MicrophoneUsers::default()),
                2 => Err("busy".into()),
                _ => Ok(MicrophoneUsers {
                    listening: vec!["Teams".into()],
                    elsewhere: Vec::new(),
                }),
            }
        });
        let started = Instant::now();
        let mut seen = Vec::new();
        while seen.len() < 2 && started.elapsed() < Duration::from_secs(20) {
            if let Some(change) = watch.take() {
                seen.push(change);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[0].listening.is_empty());
        assert_eq!(seen[1].listening, vec!["Teams"]);
        drop(watch);
        let after = looks.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1700));
        assert_eq!(
            looks.load(Ordering::SeqCst),
            after,
            "it looked after it was dropped"
        );
    }
}
