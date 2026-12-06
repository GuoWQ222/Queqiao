//! Updates on macOS (docs/MACOS.md): Queqiao comes as an installer package (.pkg) that root installs, so only the
//! Queqiao service updates it, as on Linux. The person's agent looks at the update feed (crate::update_flow: two
//! minutes after it starts, then once a day, or when the person asks): the manifest for the macOS package
//! (queqiao_update::MANIFEST_PKG), signed by the release key, a later version, offered in the update window. Once the
//! person chooses "Download and install" the package is downloaded into the person's caches
//! (`~/Library/Caches/Queqiao/updates`) and checked, and handed to the service, which checks all of it again itself
//! and installs it (`installer -pkg`). A version the service tried is not tried again for
//! a week (its `update_tried.txt`, which the agent reads). The newest manifest seen (`update_seen.txt` in the person's
//! Queqiao folder) keeps an older feed served again from being taken.
//!
//! Tests point it elsewhere (builds with the `test-switches` feature only): `update.conf` in the person's Queqiao
//! folder with `feed=<address>` (HTTPS, or HTTP on this Mac), `first_check_seconds=<n>` and `approve=1` ("Download
//! and install" pressed for the person).

use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the service notes of the versions it tried (readable by all).
const SERVICE_TRIED: &str = "/Library/Application Support/Queqiao/update_tried.txt";
/// The package's LaunchDaemon: there when Queqiao was installed from the package.
const SERVICE_PLIST: &str = "/Library/LaunchDaemons/com.queqiao.service.plist";

pub use crate::update_flow::{Found, Updater};

/// Only with the service (`through_service`): it alone installs packages.
pub fn start(lines: &mut Vec<String>, through_service: bool) -> Updater {
    // Packages an earlier run downloaded: handed over then (or never: "Try again" downloads anew).
    let _ = std::fs::remove_dir_all(folder());
    // Tests look sooner, and press "Download and install" themselves (builds with the `test-switches` feature only).
    let test = |name: &str| {
        if cfg!(feature = "test-switches") {
            setting(name)
        } else {
            None
        }
    };
    let manifest = match (package_manifest(), through_service) {
        (Some(manifest), true) => Ok(manifest),
        (None, _) => Err("Queqiao was not installed from a package on this Mac".to_string()),
        (_, false) => Err("updates go through the Queqiao service, which does not run".to_string()),
    };
    crate::update_flow::start(
        lines,
        crate::update_flow::Source {
            feed: feed(),
            manifest,
            first: Duration::from_secs(
                test("first_check_seconds")
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(120),
            ),
            folder: folder(),
            newest_seen: || {
                seen_file()
                    .and_then(|file| std::fs::read_to_string(file).ok())
                    .and_then(|text| text.trim().parse::<u64>().ok())
                    .unwrap_or(0)
            },
            saw: |published| {
                if let Some(file) = seen_file() {
                    if let Some(folder) = file.parent() {
                        let _ = std::fs::create_dir_all(folder);
                    }
                    let _ = std::fs::write(file, published.to_string());
                }
            },
            tried_before: Box::new(tried_before),
            approve_for_tests: test("approve").as_deref() == Some("1"),
        },
    )
}

/// The newest manifest seen here (its `published`).
fn seen_file() -> Option<PathBuf> {
    config_folder().map(|folder| folder.join("update_seen.txt"))
}

/// The macOS package's manifest when Queqiao was installed from it; None otherwise (a build run by hand).
fn package_manifest() -> Option<&'static str> {
    Path::new(SERVICE_PLIST)
        .is_file()
        .then_some(queqiao_update::MANIFEST_PKG)
}

fn config_folder() -> Option<PathBuf> {
    queqiao_core::config_folder().ok()
}

/// Where downloaded packages go.
fn folder() -> PathBuf {
    queqiao_core::platform::home_folder()
        .map(|home| home.join("Library").join("Caches"))
        .unwrap_or_else(std::env::temp_dir)
        .join("Queqiao")
        .join("updates")
}

/// Never: a person's agent does not install packages itself (root does, through the service).
pub fn installed_here() -> bool {
    false
}

/// Whether the service tried `version` lately and it did not keep running.
fn tried_before(version: &str) -> bool {
    std::fs::read_to_string(SERVICE_TRIED).is_ok_and(|note| {
        queqiao_update::tried_recently(&note, version, queqiao_update::unix_now())
            && queqiao_update::newer(version, queqiao_core::VERSION)
    })
}

pub fn apply(_installer: &Path, _version: &str) -> Result<(), String> {
    Err("on macOS, updates are installed by the Queqiao service".into())
}

/// Hands the package to the service (it checks it itself, installs it, which restarts the service with this agent).
pub fn apply_through_service(
    service: &mut crate::service_link::ServiceLink,
    installer: &Path,
    _version: &str,
    manifest: &[u8],
    signature: &str,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let bytes = std::fs::read(installer).map_err(|e| format!("{}: {e}", installer.display()))?;
    // The service keeps its own copy: none left here (it stayed in the person's caches after each update).
    let _ = std::fs::remove_file(installer);
    let reply = service.update(manifest, signature, bytes)?;
    lines.push(format!("updates: the Queqiao service: {reply}"));
    Ok(())
}

/// A test setting (test builds only) from `update.conf` in the person's Queqiao folder.
fn setting(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(config_folder()?.join("update.conf")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{name}=")))
        .map(|value| value.trim().to_string())
}

/// The update feed: Queqiao's own; tests point it elsewhere (test builds only, so that a program of the person cannot
/// steer or stall the updates of a shipped Queqiao).
fn feed() -> String {
    if !cfg!(feature = "test-switches") {
        return queqiao_update::FEED.to_string();
    }
    setting("feed")
        .filter(|feed| queqiao_update::check_feed(feed).is_ok())
        .unwrap_or_else(|| queqiao_update::FEED.to_string())
}
