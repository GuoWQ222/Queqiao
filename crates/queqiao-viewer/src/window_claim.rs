//! One window per device on this PC (the user, 2026-12-06: "On the controlling device, each remote device can have at
//! most one connection window open. Windows for different devices can be open at the same time."). Connect clicked
//! again while a device's window is open (or still connecting) brings that window to the front; Send files and Command
//! line open there; a window for files or a command line only becomes the device's whole session on Connect. Before,
//! each click started a viewer of its own, and they knocked each other off the server.
//!
//! A file lock per device in the person's Queqiao folder (`window_<device>.lock`), held by the viewer whose window it
//! is for as long as its session lasts (the system lets it go when the program ends, however it ends). A viewer that
//! finds it held writes what it was started for into `window_<device>.asks`, which the window's viewer reads every
//! [`EVERY`] ([`asks`]), and ends.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::options::Then;

/// How often the window's viewer looks for what other viewers handed over.
const EVERY: Duration = Duration::from_millis(100);

/// What a viewer started for a device whose window is open asks of that window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Connect: the window to the front (a files or command line only one becomes the whole session).
    Front,
    Files,
    Terminal,
    PortMapping,
    Restart,
    ShutDown,
    Watch,
}

impl Ask {
    /// What a viewer started with `--then` (or without) asks for.
    pub(crate) fn of(then: Option<Then>) -> Ask {
        match then {
            None => Ask::Front,
            Some(Then::Files) => Ask::Files,
            Some(Then::Terminal) => Ask::Terminal,
            Some(Then::Restart) => Ask::Restart,
            Some(Then::ShutDown) => Ask::ShutDown,
            Some(Then::PortMapping) => Ask::PortMapping,
            Some(Then::Watch) => Ask::Watch,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Ask::Front => "front",
            Ask::Files => "files",
            Ask::Terminal => "terminal",
            Ask::Restart => "restart",
            Ask::ShutDown => "shut-down",
            Ask::PortMapping => "port-mapping",
            Ask::Watch => "watch",
        }
    }

    fn from_word(word: &str) -> Option<Ask> {
        match word.trim() {
            "front" => Some(Ask::Front),
            "files" => Some(Ask::Files),
            "terminal" => Some(Ask::Terminal),
            "restart" => Some(Ask::Restart),
            "shut-down" => Some(Ask::ShutDown),
            "port-mapping" => Some(Ask::PortMapping),
            "watch" => Some(Ask::Watch),
            _ => None,
        }
    }
}

/// The device's window is this viewer's while this lives.
pub(crate) struct Claim {
    /// None: no lock could be had (the window is opened as without claims).
    _lock: Option<File>,
    asks: PathBuf,
    next: Instant,
}

impl Claim {
    /// What other viewers handed over since the last look (at most every [`EVERY`]), each once, in order.
    fn take(&mut self) -> Vec<Ask> {
        let now = Instant::now();
        if now < self.next {
            return Vec::new();
        }
        self.next = now + EVERY;
        // Taken away under another name first: a viewer writing meanwhile makes a new file, read next time.
        let taking = self.asks.with_extension("taking");
        if std::fs::rename(&self.asks, &taking).is_err() {
            return Vec::new();
        }
        let text = std::fs::read_to_string(&taking).unwrap_or_default();
        let _ = std::fs::remove_file(&taking);
        let mut asks = Vec::new();
        for ask in text.lines().filter_map(Ask::from_word) {
            // A control request after a watch request (or vice versa) changes the mode again.
            if matches!(ask, Ask::Front | Ask::Watch) {
                if asks.last() != Some(&ask) {
                    asks.push(ask);
                }
            } else if !asks.contains(&ask) {
                asks.push(ask);
            }
        }
        asks
    }
}

/// The device's window for this viewer (`Some`), or None when another viewer of this PC has it: `ask` was handed to
/// that one. A folder or lock that fails gives a window without the claim (as before it).
pub(crate) fn claim(device_id: &str, ask: Ask, lines: &mut Vec<String>) -> Option<Claim> {
    let folder = match queqiao_core::config_folder() {
        Ok(folder) => folder,
        Err(error) => {
            lines.push(format!("window claim: no Queqiao folder ({error})"));
            return Some(unclaimed());
        }
    };
    match claim_in(&folder, device_id, ask) {
        Ok(Some(claim)) => Some(claim),
        Ok(None) => {
            lines.push(format!(
                "this device's window is open in another viewer of this PC: handed over ({})",
                ask.word()
            ));
            // Its window may come to the front: this program was let do so by the main window it was started from.
            #[cfg(windows)]
            queqiao_display::let_come_forward(u32::MAX);
            None
        }
        Err(error) => {
            lines.push(format!("window claim: {error}"));
            Some(unclaimed())
        }
    }
}

