//! Updates: a feed of two small files, `queqiao-update.json` (the manifest: version, the installer's file name, size,
//! SHA-256 and where to download it) and `queqiao-update.json.sig` (an Ed25519 signature over the manifest's exact
//! bytes, hex, by the release key). Every Queqiao build carries the release key's public
//! half ([`RELEASE_KEY`]); a manifest it does not verify is refused, and so is an installer whose size or SHA-256 is
//! not the manifest's. Only a later version than this build's is taken, and only from a manifest published no earlier
//! than the newest one this PC has seen (an old feed served again cannot hold back a later release once seen).
//!
//! The feed is a shared folder on the cloud drive releases are published to ([`FEED`]; the user, 2026-12-05: each
//! version's installers in a folder of its own there, shared, and the programs find the latest by themselves). The
//! account server keeps a copy for when that cannot be reached (`ServerMessage::Update`, checked here with
//! [`check_raw`]). The installer comes from the address the manifest names ([`Manifest::url`]: the file in its
//! version's shared folder), or from beside the manifest for a manifest without one (before 2026-11-29; tests). Builds
//! from 2026-11-29 to 2026-12-05 read the repository's `update/` folder ([`GITHUB_FEED`]), and builds before then
//! `releases/latest/download/` ([`RELEASE_FEED`]): a release that is to reach them carries the feed there too.
//! Tests point the agent at their own (HTTPS, or HTTP on this PC only). Downloads use WinHTTP on Windows and curl on
//! Linux: the system's proxy settings and certificates, redirects followed but never from HTTPS to HTTP, limited in
//! size and time (each step, and the whole download), the bytes so far told as they come (the update window).
//!
//! Linux packages have manifests of their own beside Windows' ([`MANIFEST_DEB`], [`MANIFEST_RPM`]), the same form and
//! the same key, naming a .deb or an .rpm; so has the macOS installer package ([`MANIFEST_PKG`], a .pkg; downloads with
//! curl as on Linux) and the Android app ([`MANIFEST_APK`], an .apk: the app fetches it itself and checks it through
//! queqiao-mobile).

#[cfg(windows)]
mod fetch;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "fetch_curl.rs"]
mod fetch;
pub mod release;

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub use fetch::{fetch, fetch_with};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The release key's public half (Ed25519, hex): the only key a shipping build trusts. Its private half is kept by
/// whoever publishes releases, sealed with their passphrase (`queqiao-setup release-key`), away from the build PC and
/// never in this repository (the security review of 2026-11-27: the key the shipping builds trusted lay on the build
/// PC, encrypted only for its Windows user, so any program running there could have signed an update). Made by the
/// user on 2026-11-27.
pub const RELEASE_KEY: &str = "816a700b5eb3be714124368e8748ad214749628f330d43b2e64ad6130b98f0aa";

/// The test builds' key (feature `test-key`, which the programs' `test-switches` turn on): its private half stays on
/// the build PC for the update tests (`scripts\run_m7_update.ps1` and the like). Shipping builds never trust it, and
/// `scripts\package.ps1` checks that their programs do not hold it.
pub const TEST_KEY: &str = "bdc28c264efc9010627d737039537d129f763dd85f5339abb232bd9fadd742aa";

/// The key this build trusts: [`RELEASE_KEY`], or [`TEST_KEY`] in a test build.
pub const TRUSTED_KEY: &str = if cfg!(feature = "test-key") {
    TEST_KEY
} else {
    RELEASE_KEY
};

