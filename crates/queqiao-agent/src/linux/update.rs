//! Updates on Linux (docs/LINUX.md): Queqiao comes as a package (.deb or .rpm) that root installs, so only the Queqiao
//! service updates it. The person's agent it started looks at the update feed (crate::update_flow: two minutes after
//! it starts, then once a day, or when the person asks): the manifest for this system's kind of package
//! (queqiao_update::MANIFEST_DEB or MANIFEST_RPM), signed by the release key, a later version, offered in the update
//! window. Once the person chooses "Download and install" the package is downloaded into the person's cache
//! (`~/.cache/queqiao/updates`) and checked, and handed to the service, which checks all of it again itself and
//! installs it (and puts the earlier package back if the new one does not keep running). A version the service tried
//! is not tried again for a week (its `update_tried.txt`, which the agent reads). The newest manifest seen
//! (`~/.config/queqiao/update_seen.txt`) keeps an older feed served again from being taken.
//!
//! Tests point it elsewhere (builds with the `test-switches` feature only): `~/.config/queqiao/update.conf` with
//! `feed=<address>` (HTTPS, or HTTP on this PC), `first_check_seconds=<n>` and `approve=1` ("Download and install"
//! pressed for the person).

use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the service notes of the versions it tried (readable by all).
const SERVICE_TRIED: &str = "/var/lib/queqiao/update_tried.txt";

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
        (None, _) => Err("Queqiao was not installed from a package on this PC".to_string()),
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

/// The manifest for how Queqiao is installed here (dpkg or rpm); None when not from a package.
fn package_manifest() -> Option<&'static str> {
    if Path::new("/var/lib/dpkg/info/queqiao.list").is_file() {
        return Some(queqiao_update::MANIFEST_DEB);
    }
    let rpm = std::process::Command::new("rpm")
        .args(["-q", "--quiet", "queqiao"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    rpm.is_ok_and(|status| status.success())
        .then_some(queqiao_update::MANIFEST_RPM)
}

fn config_folder() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("queqiao"))
}

/// Where downloaded packages go.
fn folder() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("queqiao")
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
    Err("on Linux, updates are installed by the Queqiao service".into())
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

/// A test setting (test builds only) from `~/.config/queqiao/update.conf`.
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