/// A claim on nothing (no folder or no lock): the window is opened as without claims, and nothing is handed to it.
fn unclaimed() -> Claim {
    Claim {
        _lock: None,
        asks: std::env::temp_dir().join(format!("qq_unclaimed_{}.asks", std::process::id())),
        next: Instant::now(),
    }
}

/// [`claim`] with its files in `folder`: Ok(None) when the device's window is another viewer's (`ask` written there).
fn claim_in(folder: &Path, device_id: &str, ask: Ask) -> Result<Option<Claim>, String> {
    // Device ids are hex; anything else is kept out of the file name.
    let name: String = device_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let lock_path = folder.join(format!("window_{name}.lock"));
    let asks = folder.join(format!("window_{name}.asks"));
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("no lock file ({e})"))?;
    match lock.try_lock() {
        Ok(()) => {
            // Left by a window of before: not this one's.
            let _ = std::fs::remove_file(&asks);
            Ok(Some(Claim {
                _lock: Some(lock),
                asks,
                next: Instant::now(),
            }))
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&asks)
                .map_err(|e| format!("the window's asks could not be written ({e})"))?;
            file.write_all(format!("{}\n", ask.word()).as_bytes())
                .map_err(|e| format!("the window's asks could not be written ({e})"))?;
            Ok(None)
        }
        Err(std::fs::TryLockError::Error(error)) => Err(format!("the lock failed ({error})")),
    }
}

thread_local! {
    /// The claim of the session running on this thread (`hold`): its window reads the asks (`asks`).
    static HELD: RefCell<Option<Claim>> = const { RefCell::new(None) };
}

/// The session about to run on this thread is the claim's window, until the returned guard goes.
pub(crate) fn hold(claim: Option<Claim>) -> Held {
    HELD.with_borrow_mut(|held| *held = claim);
    Held(())
}

/// The claim held for this thread's session; let go (the device's window free again) when this goes.
pub(crate) struct Held(());

impl Drop for Held {
    fn drop(&mut self) {
        HELD.with_borrow_mut(|held| *held = None);
    }
}

/// What other viewers of this PC handed over to this thread's session window since the last look.
pub(crate) fn asks() -> Vec<Ask> {
    HELD.with_borrow_mut(|held| held.as_mut().map(Claim::take).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_viewer_hands_over_to_the_devices_window() {
        let folder = std::env::temp_dir().join(format!("qq_window_claim_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut first = claim_in(&folder, "abc123", Ask::Front)
            .unwrap()
            .expect("the first viewer has the window");
        // Clicked again, Send files, Command line, Connect again: handed over, nothing opened.
        for ask in [
            Ask::Front,
            Ask::Files,
            Ask::Terminal,
            Ask::PortMapping,
            Ask::Watch,
            Ask::Front,
        ] {
            assert!(claim_in(&folder, "abc123", ask).unwrap().is_none());
        }
        // Another device: a window of its own.
        let other = claim_in(&folder, "def456", Ask::Front).unwrap();
        assert!(other.is_some());
        first.next = Instant::now();
        assert_eq!(
            first.take(),
            vec![Ask::Front, Ask::Files, Ask::Terminal, Ask::PortMapping, Ask::Watch, Ask::Front]
        );
        // Read once.
        first.next = Instant::now();
        assert!(first.take().is_empty());
        // The window closed: the next viewer has it, without what was asked of the one before.
        assert!(claim_in(&folder, "abc123", Ask::Files).unwrap().is_none());
        drop(first);
        let mut next = claim_in(&folder, "abc123", Ask::Front)
            .unwrap()
            .expect("free again");
        next.next = Instant::now();
        assert!(next.take().is_empty());
        drop((next, other));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn asks_are_read_for_the_session_on_this_thread_only() {
        let folder = std::env::temp_dir().join(format!("qq_window_hold_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let claim = claim_in(&folder, "abc123", Ask::Front).unwrap();
        assert!(claim_in(&folder, "abc123", Ask::Files).unwrap().is_none());
        assert!(asks().is_empty());
        {
            let _held = hold(claim);
            assert_eq!(asks(), vec![Ask::Files]);
            assert!(std::thread::spawn(asks).join().unwrap().is_empty());
        }
        // Let go with the guard: the window is free again.
        assert!(asks().is_empty());
        assert!(claim_in(&folder, "abc123", Ask::Front).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