/// The update feed: the manifests and signatures in the cloud drive's shared `update` folder, which each release
/// replaces. A file of it is `<this><name>` (Seafile: the shared folder's `files/?p=/<name>`, `dl=1` for the file
/// itself, `p` last so the address ends in the name).
pub const FEED: &str = "https://cloud.tsinghua.edu.cn/d/33f0b8fe32f747f8893a/files/?dl=1&p=/";
/// The feed of builds from 2026-11-29 to 2026-12-05: the repository's `update/` folder (main).
pub const GITHUB_FEED: &str = "https://raw.githubusercontent.com/GuoWQ222/Queqiao/main/update/";
/// The feed of builds before 2026-11-29: the latest release's files.
pub const RELEASE_FEED: &str = "https://github.com/GuoWQ222/Queqiao/releases/latest/download/";
/// Where a release's installers are downloaded: `<this>v<version>/<file>` ([`release_url`]).
pub const RELEASE_DOWNLOAD: &str = "https://github.com/GuoWQ222/Queqiao/releases/download/";
pub const MANIFEST: &str = "queqiao-update.json";
pub const SIGNATURE: &str = "queqiao-update.json.sig";
/// Linux: the manifests for the .deb and the .rpm (each with its signature: the name and ".sig").
pub const MANIFEST_DEB: &str = "queqiao-update-deb.json";
pub const MANIFEST_RPM: &str = "queqiao-update-rpm.json";
/// macOS: the manifest for the installer package (.pkg).
pub const MANIFEST_PKG: &str = "queqiao-update-pkg.json";
/// Android: the manifest for the app (.apk), read by the app itself (mobile/android Updates.kt).
pub const MANIFEST_APK: &str = "queqiao-update-apk.json";
/// The most an installer may be.
pub const MAX_INSTALLER: u64 = 256 << 20;
/// The most a manifest or signature may be.
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
const MAX_SMALL: u64 = 64 * 1024;
/// How long fetching a manifest or signature, and an installer, may take in all (the security review of 2026-11-22:
/// a feed that sent a byte now and then held the update thread for ever).
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
const SMALL_TIME: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
const INSTALLER_TIME: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// major.minor.patch
    pub version: String,
    /// The installer's file name in the feed: `queqiao-setup-<version>.exe`.
    pub installer: String,
    pub size: u64,
    /// SHA-256 of the installer, hex (lower case).
    pub sha256: String,
    /// What changed, shown to the person (plain text).
    #[serde(default)]
    pub notes: String,
    /// When it was signed (Unix seconds; 0 in manifests from before this field).
    #[serde(default)]
    pub published: u64,
    /// Where the installer is downloaded (HTTPS, ending in `/<installer>`): the release's ([`release_url`]). Empty:
    /// beside the manifest in the feed (manifests before 2026-11-29, and tests).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
}

/// The release's download address of `file` of `version`.
pub fn release_url(version: &str, file: &str) -> String {
    format!("{RELEASE_DOWNLOAD}v{version}/{file}")
}

/// The file names a release's installers have: Windows' setup, the .deb and the .rpm (as scripts/package_linux.sh
/// names them), the macOS package (scripts/package_macos.sh) and the Android app. A manifest names one of them, nothing
/// else.
pub fn installer_names(version: &str) -> [String; 5] {
    [
        format!("queqiao-setup-{version}.exe"),
        format!("queqiao_{version}_amd64.deb"),
        format!("queqiao-{version}-1.x86_64.rpm"),
        format!("Queqiao-{version}.pkg"),
        format!("queqiao-{version}.apk"),
    ]
}

/// major.minor.patch as numbers; None for anything else.
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    let mut number = || -> Option<u32> {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 9 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let version = (number()?, number()?, number()?);
    parts.next().is_none().then_some(version)
}

/// Whether `candidate` is a later version than `current` (both major.minor.patch).
pub fn newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The manifest, if `signature` (hex) is `key`'s (hex) over `manifest`'s exact bytes and the manifest is well formed.
pub fn verify_manifest_with(
    key: &str,
    manifest: &[u8],
    signature: &str,
) -> Result<Manifest, String> {
    let signature = unhex(signature.trim()).ok_or("the update signature is not hex")?;
    let key = unhex(key)
        .filter(|key| key.len() == 32)
        .ok_or("no release key")?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(manifest, &signature)
        .map_err(|_| "the update is not signed by the release key: refused")?;
    let manifest: Manifest =
        serde_json::from_slice(manifest).map_err(|e| format!("the update manifest: {e}"))?;
    if parse_version(&manifest.version).is_none() {
        return Err(format!(
            "the update's version is not major.minor.patch: {}",
            manifest.version
        ));
    }
    if !installer_names(&manifest.version).contains(&manifest.installer) {
        return Err(format!(
            "the update's installer {:?} is not one of {}'s",
            manifest.installer, manifest.version
        ));
    }
    if manifest.size == 0 || manifest.size > MAX_INSTALLER {
        return Err(format!(
            "the update's installer size is out of range: {}",
            manifest.size
        ));
    }
    if !is_hex(&manifest.sha256, 64) {
        return Err("the update's SHA-256 is not 64 lower-case hex digits".into());
    }
    if !manifest.url.is_empty() {
        check_download(&manifest.url, &manifest.installer)?;
    }
    Ok(manifest)
}

