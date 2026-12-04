//! The Android app's "Check for updates" (mobile/android Updates.kt). The app fetches the APK's manifest and its
//! signature from the update feed itself (queqiao-update downloads only on the desktops) and hands them here, where
//! they are checked as the desktops check theirs: signed by the release key, published no earlier than the newest
//! manifest the phone has seen, a later version than the app's. The app then downloads the APK from the address given
//! here and checks its size and SHA-256 against the manifest before Android installs it.

use queqiao_update::{Checked, FEED, MANIFEST_APK};
use serde_json::{Value, json};

/// What the APK's manifest `raw`, signed `signature` (hex), offers the app at version `current`, which has seen
/// manifests published up to `newest_seen` (Unix seconds), as JSON: `{"offer": {version, installer, size, sha256,
/// notes, published, url}, "published": n}` for a later version (`url`: where the APK is downloaded),
/// `{"latest": true, "published": n}` when the app is that version or later, `{"error": "..."}` when the manifest is
/// refused.
pub fn update_offer(raw: &[u8], signature: &str, current: &str, newest_seen: u64) -> String {
    answer(
        not_a_page(raw).and_then(|()| {
            queqiao_update::check_raw(raw.to_vec(), signature, current, newest_seen)
        }),
    )
    .to_string()
}

/// [`update_offer`] against `key` (hex) instead of the key this build trusts (tests).
pub fn update_offer_with(
    key: &str,
    raw: &[u8],
    signature: &str,
    current: &str,
    newest_seen: u64,
) -> String {
    answer(not_a_page(raw).and_then(|()| {
        queqiao_update::check_raw_with(key, raw.to_vec(), signature, current, newest_seen)
    }))
    .to_string()
}

/// The cloud drive the feed is on answers a file it does not have with a web page (HTTP 200), as queqiao-update's
/// `check_manifest` says: told as that, not as a manifest the release key did not sign.
fn not_a_page(raw: &[u8]) -> Result<(), String> {
    if raw.trim_ascii_start().starts_with(b"<") {
        return Err(format!(
            "the update feed has no {MANIFEST_APK} (a web page came instead)"
        ));
    }
    Ok(())
}

fn answer(checked: Result<Checked, String>) -> Value {
    match checked.and_then(offer) {
        Ok(value) => value,
        Err(error) => json!({ "error": error }),
    }
}

