//! That PC's speakers as a session muted them (`Command::MuteSpeakers`). Only a mute the session made is undone (the
//! security check of 2026-11-29, L-2: the person's own mute stays, the PC locked or not). When the session ends, however
//! it ends, they go back to how the person left them, or stay muted the way the person's own volume control undoes when
//! the viewer asked (`Command::RestoreSpeakersAfter(false)`). Before 2026-12-08 a session that an error ended early (a
//! capture that failed, a display mode refused) skipped that and left them muted.
//!
//! An output Queqiao muted is noted in the data folder (`speakers_left_muted.txt`, by [`queqiao_audio::output_key`])
//! until Queqiao puts it back: a later session that finds it still muted counts that mute as Queqiao's, not the
//! person's, so its unmute (or end) plays the speakers again. Before 2026-12-08 it counted as the person's: a viewer
//! that had asked them to stay muted after a session and unmuted them in the next heard nothing, and neither did that
//! PC (a user's report; the capture follows the speakers back, whose loopback is silence while muted).

use std::path::PathBuf;
use std::sync::Mutex;

/// The note's file in the data folder: one output's key a line.
const NOTE: &str = "speakers_left_muted.txt";

/// One session at a time reads and writes the note.
static NOTE_LOCK: Mutex<()> = Mutex::new(());

/// The sound system's calls: a stand-in in the tests.
struct Calls {
    set_mute: fn(Option<&str>, bool) -> Result<bool, String>,
    restore_mute: fn(Option<&str>, bool) -> Result<(), String>,
    leave_muted: fn(Option<&str>) -> Result<(), String>,
    output_key: fn(Option<&str>) -> Result<String, String>,
}

const SYSTEM: Calls = Calls {
    set_mute: queqiao_audio::set_mute,
    restore_mute: queqiao_audio::restore_mute,
    leave_muted: queqiao_audio::leave_muted,
    output_key: queqiao_audio::output_key,
};

/// The speakers as this session left them so far: what [`MutedSpeakers::end`] does when the session ends, or, when it
/// ends another way (an error leaves it early), the drop.
pub(crate) struct MutedSpeakers {
    device: Option<String>,
    /// Whether they were muted by the person before this session first muted them: `Some` while its mute lasts.
    before: Option<bool>,
    /// The output's key while it is muted by Queqiao and noted so.
    noted: Option<String>,
    /// Put back when the session ends (the viewer's "restore that PC's sound settings when the session ends", on unless
    /// it says otherwise); off, they stay muted after it.
    pub(crate) restore_after: bool,
    /// The note's file (None: no data folder, nothing noted).
    note: Option<PathBuf>,
    calls: &'static Calls,
}

impl MutedSpeakers {
    /// The speakers of `device` (None: the default), not muted by this session yet.
    pub(crate) fn new(device: Option<String>) -> Self {
        let note = queqiao_core::config_folder()
            .ok()
            .map(|folder| folder.join(NOTE));
        Self::with(device, note, &SYSTEM)
    }

    fn with(device: Option<String>, note: Option<PathBuf>, calls: &'static Calls) -> Self {
        MutedSpeakers {
            device,
            before: None,
            noted: None,
            restore_after: true,
            note,
            calls,
        }
    }

    /// Mutes them (the viewer asked): the first mute's "muted before" is the one kept for the end, unless the mute it
    /// found is one Queqiao left (module doc).
    pub(crate) fn mute(&mut self) -> Result<(), String> {
        let device = self.device.as_deref();
        let first = self.before.is_none();
        // Read before the mute: on Linux a session's mute makes another output the default.
        let key = if first {
            (self.calls.output_key)(device)
                .ok()
                .filter(|key| !key.is_empty() && !key.contains(['\r', '\n']))
        } else {
            None
        };
        let before = (self.calls.set_mute)(device, true)?;
        if first {
            let queqiao_s = !before || key.as_deref().is_some_and(|key| self.is_noted(key));
            self.before = Some(!queqiao_s);
            if queqiao_s && let Some(key) = key {
                self.set_noted(&key, true);
                self.noted = Some(key);
            }
        }
        Ok(())
    }

    /// Whether this session has them muted now.
    pub(crate) fn muted_here(&self) -> bool {
        self.before.is_some()
    }

    /// Undoes this session's mute (the viewer unmuted): false when it made none, and then nothing changes.
    pub(crate) fn unmute(&mut self) -> bool {
        match self.before.take() {
            Some(before) => {
                let restored = (self.calls.restore_mute)(self.device.as_deref(), before);
                self.put_back(restored.is_ok());
                true
            }
            None => false,
        }
    }

    /// The note after the speakers were put back (`done`: they were): no longer Queqiao's mute.
    fn put_back(&mut self, done: bool) {
        if let Some(key) = self.noted.take()
            && done
        {
            self.set_noted(&key, false);
        }
    }