/// An installer's download address: as a feed's (HTTPS, or HTTP on this PC), with no name or password in it, ending
/// in `/<installer>`.
pub(crate) fn check_download(url: &str, installer: &str) -> Result<(), String> {
    let folder = url
        .strip_suffix(installer)
        .filter(|folder| folder.ends_with('/') && url.len() <= 2048)
        .ok_or_else(|| {
            format!("the update's download address does not end in /{installer}: {url}")
        })?;
    check_feed(folder)?;
    let authority = folder
        .split_once("://")
        .map_or("", |(_, rest)| rest.split('/').next().unwrap_or(""));
    if authority.is_empty() || authority.contains('@') {
        return Err(format!(
            "the update's download address names no plain host: {url}"
        ));
    }
    Ok(())
}

/// Where the installer `manifest` names is downloaded: its own address, or beside the manifest in `feed`.
pub fn installer_address(feed: Option<&str>, manifest: &Manifest) -> Result<String, String> {
    if !manifest.url.is_empty() {
        return Ok(manifest.url.clone());
    }
    let feed = feed.ok_or(
        "the update names no address for its installer (a copy from the account server needs one)",
    )?;
    check_feed(feed)?;
    Ok(format!("{feed}{}", manifest.installer))
}

/// [`verify_manifest_with`] the key this build trusts ([`TRUSTED_KEY`]).
pub fn verify_manifest(manifest: &[u8], signature: &str) -> Result<Manifest, String> {
    verify_manifest_with(TRUSTED_KEY, manifest, signature)
}

/// Whether `installer` is the one `manifest` names (size and SHA-256).
pub fn check_installer(manifest: &Manifest, installer: &[u8]) -> Result<(), String> {
    if installer.len() as u64 != manifest.size {
        return Err(format!(
            "the downloaded installer is {} bytes, the update says {}",
            installer.len(),
            manifest.size
        ));
    }
    if hex(&Sha256::digest(installer)) != manifest.sha256 {
        return Err("the downloaded installer's SHA-256 is not the update's: refused".into());
    }
    Ok(())
}

/// A feed address: HTTPS, or HTTP to this PC only (tests); ends with '/'.
pub fn check_feed(feed: &str) -> Result<(), String> {
    let lower = feed.to_ascii_lowercase();
    let local = [
        "http://127.0.0.1:",
        "http://127.0.0.1/",
        "http://localhost:",
        "http://localhost/",
    ];
    if !(lower.starts_with("https://") || local.iter().any(|prefix| lower.starts_with(prefix))) {
        return Err(format!(
            "an update feed must be HTTPS (or HTTP on this PC): {feed}"
        ));
    }
    if !feed.ends_with('/') {
        return Err(format!("an update feed address ends with /: {feed}"));
    }
    Ok(())
}

/// How long a version that was tried and put back is not tried again. Then once more: the person may only have quit
/// Queqiao while the new version was watched (the security review of 2026-11-22: a failed update was never retried).
pub const RETRY_AFTER: u64 = 7 * 24 * 3600;

/// Seconds since 1970.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The note kept of a version tried: the version and the time (Unix seconds), a line each.
pub fn tried_note(version: &str, at: u64) -> String {
    format!("{version}\r\n{at}\r\n")
}

/// Whether `note` says `version` was tried less than RETRY_AFTER before `now`.
pub fn tried_recently(note: &str, version: &str, now: u64) -> bool {
    let mut lines = note.lines();
    let tried = lines.next().map(str::trim);
    let at = lines.next().and_then(|at| at.trim().parse::<u64>().ok());
    tried == Some(version) && at.is_some_and(|at| now.saturating_sub(at) < RETRY_AFTER)
}

/// What the feed has: a later version, if any, and when its manifest was published.
#[derive(Clone, Debug)]
pub struct Checked {
    pub offer: Option<Offer>,
    pub published: u64,
}

/// A later version on the feed: the manifest as verified, and its exact bytes and signature (the service checks
/// them again itself).
#[derive(Clone, Debug)]
pub struct Offer {
    pub manifest: Manifest,
    pub raw: Vec<u8>,
    pub signature: String,
}

