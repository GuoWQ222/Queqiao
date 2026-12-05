//! Looking for updates, the same on Windows, Linux and macOS (each system's update.rs says where its feed, its notes
//! and its downloads are, and how a version gets installed). On a thread of its own the agent looks at the update feed
//! two minutes after it starts and then once a day, or when the person asks ("Check for updates"). A later version,
//! signed by the release key, is only offered: the update window says "A new version is ready" with what is new and
//! the download's size, and nothing is downloaded or installed before the person chooses "Download and install" (the
//! user, 2026-12-05: "It should ask for user's approval first like Android", and for the daily look too: "Always
//! ask"). Then it is downloaded, checked against the signed manifest and installed.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

const DAY: Duration = Duration::from_secs(24 * 3600);
/// After a failed check (no network, the feed unreachable), the next one.
const AFTER_FAILURE: Duration = Duration::from_secs(3600);

pub enum Found {
    UpToDate {
        by_hand: bool,
    },
    /// A later version, signed by the release key: offered to the person (nothing downloaded yet).
    Available {
        version: String,
        notes: String,
        /// The installer's size, in bytes.
        size: u64,
        by_hand: bool,
    },
    /// The version the person chose to install: downloaded and checked.
    Ready {
        version: String,
        notes: String,
        installer: PathBuf,
        /// The manifest's exact bytes and signature, for the service (it checks them itself).
        manifest: Vec<u8>,
        signature: String,
    },
    Failed {
        error: String,
        by_hand: bool,
    },
    /// This version was tried here and did not keep running.
    Skipped {
        version: String,
        by_hand: bool,
    },
}

/// Where one system's updates come from and go.
pub struct Source {
    /// The update feed, and the manifest this system reads in it; Err: no updates here, and why.
    pub feed: String,
    pub manifest: Result<&'static str, String>,
    /// The first look after the start.
    pub first: Duration,
    /// Where downloaded installers go.
    pub folder: PathBuf,
    /// The newest manifest seen here (its `published`: an older feed served again is not taken), and keeping a newer.
    pub newest_seen: fn() -> u64,
    pub saw: fn(u64),
    /// Whether this version was tried here and put back.
    pub tried_before: Box<dyn Fn(&str) -> bool + Send>,
    /// Tests (builds with the `test-switches` feature only): "Download and install" pressed for the person as soon as
    /// a version is offered.
    pub approve_for_tests: bool,
}

enum Ask {
    /// "Check for updates" (or "Try again").
    Look,
    /// "Download and install": the version offered.
    Install,
}

pub struct Updater {
    requests: Sender<Ask>,
    results: Receiver<Found>,
    /// The account loop's side of the account server's copy of the feed (crate::update_copy).
    link: crate::update_copy::Link,
    /// How far a look or a download has come (the update window).
    progress: crate::update_progress::Shared,
    approve_for_tests: bool,
}

/// The later version offered, and where it was found (the feed; None: the account server's copy).
type Offered = (queqiao_update::Offer, Option<String>);

