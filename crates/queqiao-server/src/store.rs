//! What the server keeps (SQLite): accounts with Argon2id password hashes, devices, and refresh tokens
//! (only their SHA-256 is stored, so a copy of the database does not log anyone in).

use std::path::Path;

use argon2::{Algorithm, Argon2, Params, Version};
use queqiao_core::account::{PathReport, PunchSettings};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

/// Argon2id with OWASP's minimum: 19 MiB, 2 passes, 1 lane.
const MEMORY_KIB: u32 = 19 * 1024;
const PASSES: u32 = 2;
const LANES: u32 = 1;
/// Refresh tokens expire after this many days without a new login.
const TOKEN_DAYS: i64 = 90;

/// A device's owner, name, MAC addresses and the address it last connected from.
pub struct WakeInfo {
    pub user_id: i64,
    pub name: String,
    pub macs: Vec<String>,
    pub address: String,
}

pub struct Store {
    pub(crate) db: Connection,
    pub membership_lock: std::path::PathBuf,
}

pub struct RemovedDevice {
    pub seq: i64,
    pub user_id: i64,
    pub device: String,
    pub at: u64,
}

/// Across processes, a CLI deletion waits for operations already authorized for the device to finish.
pub fn membership_guard(path: &Path, exclusive: bool) -> Result<std::fs::File, String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| e.to_string())?;
    if exclusive {
        file.lock()
    } else {
        file.lock_shared()
    }
    .map_err(|e| e.to_string())?;
    Ok(file)
}

