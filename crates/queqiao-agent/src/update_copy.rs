//! The update feed when the repository's cannot be reached (the user, 2026-11-29: the feed out of the release, in the
//! repository, the account server as the fallback). The update thread asks the account loop, which holds the
//! connection to the account server, for the server's copy of a manifest (`Account::ask_update`); the loop answers
//! with what the server sent (`AccountEvent::Update`). The copy is checked here as one from the feed
//! (queqiao_update::check_raw): the server is only a copy, the release key's signature decides.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// A manifest's exact bytes and its signature, or why there is none.
pub type Copy = Result<(Vec<u8>, String), String>;

/// How long the update thread waits for the account server's copy: a session holds the account loop (updates come
/// between sessions anyway); after that, the next look an hour later.
const WAIT: Duration = Duration::from_secs(300);

/// The update thread's side.
pub struct Asker {
    asks: Sender<String>,
    answers: Receiver<Copy>,
}

/// The account loop's side.
pub struct Link {
    asks: Receiver<String>,
    answers: Sender<Copy>,
}

pub fn pair() -> (Asker, Link) {
    let (asks, asked) = mpsc::channel();
    let (answers, answered) = mpsc::channel();
    (
        Asker {
            asks,
            answers: answered,
        },
        Link {
            asks: asked,
            answers,
        },
    )
}

impl Asker {
    /// The account server's copy of the manifest `name`, waiting up to WAIT for the account loop and the server.
    pub fn fetch(&self, name: &str) -> Copy {
        // An answer that came too late for an earlier ask is not this one's.
        while self.answers.try_recv().is_ok() {}
        self.asks
            .send(name.to_string())
            .map_err(|_| "the account connection is gone".to_string())?;
        self.answers
            .recv_timeout(WAIT)
            .unwrap_or_else(|_| Err("no answer from the account server in time".into()))
    }
}

impl Link {
    /// The manifest the update thread asks for, if it does.
    pub fn asked(&self) -> Option<String> {
        self.asks.try_recv().ok()
    }

    /// What the account server sent (`AccountEvent::Update`), or why there is nothing.
    pub fn answer(&self, copy: Copy) {
        let _ = self.answers.send(copy);
    }

    /// The server's answer as it came: empty means it keeps no copy.
    pub fn answer_update(&self, manifest: String, signature: String) {
        self.answer(if manifest.is_empty() || signature.is_empty() {
            Err("the account server keeps no copy".into())
        } else {
            Ok((manifest.into_bytes(), signature))
        });
    }
}

/// What the feed offers for `manifest` (queqiao_update's name), and the feed it came from: the repository's `feed`
/// first; when that fails, the account server's copy (no feed: its manifest names its installer's address).
pub fn check(
    feed: &str,
    manifest: &str,
    asker: &Asker,
    newest_seen: u64,
) -> Result<(queqiao_update::Checked, Option<String>), String> {
    match queqiao_update::check_manifest(feed, manifest, queqiao_core::VERSION, newest_seen) {
        Ok(checked) => Ok((checked, Some(feed.to_string()))),
        Err(feed_error) => {
            let copy = asker.fetch(manifest).and_then(|(raw, signature)| {
                queqiao_update::check_raw(raw, &signature, queqiao_core::VERSION, newest_seen)
            });
            match copy {
                Ok(checked) => Ok((checked, None)),
                Err(error) => Err(format!("{feed_error}; the account server's copy: {error}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The account server may hand out what queqiao-update reads: the same four manifests.
    #[test]
    fn the_server_hands_out_the_manifests_the_programs_read() {
        assert_eq!(
            queqiao_core::account::UPDATE_MANIFESTS,
            [
                queqiao_update::MANIFEST,
                queqiao_update::MANIFEST_DEB,
                queqiao_update::MANIFEST_RPM,
                queqiao_update::MANIFEST_PKG
            ]
        );
    }

    /// The account loop answers the update thread; an answer that came late is not taken for the next ask; an empty
    /// one says the server keeps no copy; without the loop, an error at once.
    #[test]
    fn the_update_thread_gets_the_account_loops_answer() {
        let wait_ask = |link: &Link| loop {
            if let Some(name) = link.asked() {
                break name;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let (asker, link) = pair();
        let thread = std::thread::spawn(move || (asker.fetch("queqiao-update.json"), asker));
        assert_eq!(wait_ask(&link), "queqiao-update.json");
        link.answer_update("text".into(), "ab".into());
        let (copy, asker) = thread.join().unwrap();
        assert_eq!(copy.unwrap(), (b"text".to_vec(), "ab".to_string()));
        link.answer(Err("late".into()));
        let thread = std::thread::spawn(move || (asker.fetch("queqiao-update-deb.json"), asker));
        assert_eq!(wait_ask(&link), "queqiao-update-deb.json");
        link.answer_update(String::new(), String::new());
        let (copy, asker) = thread.join().unwrap();
        assert_eq!(copy.unwrap_err(), "the account server keeps no copy");
        drop(link);
        assert!(asker.fetch("queqiao-update.json").is_err());
    }
}