    fn is_noted(&self, key: &str) -> bool {
        let _lock = NOTE_LOCK.lock();
        self.note
            .as_ref()
            .and_then(|note| std::fs::read_to_string(note).ok())
            .is_some_and(|text| text.lines().any(|line| line == key))
    }

    fn set_noted(&self, key: &str, on: bool) {
        let Some(note) = &self.note else {
            return;
        };
        let _lock = NOTE_LOCK.lock();
        let text = std::fs::read_to_string(note).unwrap_or_default();
        let mut keys: Vec<&str> = text
            .lines()
            .filter(|line| !line.is_empty() && *line != key)
            .collect();
        if on {
            keys.push(key);
        }
        if keys.is_empty() {
            let _ = std::fs::remove_file(note);
        } else {
            let _ = std::fs::write(note, keys.join("\n") + "\n");
        }
    }

    /// The session ends: the speakers back to how the person left them, or left muted as the viewer asked. The line for
    /// the session's log; None when this session has no mute (then nothing changes).
    pub(crate) fn end(&mut self) -> Option<String> {
        let before = self.before.take()?;
        let device = self.device.as_deref();
        Some(if self.restore_after {
            let restored = (self.calls.restore_mute)(device, before);
            let line = format!(
                "speakers: put back (muted: {before}){}",
                if restored.is_ok() { "" } else { " - failed" }
            );
            self.put_back(restored.is_ok());
            line
        } else {
            // Muted the way the person's own volume control undoes (on Linux the session's mute is a routing, which
            // must not outlive it).
            let left = (self.calls.leave_muted)(device);
            // Still Queqiao's mute: the note stays for the next session.
            self.noted = None;
            format!(
                "speakers: left muted, as the viewer asked (muted before the session: {before}){}",
                match left {
                    Ok(()) => String::new(),
                    Err(error) => format!(" - failed: {error}"),
                }
            )
        })
    }
}

impl Drop for MutedSpeakers {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::{Calls, MutedSpeakers};

    thread_local! {
        // The stand-in speakers: muted or not, and the calls made to them.
        static MUTED: Cell<bool> = const { Cell::new(false) };
        static FAIL: Cell<bool> = const { Cell::new(false) };
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn set(device: Option<&str>, mute: bool) -> Result<bool, String> {
        if FAIL.with(Cell::get) {
            return Err("no speakers".into());
        }
        CALLS.with(|calls| calls.borrow_mut().push(format!("set {device:?} {mute}")));
        Ok(MUTED.with(|muted| muted.replace(mute)))
    }

    fn restore(device: Option<&str>, muted: bool) -> Result<(), String> {
        CALLS.with(|calls| {
            calls
                .borrow_mut()
                .push(format!("restore {device:?} {muted}"))
        });
        MUTED.with(|now| now.set(muted));
        Ok(())
    }

    fn leave(device: Option<&str>) -> Result<(), String> {
        CALLS.with(|calls| calls.borrow_mut().push(format!("leave {device:?}")));
        Ok(())
    }

    fn key(device: Option<&str>) -> Result<String, String> {
        Ok(format!("key of {device:?}"))
    }

    const STAND_IN: Calls = Calls {
        set_mute: set,
        restore_mute: restore,
        leave_muted: leave,
        output_key: key,
    };

    /// A note file of the test's own (the tests run side by side), none yet.
    fn fresh_note() -> PathBuf {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let note = std::env::temp_dir().join(format!(
            "queqiao-speakers-test-{}-{}.txt",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&note);
        note
    }

    fn noted(note: &Path) -> String {
        std::fs::read_to_string(note).unwrap_or_default()
    }

    /// Fresh stand-in speakers, muted or not by the person: the calls made by what `run` does.
    fn calls_of(muted_by_the_person: bool, run: impl FnOnce()) -> Vec<String> {
        MUTED.with(|muted| muted.set(muted_by_the_person));
        FAIL.with(|fail| fail.set(false));
        CALLS.with(|calls| calls.borrow_mut().clear());
        run();
        CALLS.with(|calls| calls.borrow_mut().drain(..).collect())
    }

    fn speakers() -> MutedSpeakers {
        MutedSpeakers::with(Some("Speakers".into()), None, &STAND_IN)
    }

    fn speakers_noted_in(note: &Path) -> MutedSpeakers {
        MutedSpeakers::with(Some("Speakers".into()), Some(note.to_path_buf()), &STAND_IN)
    }

    #[test]
    fn a_session_that_ends_early_puts_its_mute_back() {
        // The error path: the session's state is dropped without its end.
        let calls = calls_of(false, || {
            let mut speakers = speakers();
            speakers.mute().unwrap();
            drop(speakers);
        });
        assert_eq!(
            calls,
            [
                "set Some(\"Speakers\") true",
                "restore Some(\"Speakers\") false"
            ]
        );
        assert!(!MUTED.with(Cell::get));
    }

    #[test]
    fn the_end_puts_back_the_state_before_the_first_mute_once() {
        let calls = calls_of(false, || {
            let mut speakers = speakers();
            speakers.mute().unwrap();
            speakers.mute().unwrap();
            assert!(speakers.muted_here());
            let line = speakers.end().unwrap();
            assert_eq!(line, "speakers: put back (muted: false)");
            assert!(!speakers.muted_here());
        });
        // Nothing more when it is dropped after the end.
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2], "restore Some(\"Speakers\") false");
    }