pub struct UserRow {
    pub id: i64,
    pub name: String,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store, String> {
        let db = Connection::open(path).map_err(|e| e.to_string())?;
        // A standby's copy is written while its candidate side reads it (failover.rs), on another connection.
        db.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS users (
                 id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, password TEXT NOT NULL,
                 created INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS devices (
                 id TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id), name TEXT NOT NULL,
                 created INTEGER NOT NULL, last_seen INTEGER NOT NULL, public_key TEXT NOT NULL DEFAULT '');
             CREATE TABLE IF NOT EXISTS refresh_tokens (
                 hash TEXT PRIMARY KEY, device_id TEXT NOT NULL REFERENCES devices(id), role TEXT NOT NULL,
                 user_id INTEGER NOT NULL REFERENCES users(id), expires INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS relays (
                 name TEXT PRIMARY KEY, secret TEXT NOT NULL, created INTEGER NOT NULL,
                 accounts TEXT NOT NULL DEFAULT '', pin TEXT NOT NULL DEFAULT '');",
        )
        .map_err(|e| e.to_string())?;
        // User names are one account whatever their upper and lower case ("Alice" is "alice"): the lockout counts by
        // the name in lower case, and two accounts differing only in case could clear each other's count (the
        // security review of 2026-11-22).
        db.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS users_name_nocase ON users(name COLLATE NOCASE)")
            .map_err(|e| {
                format!("{e}: two user names in this database differ only in upper and lower case; rename one first")
            })?;
        // Databases from before device keys (M3) get the column.
        let has_key: bool = db
            .prepare("SELECT 1 FROM pragma_table_info('devices') WHERE name = 'public_key'")
            .and_then(|mut query| query.exists([]))
            .map_err(|e| e.to_string())?;
        if !has_key {
            db.execute_batch("ALTER TABLE devices ADD COLUMN public_key TEXT NOT NULL DEFAULT ''")
                .map_err(|e| e.to_string())?;
        }
        // Wake-on-LAN: the device's MAC addresses and the address it last connected from.
        for (column, definition) in [
            (
                "macs",
                "ALTER TABLE devices ADD COLUMN macs TEXT NOT NULL DEFAULT ''",
            ),
            (
                "last_address",
                "ALTER TABLE devices ADD COLUMN last_address TEXT NOT NULL DEFAULT ''",
            ),
            // The PC a device runs on (a salted hash of its machine id): a reinstalled PC replaces its earlier device.
            (
                "machine",
                "ALTER TABLE devices ADD COLUMN machine TEXT NOT NULL DEFAULT ''",
            ),
            // What a device runs on (`Device::platform`): device lists leave phones out. Empty until its next login.
            (
                "platform",
                "ALTER TABLE devices ADD COLUMN platform TEXT NOT NULL DEFAULT ''",
            ),
            // The name the account gave the device (`RenameDevice`; empty: its own, as its logins say). Logins keep
            // `name` up to date and leave this alone.
            (
                "custom_name",
                "ALTER TABLE devices ADD COLUMN custom_name TEXT NOT NULL DEFAULT ''",
            ),
            (
                "registration",
                "ALTER TABLE devices ADD COLUMN registration TEXT NOT NULL DEFAULT ''",
            ),
        ] {
            let present: bool = db
                .prepare("SELECT 1 FROM pragma_table_info('devices') WHERE name = ?1")
                .and_then(|mut query| query.exists([column]))
                .map_err(|e| e.to_string())?;
            if !present {
                db.execute_batch(definition).map_err(|e| e.to_string())?;
            }
        }
        // Help IDs (short numbers for helping someone of another account), unique when set.
        let has_help_id: bool = db
            .prepare("SELECT 1 FROM pragma_table_info('devices') WHERE name = 'help_id'")
            .and_then(|mut query| query.exists([]))
            .map_err(|e| e.to_string())?;
        if !has_help_id {
            db.execute_batch(
                "ALTER TABLE devices ADD COLUMN help_id TEXT NOT NULL DEFAULT '';
                 CREATE UNIQUE INDEX IF NOT EXISTS devices_help_id ON devices(help_id) WHERE help_id != '';",
            )
            .map_err(|e| e.to_string())?;
        }
        // The operator's settings (`queqiao-server punch`) and the sessions' anonymous path counts: by day, NAT kinds, method
        // and how long to direct, with no device, account or address.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS path_stats (
                 day INTEGER NOT NULL, local_nat TEXT NOT NULL, remote_nat TEXT NOT NULL, method TEXT NOT NULL,
                 bucket TEXT NOT NULL, count INTEGER NOT NULL,
                 PRIMARY KEY (day, local_nat, remote_nat, method, bucket));",
        )
        .map_err(|e| e.to_string())?;
        // Old accounts/pin columns were reported by the relay itself. Approval always starts empty.
        for column in ["approved_accounts", "approved_pin", "standby_grant"] {
            let present = db
                .prepare("SELECT 1 FROM pragma_table_info('relays') WHERE name = ?1")
                .and_then(|mut query| query.exists([column]))
                .map_err(|e| e.to_string())?;
            if !present {
                db.execute_batch(&format!(
                    "ALTER TABLE relays ADD COLUMN {column} TEXT NOT NULL DEFAULT ''"
                ))
                .map_err(|e| e.to_string())?;
            }
        }
        // Legacy memberships keep the empty registration until removal. Every newly enrolled device gets
        // a fresh value, so reusing its public device id cannot reinstate a socket from the old registration.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS membership_removals (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT, event TEXT NOT NULL UNIQUE,
                 user_id INTEGER NOT NULL, device TEXT NOT NULL, at INTEGER NOT NULL);
             CREATE TRIGGER IF NOT EXISTS membership_removed_event AFTER INSERT ON settings
             WHEN NEW.name GLOB 'membership.revoke.*' BEGIN
                 INSERT INTO membership_removals(event,user_id,device,at)
                 VALUES(NEW.name,json_extract(NEW.value,'$[0]'),json_extract(NEW.value,'$[1]'),json_extract(NEW.value,'$[2]'))
                 ON CONFLICT(event) DO NOTHING;
             END;
             INSERT INTO settings(name,value) SELECT 'account_id_high_water', CAST(COALESCE(MAX(id),0) AS TEXT)
                 FROM users WHERE true ON CONFLICT(name) DO UPDATE SET value=excluded.value
                 WHERE CAST(excluded.value AS INTEGER)>CAST(value AS INTEGER);
             CREATE TRIGGER IF NOT EXISTS remember_account_id AFTER INSERT ON users BEGIN
                 INSERT INTO settings(name,value) VALUES('account_id_high_water',CAST(NEW.id AS TEXT))
                 ON CONFLICT(name) DO UPDATE SET value=excluded.value
                 WHERE NEW.id>CAST(value AS INTEGER);
             END;"
        ).map_err(|e| e.to_string())?;
        let store = Store {
            db,
            membership_lock: path.with_extension("membership.lock"),
        };
        // The change log a standby copies the accounts from (replica.rs).
        store.install_change_log()?;
        Ok(store)
    }

    /// Called by the administrator. A new grant invalidates streams using the previous approval.
    pub fn approve_standby(&self, name: &str, accounts: &str, pin: &str) -> Result<(), String> {
        let address = accounts
            .parse::<std::net::SocketAddr>()
            .map_err(|_| "expected IP:port")?;
        if address.ip().is_unspecified() || address.port() == 0 {
            return Err("expected a reachable standby IP and nonzero port".into());
        }
        if pin.len() != 64 || !pin.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("expected a SHA-256 certificate fingerprint in hex".into());
        }
        let changed = self.db
            .execute(
                "UPDATE relays SET approved_accounts=?2, approved_pin=?3, standby_grant=lower(hex(randomblob(16))) WHERE name=?1",
                params![name, address.to_string(), pin.to_ascii_lowercase()],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err(format!("no relay {name}"));
        }
        Ok(())
    }

    pub fn revoke_standby(&self, name: &str) -> Result<(), String> {
        let changed = self.db.execute(
            "UPDATE relays SET approved_accounts='', approved_pin='', standby_grant='' WHERE name=?1",
            [name],
        ).map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err(format!("no relay {name}"));
        }
        Ok(())
    }

    pub fn standby_grant(
        &self,
        name: &str,
        key: &[u8; 32],
        accounts: &str,
        pin: &str,
    ) -> Result<Option<String>, String> {
        let Ok(address) = accounts.parse::<std::net::SocketAddr>() else {
            return Ok(None);
        };
        self.db.query_row(
            "SELECT standby_grant FROM relays WHERE name=?1 AND secret=?2 AND approved_accounts=?3 AND approved_pin=?4 AND standby_grant!=''",
            params![name, hex(key), address.to_string(), pin.to_ascii_lowercase()], |row| row.get(0),
        ).optional().map_err(|e| e.to_string())
    }

    pub fn standby_grant_current(&self, name: &str, grant: &str) -> Result<bool, String> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM relays WHERE name=?1 AND standby_grant=?2 AND standby_grant!='')",
            params![name, grant], |row| row.get(0),
        ).map_err(|e| e.to_string())
    }

    /// The standbys' account addresses and certificate fingerprints.
    pub fn standbys(&self) -> Result<Vec<(String, String)>, String> {
        let mut query = self
            .db
            .prepare(
                "SELECT approved_accounts, approved_pin FROM relays WHERE standby_grant != '' ORDER BY name",
            )
            .map_err(|e| e.to_string())?;
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    /// A relay server that may join (`queqiao-server add-relay`): its key (32 random bytes) to give it, once. A name
    /// that has one already gets a new one (the old key stops working at its next connection).
    pub fn add_relay(&self, name: &str) -> Result<[u8; 32], String> {
        if !valid_relay_name(name) {
            return Err("a relay name is 1 to 32 letters, digits, - or _".into());
        }
        let key: [u8; 32] = random_bytes(32)?
            .try_into()
            .map_err(|_| "no random bytes".to_string())?;
        self.db
            .execute(
                "INSERT INTO relays (name, secret, created) VALUES (?1, ?2, ?3)
                 ON CONFLICT(name) DO UPDATE SET secret = excluded.secret, created = excluded.created,
                     approved_accounts='', approved_pin='', standby_grant='', accounts='', pin=''",
                params![name, hex(&key), now()],
            )
            .map_err(|e| e.to_string())?;
        Ok(key)
    }

    /// A relay's key, if it may join.
    pub fn relay_key(&self, name: &str) -> Result<Option<[u8; 32]>, String> {
        let secret: Option<String> = self
            .db
            .query_row("SELECT secret FROM relays WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(secret
            .and_then(|secret| unhex(&secret))
            .and_then(|key| key.try_into().ok()))
    }

    /// Punching as the operator set it (`queqiao-server punch`): on, no round limit and reports on until set.
    pub fn punch_settings(&self) -> Result<PunchSettings, String> {
        let value = |name: &str| -> Result<Option<String>, String> {
            self.db
                .query_row(
                    "SELECT value FROM settings WHERE name = ?1",
                    [name],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())
        };
        Ok(PunchSettings {
            enabled: value("punch.enabled")?.is_none_or(|value| value != "off"),
            rounds: value("punch.rounds")?
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            reports: value("punch.reports")?.is_none_or(|value| value != "off"),
        })
    }

    pub fn set_punch_settings(&self, settings: &PunchSettings) -> Result<(), String> {
        let word = |on: bool| if on { "on" } else { "off" };
        for (name, value) in [
            ("punch.enabled", word(settings.enabled).to_string()),
            ("punch.rounds", settings.rounds.to_string()),
            ("punch.reports", word(settings.reports).to_string()),
        ] {
            self.db
                .execute(
                    "INSERT INTO settings (name, value) VALUES (?1, ?2)
                     ON CONFLICT(name) DO UPDATE SET value = excluded.value",
                    params![name, value],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Whether this server's own relay goes after the others (`queqiao-server own-relay last`); before, as any other.
    pub fn own_relay_last(&self) -> Result<bool, String> {
        Ok(self.setting("own_relay")?.as_deref() == Some("last"))
    }

    pub fn set_own_relay_last(&self, last: bool) -> Result<(), String> {
        self.set_setting("own_relay", if last { "last" } else { "normal" })
    }

    /// Failover (failover.rs) as the operator set it: on or off (off until set), and the voters: the relays named
    /// (`--voters`), or every relay of the server when none are.
    pub fn failover_settings(&self) -> Result<(bool, Vec<String>), String> {
        let on = self.setting("failover")?.as_deref() == Some("on");
        let mut named: Vec<String> = self
            .setting("failover.voters")?
            .unwrap_or_default()
            .split(' ')
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        named.sort_unstable();
        named.dedup();
        let voters = if named.is_empty() {
            self.relays()?.into_iter().map(|(name, _)| name).collect()
        } else {
            named
        };
        Ok((on, voters))
    }

    /// A setting the operator stored, by name.
    pub fn setting(&self, name: &str) -> Result<Option<String>, String> {
        self.db
            .query_row(
                "SELECT value FROM settings WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    pub fn set_setting(&self, name: &str, value: &str) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO settings (name, value) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET value = excluded.value",
                params![name, value],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// The STUN servers on one carrier's addresses each (`queqiao-server carrier-stun`), host:port, in the order set.
    pub fn carrier_stun(&self) -> Result<Vec<String>, String> {
        let value: Option<String> = self
            .db
            .query_row(
                "SELECT value FROM settings WHERE name = 'carrier_stun'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(value
            .unwrap_or_default()
            .split(' ')
            .filter(|address| !address.is_empty())
            .map(str::to_string)
            .collect())
    }

    pub fn set_carrier_stun(&self, servers: &[String]) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO settings (name, value) VALUES ('carrier_stun', ?1)
                 ON CONFLICT(name) DO UPDATE SET value = excluded.value",
                params![servers.join(" ")],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// One session's path report counted (today, its NAT kinds, method, how long to direct in steps); counts older
    /// than `PATH_STATS_DAYS` go.
    pub fn record_path(&self, report: &PathReport) -> Result<(), String> {
        let day = now() / 86_400;
        self.db
            .execute(
                "INSERT INTO path_stats (day, local_nat, remote_nat, method, bucket, count)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1)
                 ON CONFLICT(day, local_nat, remote_nat, method, bucket) DO UPDATE SET count = count + 1",
                params![
                    day,
                    report.local_nat,
                    report.remote_nat,
                    report.method,
                    path_bucket(report)
                ],
            )
            .map_err(|e| e.to_string())?;
        self.db
            .execute(
                "DELETE FROM path_stats WHERE day < ?1",
                [day - PATH_STATS_DAYS],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The counts of the last `days` days, summed over them: (viewer's NAT, agent's NAT, method, time to direct,
    /// sessions), most sessions first.
    pub fn path_stats(&self, days: i64) -> Result<Vec<PathRow>, String> {
        let mut query = self
            .db
            .prepare(
                "SELECT local_nat, remote_nat, method, bucket, SUM(count) FROM path_stats WHERE day > ?1
                 GROUP BY local_nat, remote_nat, method, bucket ORDER BY SUM(count) DESC, local_nat, remote_nat",
            )
            .map_err(|e| e.to_string())?;
        let rows = query
            .query_map([now() / 86_400 - days], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    /// The relays that may join, by name (with when they were added, Unix seconds).
    pub fn relays(&self) -> Result<Vec<(String, i64)>, String> {
        let mut query = self
            .db
            .prepare("SELECT name, created FROM relays ORDER BY name")
            .map_err(|e| e.to_string())?;
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    /// Takes a relay out (a running server drops it at once: its key is looked up at each connection and report);
    /// false when there was none of that name.
    pub fn remove_relay(&self, name: &str) -> Result<bool, String> {
        self.db
            .execute("DELETE FROM relays WHERE name = ?1", [name])
            .map(|count| count > 0)
            .map_err(|e| e.to_string())
    }

    pub fn add_user(&self, name: &str, password: &str) -> Result<(), String> {
        if name.trim().is_empty() || password.len() < 8 {
            return Err("a user name and a password of at least 8 characters are needed".into());
        }
        self.add_user_hashed(name, &hash_password(password)?)
    }

    /// A new user with a password hashed already (new_password_hash, without the store's lock).
    pub fn add_user_hashed(&self, name: &str, hash: &str) -> Result<(), String> {
        if self.user_exists(name)? {
            return Err("that user name is taken".into());
        }
        self.db
            .execute(
                "INSERT INTO users (id, name, password, created)
                 SELECT MAX(COALESCE((SELECT MAX(id) FROM users),0),
                            COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE name='account_id_high_water'),0))+1, ?1, ?2, ?3",
                params![name, hash, now()],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Takes a user out with their devices and logins; false when there is no such user.
    pub fn remove_user(&mut self, name: &str) -> Result<bool, String> {
        let transaction = self.db.transaction().map_err(|e| e.to_string())?;
        let id: Option<i64> = transaction
            .query_row(
                "SELECT id FROM users WHERE name = ?1 COLLATE NOCASE",
                params![name],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(id) = id else {
            return Ok(false);
        };
        Self::record_removals(&transaction, id, None)?;
        for statement in [
            "DELETE FROM refresh_tokens WHERE user_id = ?1",
            "DELETE FROM devices WHERE user_id = ?1",
            "DELETE FROM users WHERE id = ?1",
        ] {
            transaction
                .execute(statement, params![id])
                .map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// The account a device belongs to, if it is known.
    pub fn device_owner(&self, device_id: &str) -> Result<Option<i64>, String> {
        self.db
            .query_row(
                "SELECT user_id FROM devices WHERE id = ?1",
                params![device_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    /// Whether `device_id` may log in to the account `user_id`, asked before the password is checked: not a device of
    /// another account, and not a new one past MAX_DEVICES.
    pub fn device_admissible(
        &self,
        user_id: i64,
        device_id: &str,
        name: &str,
        machine: &str,
    ) -> Result<(), String> {
        match self.device_owner(device_id)? {
            Some(owner) if owner != user_id => Err("this device belongs to another account".into()),
            Some(_) => Ok(()),
            // A reinstalled PC takes its earlier device's place, even in a full account.
            None if !self
                .same_machine(user_id, device_id, name, machine)?
                .is_empty() =>
            {
                Ok(())
            }
            None => {
                let devices: i64 = self
                    .db
                    .query_row(
                        "SELECT COUNT(*) FROM devices WHERE user_id = ?1",
                        params![user_id],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if devices >= MAX_DEVICES {
                    return Err(format!(
                        "this account has {MAX_DEVICES} devices, the most it may have: remove one first"
                    ));
                }
                Ok(())
            }
        }
    }

    pub fn user_exists(&self, name: &str) -> Result<bool, String> {
        self.db
            .prepare("SELECT 1 FROM users WHERE name = ?1 COLLATE NOCASE")
            .and_then(|mut query| query.exists(params![name]))
            .map_err(|e| e.to_string())
    }

    /// The user if the password is right.
    #[cfg(test)]
    pub fn check_password(&self, name: &str, password: &str) -> Result<Option<UserRow>, String> {
        Ok(self.password_record(name)?.check(password))
    }

    /// A user's stored password, to be checked without the store's lock (PasswordRecord::check).
    pub fn password_record(&self, name: &str) -> Result<PasswordRecord, String> {
        let row: Option<(i64, String, String)> = self
            .db
            .query_row(
                "SELECT id, name, password FROM users WHERE name = ?1 COLLATE NOCASE",
                params![name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let (id, name, hash) = row.unwrap_or((-1, String::new(), String::new()));
        Ok(PasswordRecord { id, name, hash })
    }

    /// Records the device and its public key for the user; true if the device is new to the account. A
    /// device id that belongs to another account is refused; a different key for a known device only when
    /// `may_change_key` (a password login).
    pub fn register_device(
        &self,
        user_id: i64,
        device_id: &str,
        name: &str,
        public_key: &str,
        may_change_key: bool,
    ) -> Result<bool, String> {
        if public_key.len() != 64 || !public_key.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("bad device key".into());
        }
        let stored: Option<String> = self
            .db
            .query_row(
                "SELECT public_key FROM devices WHERE id = ?1 AND user_id = ?2",
                params![device_id, user_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        // A row without a key (a database from before device keys) gets one only with the password: a saved login
        // alone could otherwise set any key (the security review of 2026-11-22).
        if let Some(stored) = stored
            && !may_change_key
        {
            if stored.is_empty() {
                return Err(
                    "the server has no key for this device yet: log in with the password".into(),
                );
            }
            if !stored.eq_ignore_ascii_case(public_key) {
                return Err("this device has a new key: log in with the password".into());
            }
        }
        let owner: Option<i64> = self
            .db
            .query_row(
                "SELECT user_id FROM devices WHERE id = ?1",
                params![device_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match owner {
            Some(owner) if owner != user_id => Err("this device belongs to another account".into()),
            Some(_) => {
                self.db
                    .execute(
                        "UPDATE devices SET name = ?2, last_seen = ?3, public_key = ?4 WHERE id = ?1",
                        params![device_id, name, now(), public_key.to_ascii_lowercase()],
                    )
                    .map_err(|e| e.to_string())?;
                Ok(false)
            }
            None => {
                // MAX_DEVICES an account at most (the security review of 2026-11-22: new device ids without end got
                // around the relay's quota per device, and the device list sent on every connect grew with them).
                let devices: i64 = self
                    .db
                    .query_row(
                        "SELECT COUNT(*) FROM devices WHERE user_id = ?1",
                        params![user_id],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if devices >= MAX_DEVICES {
                    return Err(format!(
                        "this account has {MAX_DEVICES} devices, the most it may have: remove one first"
                    ));
                }
                self.db
                    .execute(
                        "INSERT INTO devices (id, user_id, name, created, last_seen, public_key, registration)
                         VALUES (?1, ?2, ?3, ?4, ?4, ?5, lower(hex(randomblob(16))))",
                        params![device_id, user_id, name, now(), public_key.to_ascii_lowercase()],
                    )
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }
        }
    }

    /// A new refresh token for one program (agent or viewer) of the device; its earlier token stops working.
    pub fn issue_refresh_token(
        &self,
        user_id: i64,
        device_id: &str,
        role: &str,
    ) -> Result<String, String> {
        self.db
            .execute(
                "DELETE FROM refresh_tokens WHERE device_id = ?1 AND role = ?2",
                params![device_id, role],
            )
            .map_err(|e| e.to_string())?;
        let token = random_hex(32)?;
        let expires = now() + TOKEN_DAYS * 86_400;
        self.db
            .execute(
                "INSERT INTO refresh_tokens (hash, device_id, role, user_id, expires) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![sha256_hex(token.as_bytes()), device_id, role, user_id, expires],
            )
            .map_err(|e| e.to_string())?;
        Ok(token)
    }

    /// The user a refresh token belongs to, if it is valid for this device and program.
    pub fn check_refresh_token(
        &self,
        token: &str,
        device_id: &str,
        role: &str,
    ) -> Result<Option<UserRow>, String> {
        self.db
            .query_row(
                "SELECT u.id, u.name FROM refresh_tokens t JOIN users u ON u.id = t.user_id
                 WHERE t.hash = ?1 AND t.device_id = ?2 AND t.role = ?3 AND t.expires > ?4",
                params![sha256_hex(token.as_bytes()), device_id, role, now()],
                |r| {
                    Ok(UserRow {
                        id: r.get(0)?,
                        name: r.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    /// The user's other devices on the same PC under the same name: what a password login of `device_id` replaces
    /// (the PC was reinstalled and made a new device id; its earlier device stayed in the list, offline, 2026-11-26).
    /// Nothing for an empty tag (programs from before it). The name too, so two PCs cloned from one image (one
    /// machine id) and named apart never replace each other.
    pub fn same_machine(
        &self,
        user_id: i64,
        device_id: &str,
        name: &str,
        machine: &str,
    ) -> Result<Vec<String>, String> {
        if machine.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = self
            .db
            .prepare(
                "SELECT id FROM devices WHERE user_id = ?1 AND id != ?2 AND name = ?3 AND machine = ?4 ORDER BY id",
            )
            .map_err(|e| e.to_string())?;
        let rows = query
            .query_map(
                params![user_id, device_id, name, machine.to_ascii_lowercase()],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<String>, _>>()
            .map_err(|e| e.to_string())
    }

    /// Records the PC a device runs on (see [`Store::same_machine`]).
    pub fn set_machine(&self, device_id: &str, machine: &str) -> Result<(), String> {
        self.db
            .execute(
                "UPDATE devices SET machine = ?2 WHERE id = ?1",
                params![device_id, machine.to_ascii_lowercase()],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Records what a device runs on (`Device::platform`), as its login said: one of `PLATFORMS` (the hub checks it).
    pub fn set_platform(&self, device_id: &str, platform: &str) -> Result<(), String> {
        self.db
            .execute(
                "UPDATE devices SET platform = ?2 WHERE id = ?1",
                params![device_id, platform],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// What a device runs on, as last recorded (empty when unknown).
    pub fn platform(&self, device_id: &str) -> Result<String, String> {
        self.db
            .query_row(
                "SELECT platform FROM devices WHERE id = ?1",
                [device_id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::unwrap_or_default)
            .map_err(|e| e.to_string())
    }

    /// Removes a device of the user with its refresh tokens; false if the user has no such device.
    pub fn remove_device(&self, user_id: i64, device_id: &str) -> Result<bool, String> {
        let transaction = self.db.unchecked_transaction().map_err(|e| e.to_string())?;
        let owned: bool = transaction
            .query_row(
                "SELECT 1 FROM devices WHERE id = ?1 AND user_id = ?2",
                params![device_id, user_id],
                |_| Ok(true),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(false);
        if !owned {
            return Ok(false);
        }
        Self::record_removals(&transaction, user_id, Some(device_id))?;
        transaction
            .execute(
                "DELETE FROM refresh_tokens WHERE device_id = ?1",
                params![device_id],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute("DELETE FROM devices WHERE id = ?1", params![device_id])
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(true)
    }

    // Replicate real withdrawals as immutable settings. A standby rebuilding a snapshot deletes and
    // re-adds rows internally; those bookkeeping deletes must never revoke every device's TURN access.
    fn record_removals(db: &Connection, user_id: i64, device: Option<&str>) -> Result<(), String> {
        db.execute(
            "INSERT INTO settings(name,value)
             SELECT 'membership.revoke.'||lower(hex(randomblob(16))), json_array(user_id,id,unixepoch())
             FROM devices WHERE user_id=?1 AND (?2 IS NULL OR id=?2)",
            params![user_id,device],
        ).map(|_| ()).map_err(|e| e.to_string())
    }

    pub fn registration(&self, user_id: i64, device: &str) -> Result<Option<String>, String> {
        self.db
            .query_row(
                "SELECT registration FROM devices WHERE user_id=?1 AND id=?2",
                params![user_id, device],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    pub fn membership_removals(&self, after: i64) -> Result<Vec<RemovedDevice>, String> {
        let mut query = self.db.prepare(
            "SELECT seq,user_id,device,at FROM membership_removals WHERE seq>?1 ORDER BY seq LIMIT 256"
        ).map_err(|e| e.to_string())?;
        query
            .query_map([after], |row| {
                Ok(RemovedDevice {
                    seq: row.get(0)?,
                    user_id: row.get(1)?,
                    device: row.get(2)?,
                    at: row.get::<_, i64>(3)?.max(0) as u64,
                })
            })
            .and_then(|rows| rows.collect())
            .map_err(|e| e.to_string())
    }

    pub fn prune_membership_removals(&self, through: i64) -> Result<(), String> {
        let tx = self.db.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM settings WHERE name IN (SELECT event FROM membership_removals WHERE seq<=?1 AND at<unixepoch()-?2)",
            params![through,crate::turn::CREDENTIAL_SECONDS as i64]).map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM membership_removals WHERE seq<=?1 AND at < unixepoch()-?2",
            params![through, crate::turn::CREDENTIAL_SECONDS as i64],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// Sets a new password after checking the old one, and revokes every refresh token of the account.
    #[cfg(test)]
    pub fn change_password(
        &self,
        user_id: i64,
        name: &str,
        old: &str,
        new: &str,
    ) -> Result<(), String> {
        if new.len() < 8 {
            return Err("the new password needs at least 8 characters".into());
        }
        if self
            .check_password(name, old)?
            .is_none_or(|user| user.id != user_id)
        {
            return Err("the current password is wrong".into());
        }
        self.set_password_hash(user_id, &hash_password(new)?)
    }

    /// Sets a password hashed already (new_password_hash) and revokes every refresh token of the account.
    pub fn set_password_hash(&self, user_id: i64, hash: &str) -> Result<(), String> {
        self.db
            .execute(
                "UPDATE users SET password = ?2 WHERE id = ?1",
                params![user_id, hash],
            )
            .map_err(|e| e.to_string())?;
        self.db
            .execute(
                "DELETE FROM refresh_tokens WHERE user_id = ?1",
                params![user_id],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Logs one program of a device out: its refresh token stops working.
    pub fn revoke_token(&self, device_id: &str, role: &str) -> Result<(), String> {
        self.db
            .execute(
                "DELETE FROM refresh_tokens WHERE device_id = ?1 AND role = ?2",
                params![device_id, role],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The account's devices: id, name and public key, oldest first.
    /// The device's help ID: a 9-digit number, made when first asked for and kept.
    pub fn help_id(&self, device_id: &str) -> Result<String, String> {
        let existing: String = self
            .db
            .query_row(
                "SELECT help_id FROM devices WHERE id = ?1",
                [device_id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !existing.is_empty() {
            return Ok(existing);
        }
        for _ in 0..50 {
            let mut bytes = [0u8; 8];
            getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
            let candidate = (100_000_000 + u64::from_le_bytes(bytes) % 900_000_000).to_string();
            let taken = self
                .db
                .prepare("SELECT 1 FROM devices WHERE help_id = ?1")
                .and_then(|mut query| query.exists([&candidate]))
                .map_err(|e| e.to_string())?;
            if !taken {
                self.db
                    .execute(
                        "UPDATE devices SET help_id = ?1 WHERE id = ?2",
                        [&candidate, device_id],
                    )
                    .map_err(|e| e.to_string())?;
                return Ok(candidate);
            }
        }
        Err("no free help ID".into())
    }

    /// A new help ID for the device: the old one is given up (it no longer finds the device) and a new one made.
    pub fn new_help_id(&self, device_id: &str) -> Result<String, String> {
        self.db
            .execute("UPDATE devices SET help_id = '' WHERE id = ?1", [device_id])
            .map_err(|e| e.to_string())?;
        self.help_id(device_id)
    }

    /// (device id, user id, name, public key) of the device with this help ID.
    pub fn device_by_help_id(
        &self,
        help_id: &str,
    ) -> Result<Option<(String, i64, String, String)>, String> {
        if help_id.is_empty() {
            return Ok(None);
        }
        self.db
            .query_row(
                "SELECT id, user_id, CASE WHEN custom_name != '' THEN custom_name ELSE name END, public_key FROM devices WHERE help_id = ?1",
                [help_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    pub fn set_macs(&self, device_id: &str, macs: &[String]) -> Result<(), String> {
        self.db
            .execute(
                "UPDATE devices SET macs = ?1 WHERE id = ?2",
                params![macs.join(","), device_id],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn set_last_address(&self, device_id: &str, address: &str) -> Result<(), String> {
        self.db
            .execute(
                "UPDATE devices SET last_address = ?1 WHERE id = ?2",
                params![address, device_id],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// What waking a device needs to know about it.
    pub fn wake_info(&self, device_id: &str) -> Result<Option<WakeInfo>, String> {
        self.db
            .query_row(
                "SELECT user_id, CASE WHEN custom_name != '' THEN custom_name ELSE name END, macs, last_address FROM devices WHERE id = ?1",
                [device_id],
                |row| {
                    let macs: String = row.get(2)?;
                    Ok(WakeInfo {
                        user_id: row.get(0)?,
                        name: row.get(1)?,
                        macs: macs
                            .split(',')
                            .filter(|m| !m.is_empty())
                            .map(str::to_string)
                            .collect(),
                        address: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    pub fn public_key(&self, device_id: &str) -> Result<String, String> {
        self.db
            .query_row(
                "SELECT public_key FROM devices WHERE id = ?1",
                [device_id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    }

    /// The name the account gives a device of `user_id` (the user, 2026-12-02: "Let users rename devices"): kept by the
    /// server, shown everywhere instead of the device's own, and left alone by its logins. Its own name, or an empty
    /// one, gives it its own back. False if the user has no such device.
    pub fn rename_device(&self, user_id: i64, device_id: &str, name: &str) -> Result<bool, String> {
        self.db
            .execute(
                "UPDATE devices SET custom_name = CASE WHEN name = ?3 THEN '' ELSE ?3 END WHERE id = ?1 AND user_id = ?2",
                params![device_id, user_id, name],
            )
            .map(|changed| changed > 0)
            .map_err(|e| e.to_string())
    }

    /// The name the account gave the device, if it gave one.
    pub fn custom_name(&self, device_id: &str) -> Result<Option<String>, String> {
        self.db
            .query_row(
                "SELECT custom_name FROM devices WHERE id = ?1",
                [device_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map(|name| name.filter(|name| !name.is_empty()))
            .map_err(|e| e.to_string())
    }

    /// The device's name as others see it: the account's, else its own.
    pub fn shown_name(&self, device_id: &str) -> Result<Option<String>, String> {
        self.db
            .query_row(
                "SELECT CASE WHEN custom_name != '' THEN custom_name ELSE name END FROM devices WHERE id = ?1",
                [device_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    /// The user's devices: id, name, public key and platform, oldest first.
    pub fn devices(&self, user_id: i64) -> Result<Vec<StoredDevice>, String> {
        let mut query = self
            .db
            .prepare(
                "SELECT id, CASE WHEN custom_name != '' THEN custom_name ELSE name END, public_key, platform FROM devices WHERE user_id = ?1 ORDER BY created",
            )
            .map_err(|e| e.to_string())?;
        let rows = query
            .query_map(params![user_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
}

/// A device as [`Store::devices`] lists it: id, name, public key, platform.
pub type StoredDevice = (String, String, String, String);

/// "argon2id$m=..,t=..,p=..$<salt hex>$<hash hex>" (the parameters are kept, so they can change later).
/// Devices an account may have at most.
pub const MAX_DEVICES: i64 = 64;

/// A user's stored password (its Argon2 hash), read under the store's lock and checked without it: hashing takes
/// tens of milliseconds, and every other connection waited for the lock meanwhile (the security review of 2026-11-22).
/// An unknown user's never matches (and still costs one hash, so the answer takes the same time).
pub struct PasswordRecord {
    /// -1 for a name no account has (its check always fails).
    pub id: i64,
    name: String,
    hash: String,
}

impl PasswordRecord {
    pub fn check(&self, password: &str) -> Option<UserRow> {
        (verify_password(password, &self.hash) && self.id >= 0).then(|| UserRow {
            id: self.id,
            name: self.name.clone(),
        })
    }
}

/// A new password's hash, made without the store's lock (add_user_hashed, set_password_hash).
pub fn new_password_hash(password: &str) -> Result<String, String> {
    hash_password(password)
}

fn hash_password(password: &str) -> Result<String, String> {
    let salt = random_bytes(16)?;
    let hash = argon2(password, &salt, MEMORY_KIB, PASSES, LANES)?;
    Ok(format!(
        "argon2id$m={MEMORY_KIB},t={PASSES},p={LANES}${}${}",
        hex(&salt),
        hex(&hash)
    ))
}

fn verify_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    let [_, settings, salt, expected] = parts[..] else {
        // Unknown user: still do the work of one hash.
        let _ = argon2(password, &[0; 16], MEMORY_KIB, PASSES, LANES);
        return false;
    };
    let value = |key: &str| {
        settings
            .split(',')
            .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.parse::<u32>().ok()))
    };
    let (Some(m), Some(t), Some(p), Some(salt)) =
        (value("m="), value("t="), value("p="), unhex(salt))
    else {
        return false;
    };
    match argon2(password, &salt, m, t, p) {
        Ok(hash) => constant_time_eq(hex(&hash).as_bytes(), expected.as_bytes()),
        Err(_) => false,
    }
}

fn argon2(
    password: &str,
    salt: &[u8],
    memory: u32,
    passes: u32,
    lanes: u32,
) -> Result<Vec<u8>, String> {
    let params = Params::new(memory, passes, lanes, Some(32)).map_err(|e| e.to_string())?;
    let mut out = vec![0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn random_bytes(count: usize) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0u8; count];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

pub fn random_hex(count: usize) -> Result<String, String> {
    Ok(hex(&random_bytes(count)?))
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(Sha256::digest(data).as_slice())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A relay's name: what the lists and logs show, so plain (1 to 32 of a-z, A-Z, 0-9, - and _).
pub fn valid_relay_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// One line of `path_stats`: the viewer's NAT kind, the agent's, how it went direct, the time to direct, sessions.
pub type PathRow = (String, String, String, String, i64);

/// How long the path counts are kept.
const PATH_STATS_DAYS: i64 = 90;

/// How long a session took to its first direct path, in steps (only steps are kept): "relayed" when it never was.
fn path_bucket(report: &PathReport) -> &'static str {
    match (report.direct, report.ms) {
        (false, _) => "relayed",
        (true, 0..1_000) => "under 1 s",
        (true, 1_000..3_000) => "1-3 s",
        (true, 3_000..5_000) => "3-5 s",
        (true, 5_000..10_000) => "5-10 s",
        (true, 10_000..30_000) => "10-30 s",
        (true, _) => "30 s and more",
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmed_removals_survive_restart_and_standby_snapshot_replay() {
        let dir =
            std::env::temp_dir().join(format!("queqiao-withdraw-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let primary_path = dir.join("primary.db");
        let replica_path = dir.join("standby.db");
        let _ = std::fs::remove_file(&primary_path);
        let _ = std::fs::remove_file(&replica_path);
        let primary = Store::open(&primary_path).unwrap();
        primary.add_user("alice", "correct horse").unwrap();
        let owner = primary.password_record("alice").unwrap().id;
        for device in ["removed", "active"] {
            primary
                .register_device(owner, device, device, &"ab".repeat(32), true)
                .unwrap();
        }
        assert!(primary.remove_device(owner, "removed").unwrap());
        drop(primary);
        let primary = Store::open(&primary_path).unwrap();
        let durable = primary.membership_removals(0).unwrap();
        assert_eq!(durable.len(), 1);
        let crate::replica::Batch::Copy { upto, rows } = primary.next_for_standby(0).unwrap()
        else {
            panic!("expected snapshot")
        };
        let mut standby = Store::open(&replica_path).unwrap();
        for _ in 0..2 {
            standby.apply_changes(true, &rows, upto).unwrap();
            let removals = standby.membership_removals(0).unwrap();
            assert_eq!(removals.len(), 1);
            assert_eq!(
                (&removals[0].device, removals[0].at),
                (&durable[0].device, durable[0].at)
            );
            assert_eq!(
                standby.registration(owner, "active").unwrap(),
                primary.registration(owner, "active").unwrap()
            );
        }
        drop((primary, standby));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_renamed_device_keeps_the_accounts_name_through_its_logins() {
        let dir = std::env::temp_dir().join(format!("queqiao-store-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        store.add_user("alice", "a long password").unwrap();
        store.add_user("bob", "another password").unwrap();
        let alice = store.password_record("alice").unwrap().id;
        let bob = store.password_record("bob").unwrap().id;
        let key = "ab".repeat(32);
        store
            .register_device(alice, "device-0001", "DESKTOP-7Q2", &key, true)
            .unwrap();
        assert!(
            store
                .rename_device(alice, "device-0001", "Study PC")
                .unwrap()
        );
        // Another account cannot rename it.
        assert!(!store.rename_device(bob, "device-0001", "Mine now").unwrap());
        let shown = || store.devices(alice).unwrap()[0].1.clone();
        assert_eq!(shown(), "Study PC");
        assert_eq!(
            store.shown_name("device-0001").unwrap().as_deref(),
            Some("Study PC")
        );
        // Its logins keep its own name up to date and leave the account's alone.
        store
            .register_device(alice, "device-0001", "DESKTOP-8R3", &key, false)
            .unwrap();
        assert_eq!(shown(), "Study PC");
        assert_eq!(
            store.custom_name("device-0001").unwrap().as_deref(),
            Some("Study PC")
        );
        // Its own name (or none) gives it its own back.
        assert!(
            store
                .rename_device(alice, "device-0001", "DESKTOP-8R3")
                .unwrap()
        );
        assert_eq!(store.custom_name("device-0001").unwrap(), None);
        assert!(
            store
                .rename_device(alice, "device-0001", "Study PC")
                .unwrap()
        );
        assert!(store.rename_device(alice, "device-0001", "").unwrap());
        assert_eq!(shown(), "DESKTOP-8R3");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn punch_settings_and_anonymous_path_counts() {
        let dir = std::env::temp_dir().join(format!("queqiao-store-punch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        // Until set: on, no limit, reports collected.
        let settings = store.punch_settings().unwrap();
        assert!(settings.enabled && settings.rounds == 0 && settings.reports);
        let off = PunchSettings {
            enabled: false,
            rounds: 3,
            reports: false,
        };
        store.set_punch_settings(&off).unwrap();
        assert_eq!(store.punch_settings().unwrap(), off);
        // Carrier STUN servers: none until set, in the order set, none again when set so.
        assert!(store.carrier_stun().unwrap().is_empty());
        let carriers = vec![
            "198.51.100.9:3478".to_string(),
            "203.0.113.9:3478".to_string(),
        ];
        store.set_carrier_stun(&carriers).unwrap();
        assert_eq!(store.carrier_stun().unwrap(), carriers);
        store.set_carrier_stun(&[]).unwrap();
        assert!(store.carrier_stun().unwrap().is_empty());
        let report = |method: &str, ms: u32| PathReport {
            local_nat: "open".into(),
            remote_nat: "linear".into(),
            direct: method != "relay",
            method: method.into(),
            ms,
        };
        for (method, ms) in [
            ("punch-socket", 4_200),
            ("punch-socket", 3_900),
            ("relay", 0),
            ("ice", 300),
        ] {
            store.record_path(&report(method, ms)).unwrap();
        }
        let rows = store.path_stats(30).unwrap();
        assert_eq!(
            rows[0],
            (
                "open".into(),
                "linear".into(),
                "punch-socket".into(),
                "3-5 s".into(),
                2
            )
        );
        assert_eq!(rows.len(), 3);
        assert!(
            rows.iter()
                .any(|row| row.2 == "relay" && row.3 == "relayed" && row.4 == 1)
        );
        // Only the fixed words count as a report.
        assert!(report("ice", 1).valid());
        assert!(
            !PathReport {
                local_nat: "192.0.2.1".into(),
                ..report("ice", 1)
            }
            .valid()
        );
        assert!(
            !PathReport {
                direct: false,
                ..report("ice", 1)
            }
            .valid()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relays_are_added_given_a_new_key_and_removed() {
        let dir = std::env::temp_dir().join(format!("queqiao-store-relays-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        assert!(store.add_relay("").is_err() && store.add_relay("bad name").is_err());
        assert!(store.add_relay(&"x".repeat(33)).is_err());
        let first = store.add_relay("shanghai").unwrap();
        assert_eq!(store.relay_key("shanghai").unwrap(), Some(first));
        assert_eq!(store.relay_key("chengdu").unwrap(), None);
        // Added again: a new key, the old one no longer matches.
        let second = store.add_relay("shanghai").unwrap();
        assert_ne!(first, second);
        assert_eq!(store.relay_key("shanghai").unwrap(), Some(second));
        store.add_relay("chengdu").unwrap();
        let names: Vec<String> = store
            .relays()
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["chengdu", "shanghai"]);
        assert!(store.remove_relay("shanghai").unwrap());
        assert!(!store.remove_relay("shanghai").unwrap());
        assert_eq!(store.relay_key("shanghai").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_names_are_one_whatever_their_case() {
        let dir = std::env::temp_dir().join(format!("queqiao-store-case-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        store.add_user("alice", "correct horse").unwrap();
        assert!(store.add_user("Alice", "another horse").is_err());
        assert!(store.add_user("ALICE", "another horse").is_err());
        assert!(store.user_exists("ALICE").unwrap());
        let row = store
            .check_password("ALICE", "correct horse")
            .unwrap()
            .unwrap();
        assert_eq!(row.name, "alice");
        assert!(
            store
                .check_password("Alice", "wrong horse")
                .unwrap()
                .is_none()
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn passwords_and_tokens() {
        let dir = std::env::temp_dir().join(format!("queqiao-store-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        store.add_user("alice", "correct horse").unwrap();
        assert!(store.add_user("alice", "another one").is_err());
        assert!(store.add_user("bob", "short").is_err());
        assert!(
            store
                .check_password("alice", "wrong horse")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .check_password("nobody", "correct horse")
                .unwrap()
                .is_none()
        );
        let user = store
            .check_password("alice", "correct horse")
            .unwrap()
            .unwrap();
        let key_a = "a".repeat(64);
        let key_b = "b".repeat(64);
        store
            .register_device(user.id, "dev1", "Laptop", &key_a, false)
            .unwrap();
        assert!(
            store
                .register_device(user.id, "dev1", "Laptop", &key_b, false)
                .is_err(),
            "resume cannot change the key"
        );
        store
            .register_device(user.id, "dev1", "Laptop", &key_b, true)
            .unwrap();
        store
            .register_device(user.id, "dev1", "Laptop", &key_b, false)
            .unwrap();
        assert!(
            store
                .register_device(user.id, "dev2", "Laptop", "not hex", true)
                .is_err()
        );
        let token = store.issue_refresh_token(user.id, "dev1", "agent").unwrap();
        assert_eq!(
            store
                .check_refresh_token(&token, "dev1", "agent")
                .unwrap()
                .unwrap()
                .name,
            "alice"
        );
        assert!(
            store
                .check_refresh_token(&token, "dev2", "agent")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .check_refresh_token(&token, "dev1", "viewer")
                .unwrap()
                .is_none()
        );
        let viewer = store
            .issue_refresh_token(user.id, "dev1", "viewer")
            .unwrap();
        let second = store.issue_refresh_token(user.id, "dev1", "agent").unwrap();
        assert!(
            store
                .check_refresh_token(&token, "dev1", "agent")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .check_refresh_token(&second, "dev1", "agent")
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .check_refresh_token(&viewer, "dev1", "viewer")
                .unwrap()
                .is_some()
        );
        store.revoke_token("dev1", "viewer").unwrap();
        assert!(
            store
                .check_refresh_token(&viewer, "dev1", "viewer")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .check_refresh_token(&second, "dev1", "agent")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store.devices(user.id).unwrap(),
            vec![("dev1".into(), "Laptop".into(), key_b.clone(), String::new())]
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_devices_and_changing_passwords() {
        let dir = std::env::temp_dir().join(format!("queqiao-store-test2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        store.add_user("carol", "correct horse").unwrap();
        let user = store
            .check_password("carol", "correct horse")
            .unwrap()
            .unwrap();
        let key = "c".repeat(64);
        assert!(
            store
                .register_device(user.id, "dev1", "PC", &key, true)
                .unwrap(),
            "new device"
        );
        assert!(
            !store
                .register_device(user.id, "dev1", "PC", &key, true)
                .unwrap(),
            "known device"
        );
        let token = store
            .issue_refresh_token(user.id, "dev1", "viewer")
            .unwrap();
        // A password change needs the current password and revokes every token of the account.
        assert!(
            store
                .change_password(user.id, "carol", "wrong horse", "new horse staple")
                .is_err()
        );
        assert!(
            store
                .change_password(user.id, "carol", "correct horse", "short")
                .is_err()
        );
        store
            .change_password(user.id, "carol", "correct horse", "new horse staple")
            .unwrap();
        assert!(
            store
                .check_refresh_token(&token, "dev1", "viewer")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .check_password("carol", "correct horse")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .check_password("carol", "new horse staple")
                .unwrap()
                .is_some()
        );
        // Only the owner removes a device; its tokens go with it.
        let token = store
            .issue_refresh_token(user.id, "dev1", "viewer")
            .unwrap();
        assert!(!store.remove_device(user.id + 1, "dev1").unwrap());
        assert!(store.remove_device(user.id, "dev1").unwrap());
        assert!(
            store
                .check_refresh_token(&token, "dev1", "viewer")
                .unwrap()
                .is_none()
        );
        assert!(store.devices(user.id).unwrap().is_empty());
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_account_has_at_most_max_devices_and_hashes_outside_the_lock() {
        let dir = std::env::temp_dir().join(format!("queqiao-store-max-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        // Made and checked the way the server does: the hash made, the record read, each without the lock.
        store
            .add_user_hashed("dora", &new_password_hash("correct horse").unwrap())
            .unwrap();
        let record = store.password_record("dora").unwrap();
        let user = record.check("correct horse").unwrap();
        assert!(record.check("wrong horse").is_none());
        assert!(store.password_record("nobody").unwrap().check("").is_none());
        for i in 0..MAX_DEVICES {
            let key = format!("{i:064x}");
            assert!(
                store
                    .register_device(user.id, &format!("d{i}"), "PC", &key, true)
                    .unwrap()
            );
        }
        let refused =
            store.register_device(user.id, "one-more", "PC", &format!("{:064x}", 999), true);
        assert!(refused.is_err_and(|e| e.contains("most it may have")));
        // Asked before the password: a new device past the most, another account's device.
        assert!(
            store
                .device_admissible(user.id, "one-more", "PC", "")
                .is_err()
        );
        assert!(store.device_admissible(user.id, "d0", "PC", "").is_ok());
        assert!(
            store
                .device_admissible(user.id + 1, "d0", "PC", "")
                .is_err()
        );
        assert!(store.device_admissible(-1, "brand-new", "PC", "").is_ok());
        // A known device still logs in.
        assert!(
            !store
                .register_device(user.id, "d0", "PC", &format!("{:064x}", 0), true)
                .unwrap()
        );
        // A reinstalled PC (a new device id, the same PC and name) takes its earlier device's place, even in a full
        // account; a PC of the same image under another name, or a program without the tag, does not.
        let machine = "ab".repeat(32);
        store.set_machine("d3", &machine).unwrap();
        assert!(
            store
                .device_admissible(user.id, "d3-again", "PC", &machine)
                .is_ok()
        );
        assert_eq!(
            store
                .same_machine(user.id, "d3-again", "PC", &machine.to_ascii_uppercase())
                .unwrap(),
            vec!["d3".to_string()]
        );
        assert!(
            store
                .same_machine(user.id, "d3-again", "Other PC", &machine)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .same_machine(user.id, "d3-again", "PC", "")
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .same_machine(user.id + 1, "d3-again", "PC", &machine)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .device_admissible(user.id, "d3-again", "Other PC", &machine)
                .is_err()
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_device_without_a_key_gets_one_only_with_the_password() {
        let dir =
            std::env::temp_dir().join(format!("queqiao-store-keyless-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        store.add_user("erin", "correct horse").unwrap();
        let user = store
            .check_password("erin", "correct horse")
            .unwrap()
            .unwrap();
        // As a database from before device keys has it.
        store
            .db
            .execute(
                "INSERT INTO devices (id, user_id, name, created, last_seen) VALUES ('old-device', ?1, 'PC', 0, 0)",
                params![user.id],
            )
            .unwrap();
        let key = format!("{:064x}", 7);
        let resumed = store.register_device(user.id, "old-device", "PC", &key, false);
        assert!(resumed.is_err_and(|e| e.contains("log in with the password")));
        assert!(
            !store
                .register_device(user.id, "old-device", "PC", &key, true)
                .unwrap()
        );
        assert_eq!(store.public_key("old-device").unwrap(), key);
        assert!(
            !store
                .register_device(user.id, "old-device", "PC", &key, false)
                .unwrap()
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_database_from_before_platforms_gets_the_column_and_keeps_what_logins_say() {
        let dir =
            std::env::temp_dir().join(format!("queqiao-store-platform-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        // A database as servers before it left it: devices without the column, a phone and a PC registered.
        let key = format!("{:064x}", 9);
        {
            let store = Store::open(&path).unwrap();
            store.add_user("frank", "correct horse").unwrap();
            let user = store
                .check_password("frank", "correct horse")
                .unwrap()
                .unwrap();
            store
                .register_device(user.id, "phone-1", "Pixel", &key, true)
                .unwrap();
            store
                .register_device(user.id, "pc-1", "Office PC", &key, true)
                .unwrap();
            store
                .db
                .execute_batch(
                    "DROP TRIGGER IF EXISTS changes_devices_insert; DROP TRIGGER IF EXISTS changes_devices_update;
                     ALTER TABLE devices DROP COLUMN registration;
                     ALTER TABLE devices DROP COLUMN platform;",
                )
                .unwrap();
        }
        let present = |store: &Store| -> bool {
            store
                .db
                .prepare("SELECT 1 FROM pragma_table_info('devices') WHERE name = 'platform'")
                .and_then(|mut query| query.exists([]))
                .unwrap()
        };
        let store = Store::open(&path).unwrap();
        assert!(
            present(&store),
            "the column is added when the database opens"
        );
        let user = store
            .check_password("frank", "correct horse")
            .unwrap()
            .unwrap();
        // Unknown until each logs in again: listed as before (a PC).
        assert_eq!(
            store.registration(user.id, "phone-1").unwrap().as_deref(),
            Some("")
        );
        // By id (both were made in the same second: the list's order between them is not fixed).
        let platforms = |store: &Store| -> Vec<(String, String)> {
            let mut rows: Vec<(String, String)> = store
                .devices(user.id)
                .unwrap()
                .into_iter()
                .map(|(id, _, _, platform)| (id, platform))
                .collect();
            rows.sort();
            rows
        };
        assert_eq!(
            platforms(&store),
            vec![
                ("pc-1".into(), String::new()),
                ("phone-1".into(), String::new())
            ]
        );
        // The phone's next login says what it is; a login again (with or without it) keeps it.
        store.set_platform("phone-1", "android").unwrap();
        store.set_platform("pc-1", "windows").unwrap();
        assert!(
            !store
                .register_device(user.id, "phone-1", "Pixel", &key, false)
                .unwrap()
        );
        assert_eq!(store.platform("phone-1").unwrap(), "android");
        assert_eq!(
            platforms(&store),
            vec![
                ("pc-1".into(), "windows".into()),
                ("phone-1".into(), "android".into())
            ]
        );
        // Changed when a login says otherwise; nothing for a device the server does not have.
        store.set_platform("pc-1", "linux").unwrap();
        assert_eq!(store.platform("pc-1").unwrap(), "linux");
        assert_eq!(store.platform("no-such-device").unwrap(), "");
        // The standbys' copy carries it (the change log's triggers were made again with the column).
        let copied: String = store
            .db
            .query_row(
                "SELECT row FROM changes WHERE tbl = 'devices' AND key = 'pc-1' ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(copied.contains("\"platform\":\"linux\""), "{copied}");
        // Kept across a restart.
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.platform("phone-1").unwrap(), "android");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
