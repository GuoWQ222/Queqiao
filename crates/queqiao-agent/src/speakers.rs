//! That PC's speakers as a session muted them (`Command::MuteSpeakers`). Only a mute the session made is undone (the
//! security check of 2026-11-29, L-2: the person's own mute stays, the PC locked or not). When the session ends, however
//! it ends, they go back to how the person left them, or stay muted the way the person's own volume control undoes when
//! the viewer asked (`Command::RestoreSpeakersAfter(false)`). Before 2026-12-08 a session that an error ended early (a
//! capture that failed, a display mode refused) skipped that and left them muted.

/// The sound system's calls: a stand-in in the tests.
struct Calls {
    set_mute: fn(Option<&str>, bool) -> Result<bool, String>,
    restore_mute: fn(Option<&str>, bool) -> Result<(), String>,
    leave_muted: fn(Option<&str>) -> Result<(), String>,
}

const SYSTEM: Calls = Calls {
    set_mute: queqiao_audio::set_mute,
    restore_mute: queqiao_audio::restore_mute,
    leave_muted: queqiao_audio::leave_muted,
};

/// The speakers as this session left them so far: what [`MutedSpeakers::end`] does when the session ends, or, when it
/// ends another way (an error leaves it early), the drop.
pub(crate) struct MutedSpeakers {
    device: Option<String>,
    /// Whether they were muted before this session first muted them: `Some` while its mute lasts.
    before: Option<bool>,
    /// Put back when the session ends (the viewer's "restore that PC's sound settings when the session ends", on unless
    /// it says otherwise); off, they stay muted after it.
    pub(crate) restore_after: bool,
    calls: &'static Calls,
}

impl MutedSpeakers {
    /// The speakers of `device` (None: the default), not muted by this session yet.
    pub(crate) fn new(device: Option<String>) -> Self {
        Self::with(device, &SYSTEM)
    }

    fn with(device: Option<String>, calls: &'static Calls) -> Self {
        MutedSpeakers {
            device,
            before: None,
            restore_after: true,
            calls,
        }
    }

    /// Mutes them (the viewer asked): the first mute's "muted before" is the one kept for the end.
    pub(crate) fn mute(&mut self) -> Result<(), String> {
        let before = (self.calls.set_mute)(self.device.as_deref(), true)?;
        self.before.get_or_insert(before);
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
                let _ = (self.calls.restore_mute)(self.device.as_deref(), before);
                true
            }
            None => false,
        }
    }

    /// The session ends: the speakers back to how the person left them, or left muted as the viewer asked. The line for
    /// the session's log; None when this session has no mute (then nothing changes).
    pub(crate) fn end(&mut self) -> Option<String> {
        let before = self.before.take()?;
        let device = self.device.as_deref();
        Some(if self.restore_after {
            let restored = (self.calls.restore_mute)(device, before);
            format!(
                "speakers: put back (muted: {before}){}",
                if restored.is_ok() { "" } else { " - failed" }
            )
        } else {
            // Muted the way the person's own volume control undoes (on Linux the session's mute is a routing, which
            // must not outlive it).
            let left = (self.calls.leave_muted)(device);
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

    const STAND_IN: Calls = Calls {
        set_mute: set,
        restore_mute: restore,
        leave_muted: leave,
    };

    /// Fresh stand-in speakers, muted or not by the person: the calls made by what `run` does.
    fn calls_of(muted_by_the_person: bool, run: impl FnOnce()) -> Vec<String> {
        MUTED.with(|muted| muted.set(muted_by_the_person));
        FAIL.with(|fail| fail.set(false));
        CALLS.with(|calls| calls.borrow_mut().clear());
        run();
        CALLS.with(|calls| calls.borrow_mut().drain(..).collect())
    }

    fn speakers() -> MutedSpeakers {
        MutedSpeakers::with(Some("Speakers".into()), &STAND_IN)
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