    #[test]
    fn a_person_s_own_mute_stays() {
        let calls = calls_of(true, || {
            let mut speakers = speakers();
            speakers.mute().unwrap();
        });
        assert_eq!(calls[1], "restore Some(\"Speakers\") true");
        assert!(MUTED.with(Cell::get));
        // Never muted from here: an unmute and the end change nothing.
        let calls = calls_of(true, || {
            let mut speakers = speakers();
            assert!(!speakers.unmute());
            assert_eq!(speakers.end(), None);
        });
        assert!(calls.is_empty());
    }

    #[test]
    fn unmuted_from_the_viewer_nothing_is_left_for_the_end() {
        let calls = calls_of(false, || {
            let mut speakers = speakers();
            speakers.mute().unwrap();
            assert!(speakers.unmute());
        });
        assert_eq!(
            calls,
            [
                "set Some(\"Speakers\") true",
                "restore Some(\"Speakers\") false"
            ]
        );
    }

    #[test]
    fn asked_to_stay_muted_they_stay_muted_however_the_session_ends() {
        for early in [false, true] {
            let calls = calls_of(false, || {
                let mut speakers = speakers();
                speakers.restore_after = false;
                speakers.mute().unwrap();
                if !early {
                    let line = speakers.end().unwrap();
                    assert!(line.starts_with("speakers: left muted"), "{line}");
                }
            });
            assert_eq!(
                calls,
                ["set Some(\"Speakers\") true", "leave Some(\"Speakers\")"]
            );
        }
    }

    #[test]
    fn a_mute_left_on_is_queqiao_s_in_the_next_session_and_its_unmute_plays_them() {
        // The user's report of 2026-12-08: muted, asked to stay muted after the session; the next session's viewer
        // mutes again (its box is still ticked), then unticks it.
        let note = fresh_note();
        calls_of(false, || {
            let mut speakers = speakers_noted_in(&note);
            speakers.restore_after = false;
            speakers.mute().unwrap();
            speakers.end().unwrap();
        });
        assert!(MUTED.with(Cell::get));
        assert_eq!(noted(&note), "key of Some(\"Speakers\")\n");
        let calls = calls_of(true, || {
            let mut speakers = speakers_noted_in(&note);
            speakers.mute().unwrap();
            assert!(speakers.unmute());
        });
        assert_eq!(
            calls,
            [
                "set Some(\"Speakers\") true",
                "restore Some(\"Speakers\") false"
            ]
        );
        assert!(!MUTED.with(Cell::get));
        assert!(!note.exists(), "{}", noted(&note));
    }

    #[test]
    fn the_note_lasts_while_queqiao_s_mute_does() {
        let note = fresh_note();
        // Put back at the end: no note left.
        calls_of(false, || {
            let mut speakers = speakers_noted_in(&note);
            speakers.mute().unwrap();
            assert_eq!(noted(&note), "key of Some(\"Speakers\")\n");
            assert_eq!(speakers.end().unwrap(), "speakers: put back (muted: false)");
        });
        assert!(!note.exists());
        // An agent that stopped mid-session (no end, no drop): the next session's end puts them back.
        calls_of(false, || {
            let mut speakers = speakers_noted_in(&note);
            speakers.mute().unwrap();
            std::mem::forget(speakers);
        });
        let calls = calls_of(true, || {
            let mut speakers = speakers_noted_in(&note);
            speakers.mute().unwrap();
        });
        assert_eq!(calls[1], "restore Some(\"Speakers\") false");
        assert!(!note.exists());
    }

    #[test]
    fn a_person_s_own_mute_is_not_noted_and_another_output_s_note_stays() {
        let note = fresh_note();
        std::fs::write(&note, "key of Some(\"Headphones\")\n").unwrap();
        let calls = calls_of(true, || {
            let mut speakers = speakers_noted_in(&note);
            speakers.mute().unwrap();
            assert!(speakers.unmute());
        });
        assert_eq!(calls[1], "restore Some(\"Speakers\") true");
        assert!(MUTED.with(Cell::get));
        assert_eq!(noted(&note), "key of Some(\"Headphones\")\n");
        let _ = std::fs::remove_file(&note);
    }

    #[test]
    fn a_mute_that_failed_leaves_nothing_to_undo() {
        let calls = calls_of(false, || {
            let mut speakers = speakers();
            FAIL.with(|fail| fail.set(true));
            assert!(speakers.mute().is_err());
            assert!(!speakers.muted_here());
        });
        assert!(calls.is_empty());
    }
}