/// Refuses a manifest published before `newest_seen` (the newest manifest this PC has seen): an old feed served again
/// (the security review of 2026-11-22: a signed manifest never expired, so any old one could be replayed).
pub fn check_fresh(manifest: &Manifest, newest_seen: u64) -> Result<(), String> {
    if manifest.published < newest_seen {
        return Err(format!(
            "the feed's update ({}) is older than one this PC has seen: refused",
            manifest.version
        ));
    }
    Ok(())
}

/// What the feed offers, if it is later than `current`, verified, and published no earlier than `newest_seen`.
#[cfg(windows)]
pub fn check(feed: &str, current: &str, newest_seen: u64) -> Result<Checked, String> {
    check_manifest(feed, MANIFEST, current, newest_seen)
}

/// The same for the manifest `manifest` of the feed (Linux: the .deb's or the .rpm's; macOS: the .pkg's), signed in
/// `<manifest>.sig`.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn check_manifest(
    feed: &str,
    manifest: &str,
    current: &str,
    newest_seen: u64,
) -> Result<Checked, String> {
    check_feed(feed)?;
    let raw = fetch(&format!("{feed}{manifest}"), MAX_SMALL, SMALL_TIME)?;
    // The cloud drive answers a file it does not have with a web page (HTTP 200).
    if raw.trim_ascii_start().starts_with(b"<") {
        return Err(format!(
            "the update feed has no {manifest} (a web page came instead)"
        ));
    }
    let signature = fetch(&format!("{feed}{manifest}.sig"), MAX_SMALL, SMALL_TIME)?;
    let signature = String::from_utf8(signature).map_err(|_| "the update signature is not text")?;
    check_raw(raw, &signature, current, newest_seen)
}

/// What a manifest got otherwise offers (the account server's copy, `ServerMessage::Update`): verified and fresh as
/// one from the feed, later than `current` or not.
pub fn check_raw(
    raw: Vec<u8>,
    signature: &str,
    current: &str,
    newest_seen: u64,
) -> Result<Checked, String> {
    check_raw_with(TRUSTED_KEY, raw, signature, current, newest_seen)
}

/// [`check_raw`] against `key`.
pub fn check_raw_with(
    key: &str,
    raw: Vec<u8>,
    signature: &str,
    current: &str,
    newest_seen: u64,
) -> Result<Checked, String> {
    let signature = signature.trim().to_string();
    let manifest = verify_manifest_with(key, &raw, &signature)?;
    check_fresh(&manifest, newest_seen)?;
    let published = manifest.published;
    let offer = newer(&manifest.version, current).then_some(Offer {
        manifest,
        raw,
        signature,
    });
    Ok(Checked { offer, published })
}

/// Downloads the installer `manifest` names into `folder` and checks it; its path. `feed`: where the manifest came
/// from (None: the account server's copy, so the manifest must name its installer's address).
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn download(
    feed: Option<&str>,
    manifest: &Manifest,
    folder: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    download_with(feed, manifest, folder, &mut |_| {})
}