pub fn start(lines: &mut Vec<String>, source: Source) -> Updater {
    let (requests, wanted) = mpsc::channel::<Ask>();
    let (found, results) = mpsc::channel();
    let (asker, link) = crate::update_copy::pair();
    let progress = crate::update_progress::Shared::default();
    let shown = progress.clone();
    lines.push(match &source.manifest {
        Ok(manifest) => format!(
            "updates: {manifest} from {} (else the account server's copy), first look in {} s{}",
            source.feed,
            source.first.as_secs(),
            if source.approve_for_tests {
                "; installed without asking (test)"
            } else {
                ""
            }
        ),
        Err(why) => format!("updates: none: {why}"),
    });
    let approve_for_tests = source.approve_for_tests;
    let _ = std::thread::Builder::new()
        .name("queqiao-update".into())
        .spawn(move || {
            let mut wait = source.first;
            let mut offered: Option<Offered> = None;
            loop {
                let (ask, by_hand) = match wanted.recv_timeout(wait) {
                    Ok(ask) => (ask, true),
                    Err(RecvTimeoutError::Timeout) => (Ask::Look, false),
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let result = match (ask, offered.take()) {
                    (Ask::Install, Some((offer, from))) => {
                        download(&source, offer, from.as_deref(), &shown)
                    }
                    // A look; also when nothing is offered any more: what it finds is offered again.
                    (_, _) => {
                        let (result, offer) = look(&source, &asker, by_hand, &shown);
                        offered = offer;
                        result
                    }
                };
                shown.idle();
                wait = if matches!(result, Found::Failed { .. }) {
                    AFTER_FAILURE
                } else {
                    DAY
                };
                if found.send(result).is_err() {
                    return;
                }
            }
        });
    Updater {
        requests,
        results,
        link,
        progress,
        approve_for_tests,
    }
}

impl Updater {
    /// The manifest the update thread asks the account server for (crate::update_copy), if it does.
    pub fn server_ask(&self) -> Option<String> {
        self.link.asked()
    }

    /// No account connection to ask through.
    pub fn server_unreachable(&self, why: &str) {
        self.link.answer(Err(why.to_string()));
    }

    /// The account server's answer (`AccountEvent::Update`).
    pub fn server_update(&self, manifest: String, signature: String) {
        self.link.answer_update(manifest, signature);
    }

    /// Looks now (the person chose "Check for updates...").
    pub fn request(&self) {
        let _ = self.requests.send(Ask::Look);
    }

    /// Downloads and checks the version offered (the person chose "Download and install"); Ready follows.
    pub fn install(&self) {
        let _ = self.requests.send(Ask::Install);
    }

    pub fn try_result(&self) -> Option<Found> {
        self.results.try_recv().ok()
    }

    /// How far the look or download under way has come (Idle between them).
    pub fn progress(&self) -> crate::update_progress::Progress {
        self.progress.get()
    }

    /// Tests: whether "Download and install" is pressed for the person.
    pub fn approves_for_tests(&self) -> bool {
        self.approve_for_tests
    }
}

/// Reads the feed: the later version, if any, offered (and kept for "Download and install").
fn look(
    source: &Source,
    asker: &crate::update_copy::Asker,
    by_hand: bool,
    progress: &crate::update_progress::Shared,
) -> (Found, Option<Offered>) {
    let manifest = match &source.manifest {
        Ok(manifest) => *manifest,
        Err(why) => {
            let error = why.clone();
            return (Found::Failed { error, by_hand }, None);
        }
    };
    progress.checking();
    let newest_seen = (source.newest_seen)();
    let checked = crate::update_copy::check(&source.feed, manifest, asker, newest_seen);
    if let Ok((checked, _)) = &checked
        && checked.published > newest_seen
    {
        (source.saw)(checked.published);
    }
    match checked.map(|(checked, from)| (checked.offer, from)) {
        Ok((None, _)) => (Found::UpToDate { by_hand }, None),
        Ok((Some(offer), _)) if (source.tried_before)(&offer.manifest.version) => (
            Found::Skipped {
                version: offer.manifest.version,
                by_hand,
            },
            None,
        ),
        Ok((Some(offer), from)) => (
            Found::Available {
                version: offer.manifest.version.clone(),
                notes: offer.manifest.notes.clone(),
                size: offer.manifest.size,
                by_hand,
            },
            Some((offer, from)),
        ),
        Err(error) => (Found::Failed { error, by_hand }, None),
    }
}

/// Downloads the installer the person chose and checks it against the signed manifest.
fn download(
    source: &Source,
    offer: queqiao_update::Offer,
    from: Option<&str>,
    progress: &crate::update_progress::Shared,
) -> Found {
    progress.downloading(
        &offer.manifest.version,
        &offer.manifest.notes,
        offer.manifest.size,
    );
    let downloaded =
        queqiao_update::download_with(from, &offer.manifest, &source.folder, &mut |done| {
            progress.downloaded(done)
        });
    match downloaded {
        Ok(installer) => Found::Ready {
            version: offer.manifest.version,
            notes: offer.manifest.notes,
            installer,
            manifest: offer.raw,
            signature: offer.signature,
        },
        Err(error) => Found::Failed {
            error,
            by_hand: true,
        },
    }
}
