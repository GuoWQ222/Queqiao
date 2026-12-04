//! How far a look for an update has come, for the update window (the user, 2026-12-05: "Redesign the updating GUI
//! page, show the progress"): the update thread writes it as it checks the feed and downloads, the account loop reads
//! it to draw the window. Shared by the Windows, Linux and macOS updaters.

use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Stage {
    /// Not looking.
    #[default]
    Idle,
    /// Reading the feed (or the account server's copy).
    Checking,
    /// A later version found: its installer coming down.
    Downloading,
    /// All of it here: its size and SHA-256 checked against the signed manifest.
    Verifying,
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub stage: Stage,
    /// The later version and what it says changed (once found).
    pub version: String,
    pub notes: String,
    /// Bytes of the installer downloaded, of its size.
    pub done: u64,
    pub total: u64,
    /// When the download started (for its speed).
    pub since: Option<Instant>,
}

impl Progress {
    /// Bytes a second so far (0 before a second of it).
    pub fn speed(&self) -> f64 {
        let seconds = self
            .since
            .map_or(0.0, |since| since.elapsed().as_secs_f64());
        if seconds < 1.0 {
            0.0
        } else {
            self.done as f64 / seconds
        }
    }
}

/// The update thread's side and the account loop's side of one `Progress`.
#[derive(Clone, Default)]
pub struct Shared(Arc<Mutex<Progress>>);

impl Shared {
    pub fn set(&self, change: impl FnOnce(&mut Progress)) {
        if let Ok(mut progress) = self.0.lock() {
            change(&mut progress);
        }
    }

    pub fn get(&self) -> Progress {
        self.0
            .lock()
            .map(|progress| progress.clone())
            .unwrap_or_default()
    }

    /// A look starts: checking, nothing found yet.
    pub fn checking(&self) {
        self.set(|progress| {
            *progress = Progress {
                stage: Stage::Checking,
                ..Progress::default()
            }
        });
    }

    /// `version` found: its download starts.
    pub fn downloading(&self, version: &str, notes: &str, total: u64) {
        self.set(|progress| {
            *progress = Progress {
                stage: Stage::Downloading,
                version: version.to_string(),
                notes: notes.to_string(),
                done: 0,
                total,
                since: Some(Instant::now()),
            }
        });
    }

    /// `done` bytes downloaded: all of them, and it is checked next.
    pub fn downloaded(&self, done: u64) {
        self.set(|progress| {
            progress.done = done;
            if done >= progress.total && progress.total > 0 {
                progress.stage = Stage::Verifying;
            }
        });
    }

    pub fn idle(&self) {
        self.set(|progress| progress.stage = Stage::Idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_goes_from_checking_through_the_download_to_its_check() {
        let shared = Shared::default();
        assert_eq!(shared.get().stage, Stage::Idle);
        shared.checking();
        assert_eq!(shared.get().stage, Stage::Checking);
        shared.downloading("0.2.0", "notes", 100);
        shared.downloaded(40);
        let now = shared.get();
        assert_eq!(
            (now.stage, now.done, now.total),
            (Stage::Downloading, 40, 100)
        );
        assert_eq!(now.version, "0.2.0");
        shared.downloaded(100);
        assert_eq!(shared.get().stage, Stage::Verifying);
        shared.idle();
        assert_eq!(shared.get().stage, Stage::Idle);
        // A new look forgets the last one's version.
        shared.checking();
        assert!(shared.get().version.is_empty());
    }
}