fn offer(checked: Checked) -> Result<Value, String> {
    let Some(offer) = checked.offer else {
        return Ok(json!({ "latest": true, "published": checked.published }));
    };
    let manifest = offer.manifest;
    // The APK's manifest names the app: a desktop installer put in its place is refused here, before it is downloaded.
    if !manifest.installer.ends_with(".apk") {
        return Err(format!(
            "{MANIFEST_APK} names {}, not the Android app: refused",
            manifest.installer
        ));
    }
    let url = queqiao_update::installer_address(Some(FEED), &manifest)?;
    // The app downloads over HTTPS only (the desktops' tests may use HTTP on the PC itself; a phone has no such feed).
    if !url.to_ascii_lowercase().starts_with("https://") {
        return Err(format!("the update's download address is not HTTPS: {url}"));
    }
    Ok(json!({
        "offer": {
            "version": manifest.version,
            "installer": manifest.installer,
            "size": manifest.size,
            "sha256": manifest.sha256,
            "notes": manifest.notes,
            "published": manifest.published,
            "url": url,
        },
        "published": checked.published,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_update::release::{generate_key, sign_package};

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn signed(pkcs8: &[u8], package: &str, url: &str) -> (Vec<u8>, String) {
        let (name, bytes, signature) =
            sign_package(pkcs8, "1.2.3", package, 4096, SHA, "what changed", url).unwrap();
        if package.ends_with(".apk") {
            assert_eq!(name, MANIFEST_APK);
        }
        (bytes, signature)
    }

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    /// A later version: offered with the address the APK is downloaded from (beside the manifest in the feed, or the
    /// one the manifest names) and the manifest's size and SHA-256.
    #[test]
    fn a_later_version_is_offered() {
        let (pkcs8, public) = generate_key().unwrap();
        let (bytes, signature) = signed(&pkcs8, "queqiao-1.2.3.apk", "");
        let answer = parse(&update_offer_with(&public, &bytes, &signature, "1.2.2", 0));
        let offer = &answer["offer"];
        assert_eq!(offer["version"], "1.2.3");
        assert_eq!(offer["installer"], "queqiao-1.2.3.apk");
        assert_eq!(offer["size"], 4096);
        assert_eq!(offer["sha256"], SHA);
        assert_eq!(offer["notes"], "what changed");
        assert_eq!(offer["url"], format!("{FEED}queqiao-1.2.3.apk"));
        let published = offer["published"].as_u64().unwrap();
        assert!(published > 0);
        assert_eq!(answer["published"], published);
        // The address the manifest names.
        let named = queqiao_update::release_url("1.2.3", "queqiao-1.2.3.apk");
        let (bytes, signature) = signed(&pkcs8, "queqiao-1.2.3.apk", &named);
        let answer = parse(&update_offer_with(&public, &bytes, &signature, "0.1.0", 0));
        assert_eq!(answer["offer"]["url"], named);
    }

    /// The same version or a later one: up to date, with the manifest's time to keep as the newest seen.
    #[test]
    fn the_same_or_a_later_app_is_up_to_date() {
        let (pkcs8, public) = generate_key().unwrap();
        let (bytes, signature) = signed(&pkcs8, "queqiao-1.2.3.apk", "");
        for current in ["1.2.3", "1.2.4", "2.0.0"] {
            let answer = parse(&update_offer_with(&public, &bytes, &signature, current, 0));
            assert_eq!(answer["latest"], true, "{current}");
            assert!(answer["published"].as_u64().unwrap() > 0);
            assert!(answer.get("offer").is_none());
        }
    }

    /// Refused: another key's signature (and the build's own key for a manifest the test key signed), a manifest older
    /// than one seen, a desktop installer's manifest, a download address that is not HTTPS, a signature that is not hex.
    #[test]
    fn refused_manifests_say_why() {
        let (pkcs8, public) = generate_key().unwrap();
        let (bytes, signature) = signed(&pkcs8, "queqiao-1.2.3.apk", "");
        let error = |text: String| parse(&text)["error"].as_str().unwrap().to_string();
        let (_, other) = generate_key().unwrap();
        assert!(
            error(update_offer_with(&other, &bytes, &signature, "0.1.0", 0)).contains("not signed")
        );
        assert!(error(update_offer(&bytes, &signature, "0.1.0", 0)).contains("not signed"));
        let published =
            parse(&update_offer_with(&public, &bytes, &signature, "0.1.0", 0))["published"]
                .as_u64()
                .unwrap();
        assert!(
            error(update_offer_with(
                &public,
                &bytes,
                &signature,
                "0.1.0",
                published + 1
            ))
            .contains("older")
        );
        assert!(
            parse(&update_offer_with(
                &public, &bytes, &signature, "0.1.0", published
            ))["offer"]
                .is_object()
        );
        let (deb, deb_signature) = signed(&pkcs8, "queqiao_1.2.3_amd64.deb", "");
        assert!(
            error(update_offer_with(&public, &deb, &deb_signature, "0.1.0", 0))
                .contains("not the Android app")
        );
        let (local, local_signature) = signed(
            &pkcs8,
            "queqiao-1.2.3.apk",
            "http://127.0.0.1:8080/queqiao-1.2.3.apk",
        );
        assert!(
            error(update_offer_with(
                &public,
                &local,
                &local_signature,
                "0.1.0",
                0
            ))
            .contains("not HTTPS")
        );
        assert!(error(update_offer_with(&public, &bytes, "zz", "0.1.0", 0)).contains("not hex"));
        let page = b"\n<!DOCTYPE html><html>Page not found</html>";
        assert!(error(update_offer(page, "<html>", "0.1.0", 0)).contains("web page"));
    }
}
