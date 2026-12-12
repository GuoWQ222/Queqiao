//! The standby account servers an account server named in its welcome (the user, 2026-11-26: a standby keeps a
//! live copy of the accounts), kept beside the logins so that a program can still connect when its account server
//! cannot be reached: once the standby has been made the account server, the saved login works there as before. Not
//! secret (addresses and certificate fingerprints); the account server, whose certificate is pinned, vouched for them.

use std::collections::BTreeMap;
use std::path::Path;

use queqiao_core::account::Standby;
use queqiao_transport::Error;
use serde::{Deserialize, Serialize};

/// At most this many per account server (a longer list is cut).
const MAX: usize = 8;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// By "server pin" of the account server that named them.
    approved_by_server: BTreeMap<String, Vec<Standby>>,
}

fn path() -> Result<std::path::PathBuf, Error> {
    let name = if cfg!(feature = "test-files") {
        "approved_standbys_test.json"
    } else {
        "approved_standbys.json"
    };
    Ok(crate::config::folder()?.join(name))
}

fn key(server: &str, pin: &str) -> String {
    format!("{server} {}", crate::tls::normalize_pin(pin))
}

fn read(path: &Path) -> Saved {
    // Both the filename and required field distinguish admin-approved pins from legacy relay self-reports.
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The standbys `server` (with certificate `pin`) named last.
pub(crate) fn load(server: &str, pin: &str) -> Vec<Standby> {
    path()
        .ok()
        .and_then(|path| read(&path).approved_by_server.remove(&key(server, pin)))
        .unwrap_or_default()
}

/// An approved standby may handle a login but cannot introduce or revoke another standby. A primary that
/// does not advertise administrator approval takes this client's list back to empty.
pub(crate) fn from_welcome<'a>(
    via_standby: bool,
    features: &[String],
    named: &'a [Standby],
) -> Option<&'a [Standby]> {
    if via_standby {
        return None;
    }
    let approved = features
        .iter()
        .any(|f| f == queqiao_core::account::features::APPROVED_STANDBYS);
    Some(if approved { named } else { &[] })
}

/// Keep the latest authoritative list from a pinned primary.
pub(crate) fn save(server: &str, pin: &str, named: &[Standby]) -> Result<(), Error> {
    save_at(&path()?, server, pin, named)
}

fn save_at(path: &Path, server: &str, pin: &str, named: &[Standby]) -> Result<(), Error> {
    let own = crate::tls::normalize_pin(pin);
    let mut standbys: Vec<Standby> = named
        .iter()
        .filter(|standby| {
            let theirs = crate::tls::normalize_pin(&standby.pin);
            theirs.len() == 64 && theirs != own && !standby.server.trim().is_empty()
        })
        .take(MAX)
        .map(|standby| Standby {
            server: standby.server.trim().to_string(),
            pin: crate::tls::normalize_pin(&standby.pin),
        })
        .collect();
    standbys.dedup();
    if standbys.is_empty() && !path.try_exists()? {
        return Ok(());
    }
    let key = key(server, pin);
    // The agent and viewer share this file and can complete logins to different primaries at the same time.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut saved = read(path);
    if saved
        .approved_by_server
        .get(&key)
        .map_or(standbys.is_empty(), |old| *old == standbys)
    {
        return Ok(());
    }
    if standbys.is_empty() {
        saved.approved_by_server.remove(&key);
    } else {
        saved.approved_by_server.insert(key, standbys);
    }
    let text = serde_json::to_string_pretty(&saved).map_err(|e| Error(e.to_string()))?;
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, text)?;
    std::fs::rename(temporary, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_authority_is_not_transitive() {
        let offered = vec![Standby {
            server: "approved.example:47100".into(),
            pin: "ab".repeat(32),
        }];
        let supported = vec![queqiao_core::account::features::APPROVED_STANDBYS.into()];
        assert_eq!(
            from_welcome(false, &supported, &offered),
            Some(offered.as_slice())
        );
        assert_eq!(from_welcome(false, &[], &offered), Some([].as_slice()));
        assert_eq!(from_welcome(true, &supported, &offered), None);
        assert_eq!(from_welcome(true, &[], &offered), None);
    }

    #[test]
    fn legacy_entries_are_not_imported_and_new_grants_can_be_revoked() {
        let dir =
            std::env::temp_dir().join(format!("qq-standbys-{}", crate::config::random_hex(8)));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("approved_standbys.json");
        let server = "primary.example:47100";
        let pin = "cd".repeat(32);
        let origin = key(server, &pin);
        let named = vec![Standby {
            server: "approved.example:47100".into(),
            pin: "ab".repeat(32),
        }];
        let legacy = serde_json::json!({"by_server": {origin.clone(): named}});
        std::fs::write(dir.join("standbys.json"), legacy.to_string()).unwrap();
        assert!(read(&path).approved_by_server.is_empty());
        std::fs::write(&path, legacy.to_string()).unwrap();
        assert!(read(&path).approved_by_server.is_empty());
        save_at(&path, server, &pin, &named).unwrap();
        let other = "second.example:47100";
        save_at(&path, other, &pin, &named).unwrap();
        assert_eq!(read(&path).approved_by_server[&origin], named);
        save_at(&path, server, &pin, &[]).unwrap();
        let saved = read(&path).approved_by_server;
        assert!(!saved.contains_key(&origin));
        assert_eq!(saved[&key(other, &pin)], named);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