/// [`download`], telling `progress` the bytes downloaded so far as they come (the update window's progress).
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn download_with(
    feed: Option<&str>,
    manifest: &Manifest,
    folder: &std::path::Path,
    progress: &mut dyn FnMut(u64),
) -> Result<std::path::PathBuf, String> {
    let address = installer_address(feed, manifest)?;
    let bytes = fetch_with(&address, manifest.size, INSTALLER_TIME, progress)?;
    check_installer(manifest, &bytes)?;
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let path = folder.join(&manifest.installer);
    std::fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shipping build trusts the release key alone; a test build the test key alone (security review 2026-11-27).
    #[test]
    fn a_build_trusts_one_key() {
        if cfg!(feature = "test-key") {
            assert_eq!(TRUSTED_KEY, TEST_KEY);
        } else {
            assert_eq!(TRUSTED_KEY, RELEASE_KEY);
        }
        assert_ne!(RELEASE_KEY, TEST_KEY);
        for key in [RELEASE_KEY, TEST_KEY] {
            assert!(
                key.len() == 64
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            );
        }
    }
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn key() -> (Ed25519KeyPair, String) {
        let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
        let public = hex(pair.public_key().as_ref());
        (pair, public)
    }

    fn manifest(installer: &[u8]) -> Manifest {
        Manifest {
            version: "1.2.3".into(),
            installer: "queqiao-setup-1.2.3.exe".into(),
            size: installer.len() as u64,
            sha256: hex(&Sha256::digest(installer)),
            notes: "test".into(),
            published: 1_800_000_000,
            url: String::new(),
        }
    }

    #[test]
    fn a_version_tried_is_tried_again_after_a_while() {
        let note = tried_note("1.2.3", 1_000_000);
        assert!(tried_recently(&note, "1.2.3", 1_000_000 + 3600));
        assert!(!tried_recently(&note, "1.2.4", 1_000_000 + 3600));
        assert!(!tried_recently(&note, "1.2.3", 1_000_000 + RETRY_AFTER));
        assert!(
            !tried_recently("1.2.3", "1.2.3", 1_000_000),
            "no time: not counted"
        );
    }

    #[test]
    fn an_older_manifest_than_one_seen_is_refused() {
        let seen = manifest(b"MZ");
        assert!(check_fresh(&seen, seen.published).is_ok());
        assert!(check_fresh(&seen, seen.published - 1).is_ok());
        assert!(check_fresh(&seen, seen.published + 1).is_err());
        // From before the field: fine until a newer one was seen.
        let old = Manifest {
            published: 0,
            ..seen
        };
        assert!(check_fresh(&old, 0).is_ok());
        assert!(check_fresh(&old, 1).is_err());
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("0.1.0"), Some((0, 1, 0)));
        assert!(newer("0.1.1", "0.1.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.0.9", "0.1.0"));
        for bad in [
            "", "1", "1.2", "1.2.3.4", "1.2.x", "1.-2.3", "v1.2.3", "1.2.3 ", "1..3",
        ] {
            assert_eq!(parse_version(bad), None, "{bad:?}");
            assert!(!newer(bad, "0.0.0"), "{bad:?}");
        }
    }

    #[test]
    fn only_manifests_signed_by_the_key() {
        let (pair, public) = key();
        let installer = b"MZ an installer".to_vec();
        let bytes = serde_json::to_vec(&manifest(&installer)).unwrap();
        let signature = hex(pair.sign(&bytes).as_ref());
        let verified = verify_manifest_with(&public, &bytes, &signature).unwrap();
        assert_eq!(verified, manifest(&installer));
        assert!(check_installer(&verified, &installer).is_ok());
        // Another key, a changed byte, a cut signature: refused.
        let (_, other) = key();
        assert!(verify_manifest_with(&other, &bytes, &signature).is_err());
        let mut changed = bytes.clone();
        let at = changed.iter().position(|b| *b == b'3').unwrap();
        changed[at] = b'4';
        assert!(verify_manifest_with(&public, &changed, &signature).is_err());
        assert!(verify_manifest_with(&public, &bytes, &signature[..64]).is_err());
        assert!(verify_manifest_with(&public, &bytes, "zz").is_err());
        // The build's own key is a placeholder until a release key exists: nothing verifies against it.
        if TRUSTED_KEY.bytes().all(|b| b == b'0') {
            assert!(verify_manifest(&bytes, &signature).is_err());
        }
        // A different installer: refused.
        assert!(check_installer(&verified, b"MZ another one!").is_err());
        assert!(check_installer(&verified, b"MZ").is_err());
    }

    /// The feed out of the release (the user, 2026-11-29): the installer comes from the address the manifest names,
    /// signed with it; a manifest without one (before, and tests) from beside it in the feed; a copy from the account
    /// server checks as one from the feed.
    #[test]
    fn the_installer_comes_from_the_address_the_manifest_names() {
        let (pair, public) = key();
        let feed = "https://example.com/update/";
        let plain = manifest(b"MZ");
        let named = Manifest {
            url: release_url("1.2.3", "queqiao-setup-1.2.3.exe"),
            ..plain.clone()
        };
        assert_eq!(
            named.url,
            "https://github.com/GuoWQ222/Queqiao/releases/download/v1.2.3/queqiao-setup-1.2.3.exe"
        );
        let bytes = serde_json::to_vec(&named).unwrap();
        let signature = hex(pair.sign(&bytes).as_ref());
        let verified = verify_manifest_with(&public, &bytes, &signature).unwrap();
        assert_eq!(installer_address(Some(feed), &verified).unwrap(), named.url);
        assert_eq!(installer_address(None, &verified).unwrap(), named.url);
        // Without an address: beside the manifest, and none from the account server's copy.
        assert_eq!(
            installer_address(Some(feed), &plain).unwrap(),
            "https://example.com/update/queqiao-setup-1.2.3.exe"
        );
        assert!(installer_address(None, &plain).is_err());
        // An empty address is not written (the manifests before it keep their form), and they still read.
        let old = serde_json::to_string(&plain).unwrap();
        assert!(!old.contains("url"));
        assert_eq!(serde_json::from_str::<Manifest>(&old).unwrap(), plain);
        // The account server's copy: the same checks (key, freshness), an offer when later.
        let checked = check_raw_with(&public, bytes.clone(), &signature, "1.0.0", 0).unwrap();
        assert_eq!(checked.offer.unwrap().manifest, named);
        assert!(
            check_raw_with(&public, bytes.clone(), &signature, "1.2.3", 0)
                .unwrap()
                .offer
                .is_none()
        );
        assert!(
            check_raw_with(
                &public,
                bytes.clone(),
                &signature,
                "1.0.0",
                named.published + 1
            )
            .is_err()
        );
        assert!(
            check_raw(bytes, &signature, "1.0.0", 0).is_err(),
            "not the build's key: refused"
        );
    }

    #[test]
    fn signed_but_malformed_manifests_are_refused() {
        let (pair, public) = key();
        let good = manifest(b"MZ");
        let cases = [
            Manifest {
                version: "1.2".into(),
                ..good.clone()
            },
            Manifest {
                installer: "..\\evil.exe".into(),
                ..good.clone()
            },
            Manifest {
                installer: "queqiao-setup-9.9.9.exe".into(),
                ..good.clone()
            },
            Manifest {
                size: 0,
                ..good.clone()
            },
            Manifest {
                size: MAX_INSTALLER + 1,
                ..good.clone()
            },
            Manifest {
                sha256: "ABC".into(),
                ..good.clone()
            },
            Manifest {
                sha256: "G".repeat(64),
                ..good.clone()
            },
            // Download addresses: not HTTPS (nor this PC), another file, a name and password in it, no host.
            Manifest {
                url: "http://198.51.100.1/v1.2.3/queqiao-setup-1.2.3.exe".into(),
                ..good.clone()
            },
            Manifest {
                url: release_url("1.2.3", "queqiao-setup-1.2.4.exe"),
                ..good.clone()
            },
            Manifest {
                url: "https://user:pass@example.com/queqiao-setup-1.2.3.exe".into(),
                ..good.clone()
            },
            Manifest {
                url: "https:///queqiao-setup-1.2.3.exe".into(),
                ..good.clone()
            },
            Manifest {
                url: "queqiao-setup-1.2.3.exe".into(),
                ..good.clone()
            },
        ];
        for case in cases {
            let bytes = serde_json::to_vec(&case).unwrap();
            let signature = hex(pair.sign(&bytes).as_ref());
            assert!(
                verify_manifest_with(&public, &bytes, &signature).is_err(),
                "{case:?}"
            );
        }
    }

    /// The cloud drive's addresses (a shared folder's file, `p` last) are a feed and an installer's download as any.
    #[test]
    fn the_cloud_drives_addresses_are_taken() {
        assert!(check_feed(FEED).is_ok() && check_feed(GITHUB_FEED).is_ok());
        let folder = "https://cloud.tsinghua.edu.cn/d/0123456789abcdef0123/files/?dl=1&p=/";
        assert!(
            check_download(
                &format!("{folder}queqiao-setup-0.2.0.exe"),
                "queqiao-setup-0.2.0.exe"
            )
            .is_ok()
        );
        assert!(check_download(&format!("{folder}queqiao-0.2.0.apk"), "queqiao-0.2.0.apk").is_ok());
        assert!(
            check_download(&format!("{folder}x/queqiao-0.2.0.apk"), "queqiao-0.2.0.apk").is_ok()
        );
        assert!(
            check_download(
                &format!("{folder}queqiao-0.2.0.apk&p=/y"),
                "queqiao-0.2.0.apk"
            )
            .is_err()
        );
        assert!(installer_names("0.2.0").contains(&"queqiao-0.2.0.apk".to_string()));
    }

    #[test]
    fn feeds_are_https_or_this_pc() {
        assert!(check_feed(FEED).is_ok());
        assert!(check_feed("http://127.0.0.1:8080/feed/").is_ok());
        assert!(check_feed("http://localhost/").is_ok());
        for bad in [
            "http://example.com/",
            "http://127.0.0.1.example.com/",
            "ftp://x/",
            "https://x/feed",
            "file:///C:/feed/",
        ] {
            assert!(check_feed(bad).is_err(), "{bad}");
        }
    }
}
