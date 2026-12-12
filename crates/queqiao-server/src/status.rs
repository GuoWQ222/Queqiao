//! What each server tells of itself (the user, 2026-12-07, as the accounts grow: "monitoring per server: programs
//! online, CPU, memory, logins per minute and relayed Mbit/s"). Every server samples its own process and machine
//! ([`Sampler`]); a relay sends that with its load report, and the account server writes, every minute, all of it to
//! `status.json` in its data folder (and a line to `status.log`, the last 7 days), which `queqiao-server status`
//! prints. What crosses a threshold is logged as an ALERT when it starts and when it ends ([`alerts`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// A process's and its machine's use, as sampled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// The process's CPU time since the last sample, in percent of the whole machine (all its CPUs).
    pub cpu_percent: f64,
    /// The process's resident memory.
    pub rss_mb: f64,
    pub mem_total_mb: f64,
    /// What the machine could still give without swapping (MemAvailable).
    pub mem_available_mb: f64,
    pub cpus: u32,
}

/// Samples this process's use: CPU from the time it ran between two samples (Linux: /proc; elsewhere nothing).
#[derive(Default)]
pub struct Sampler {
    last: Option<(u64, Instant)>,
}

impl Sampler {
    /// The use since the last sample (the first one has no CPU figure: 0).
    pub fn sample(&mut self) -> Option<Usage> {
        let ticks = process_ticks()?;
        let now = Instant::now();
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
        let cpu_percent = match self.last {
            Some((before, at)) => {
                let seconds = now.saturating_duration_since(at).as_secs_f64();
                if seconds > 0.0 {
                    // /proc counts in USER_HZ, 100 per second on Linux.
                    ticks.saturating_sub(before) as f64 / 100.0 / seconds / f64::from(cpus) * 100.0
                } else {
                    0.0
                }
            }
            None => 0.0,
        };
        self.last = Some((ticks, now));
        let (mem_total_mb, mem_available_mb) = machine_memory().unwrap_or((0.0, 0.0));
        Some(Usage {
            cpu_percent: (cpu_percent * 10.0).round() / 10.0,
            rss_mb: process_rss_mb().unwrap_or(0.0),
            mem_total_mb,
            mem_available_mb,
            cpus,
        })
    }
}

/// User and system time this process ran, in USER_HZ ticks (/proc/self/stat's 14th and 15th fields).
fn process_ticks() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The command name (2nd field) is in parentheses and may hold spaces: the fields after its closing one.
    let rest = &stat[stat.rfind(')')? + 2..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some(utime + stime)
}

fn process_rss_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    kib_field(&status, "VmRSS:").map(|kib| kib / 1024.0)
}

fn machine_memory() -> Option<(f64, f64)> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    Some((
        kib_field(&info, "MemTotal:")? / 1024.0,
        kib_field(&info, "MemAvailable:")? / 1024.0,
    ))
}

fn kib_field(text: &str, name: &str) -> Option<f64> {
    text.lines()
        .find_map(|line| line.strip_prefix(name))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse().ok())
}

/// One relay as the account server saw it at a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RelayStatus {
    pub name: String,
    pub address: String,
    pub rate_mbps: f64,
    pub capacity_mbps: f64,
    pub allocations: u32,
    /// Seconds since its last report.
    pub seen_s: f64,
    /// Handed out now.
    pub available: bool,
    /// True only for an authenticated relay that proved its reported failover term.
    #[serde(default)]
    pub term_witness: bool,
    /// Its machine (relays before 2026-12-07 send none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// What the programs did in the last minute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Minute {
    /// Logins with a password (each an Argon2 hash).
    pub logins: u64,
    /// Saved logins resumed (a SHA-256 each).
    pub resumes: u64,
    pub signups: u64,
    /// Logins refused (a wrong password, a lockout, a token no longer valid).
    pub refused: u64,
}

/// The account server's state every minute: `status.json`, and a line of `status.log`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Unix seconds.
    pub at: u64,
    /// The server's own name (`serve --relay-name`, or the address it serves at).
    pub server: String,
    /// "primary", "standby (promoting)", "fenced" or "demoted" (failover.rs), with the term.
    pub role: String,
    pub term: i64,
    pub agents: usize,
    pub viewers: usize,
    pub minute: Minute,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    pub relays: Vec<RelayStatus>,
    /// What is over a threshold now (`alerts`).
    pub alerts: Vec<String>,
}

/// The thresholds (the account server's machine, each relay's).
const CPU_HIGH_PERCENT: f64 = 70.0;
/// CPU is high when the last this many snapshots (minutes) were all over CPU_HIGH_PERCENT.
const CPU_HIGH_MINUTES: usize = 5;
const MEMORY_LOW_SHARE: f64 = 0.15;
const RELAY_BUSY_SHARE: f64 = 0.7;
/// A relay of the server that has not reported for this long is down (they report every 2 s).
const RELAY_SILENT_S: f64 = 60.0;

/// What is over a threshold in `now`, with the snapshots before it (newest last) for what must last a while.
/// `known_relays`: every relay that may join (the relays table): one that is not among `now.relays` is down too.
/// Each the same words for as long as it lasts (the log says when one starts and ends; the figures are in the status).
pub fn alerts(now: &Snapshot, before: &[Snapshot], known_relays: &[String]) -> Vec<String> {
    let mut alerts = Vec::new();
    let low_memory = |usage: &Usage| {
        usage.mem_total_mb > 0.0 && usage.mem_available_mb < usage.mem_total_mb * MEMORY_LOW_SHARE
    };
    if let Some(usage) = &now.usage {
        let busy_minutes = std::iter::once(usage.cpu_percent)
            .chain(
                before
                    .iter()
                    .rev()
                    .map(|snapshot| snapshot.usage.map_or(0.0, |u| u.cpu_percent)),
            )
            .take(CPU_HIGH_MINUTES)
            .collect::<Vec<_>>();
        if busy_minutes.len() == CPU_HIGH_MINUTES
            && busy_minutes.iter().all(|cpu| *cpu >= CPU_HIGH_PERCENT)
        {
            alerts.push(format!(
                "account server: CPU over {CPU_HIGH_PERCENT:.0} % for {CPU_HIGH_MINUTES} minutes"
            ));
        }
        if low_memory(usage) {
            alerts.push(format!(
                "account server: memory low (under {:.0} % free)",
                MEMORY_LOW_SHARE * 100.0
            ));
        }
    }
    for relay in &now.relays {
        let name = queqiao_core::account::relay_public_name(&relay.name);
        if relay.capacity_mbps > 0.0 && relay.rate_mbps >= relay.capacity_mbps * RELAY_BUSY_SHARE {
            alerts.push(format!(
                "relay {name}: over {:.0} % of its {:.0} Mbit/s",
                RELAY_BUSY_SHARE * 100.0,
                relay.capacity_mbps
            ));
        }
        if relay.seen_s > RELAY_SILENT_S {
            alerts.push(format!(
                "relay {name}: no report for over {RELAY_SILENT_S:.0} s"
            ));
        }
        if let Some(usage) = &relay.usage
            && low_memory(usage)
        {
            alerts.push(format!(
                "relay {name}: memory low (under {:.0} % free)",
                MEMORY_LOW_SHARE * 100.0
            ));
        }
    }
    for name in known_relays {
        if !now.relays.iter().any(|relay| &relay.name == name) {
            let name = queqiao_core::account::relay_public_name(name);
            alerts.push(format!("relay {name}: not linked"));
        }
    }
    alerts
}

/// `status.log` past this size keeps its newer half (a line is 1-2 kB: about two weeks of minutes).
const LOG_MAX_BYTES: u64 = 32 << 20;

/// Writes `snapshot` as `status.json` (whole, then renamed into place) and adds it to `status.log`.
pub fn write(folder: &Path, snapshot: &Snapshot) -> Result<(), String> {
    write_within(folder, snapshot, LOG_MAX_BYTES)
}

fn write_within(folder: &Path, snapshot: &Snapshot, max_bytes: u64) -> Result<(), String> {
    use std::io::Write;
    let text = serde_json::to_string_pretty(snapshot).map_err(|e| e.to_string())?;
    let path = folder.join("status.json");
    let partial = folder.join("status.json.new");
    std::fs::write(&partial, text).map_err(|e| format!("{}: {e}", partial.display()))?;
    std::fs::rename(&partial, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    let log = folder.join("status.log");
    let line = serde_json::to_string(snapshot).map_err(|e| e.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|e| format!("{}: {e}", log.display()))?;
    writeln!(file, "{line}").map_err(|e| format!("{}: {e}", log.display()))?;
    drop(file);
    if std::fs::metadata(&log).map_or(0, |m| m.len()) > max_bytes {
        let text = std::fs::read_to_string(&log).map_err(|e| format!("{}: {e}", log.display()))?;
        let lines: Vec<&str> = text.lines().collect();
        let kept = lines[lines.len() / 2..].join("\n") + "\n";
        let partial = folder.join("status.log.new");
        std::fs::write(&partial, kept).map_err(|e| format!("{}: {e}", partial.display()))?;
        std::fs::rename(&partial, &log).map_err(|e| format!("{}: {e}", log.display()))?;
    }
    Ok(())
}

/// The snapshots of `status.log` from the last `hours`, oldest first.
pub fn history(folder: &Path, hours: u64, now: u64) -> Vec<Snapshot> {
    let since = now.saturating_sub(hours * 3600);
    std::fs::read_to_string(folder.join("status.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Snapshot>(line).ok())
        .filter(|snapshot| snapshot.at >= since)
        .collect()
}

fn usage_text(usage: Option<&Usage>) -> String {
    match usage {
        Some(usage) => format!(
            "CPU {:.1} % of {}, {:.0} MB; machine {:.0} of {:.0} MB free",
            usage.cpu_percent, usage.cpus, usage.rss_mb, usage.mem_available_mb, usage.mem_total_mb
        ),
        None => "no figures (a program before 2026-12-07)".into(),
    }
}

/// `queqiao-server status`: the last snapshot, readable.
pub fn describe(snapshot: &Snapshot, now: u64) -> String {
    let mut lines = vec![
        format!(
            "{} ({} term {}), {} s ago",
            snapshot.server,
            snapshot.role,
            snapshot.term,
            now.saturating_sub(snapshot.at)
        ),
        format!(
            "programs online: {} ({} agents, {} viewers)",
            snapshot.agents + snapshot.viewers,
            snapshot.agents,
            snapshot.viewers
        ),
        format!(
            "last minute: {} logins with a password, {} saved logins resumed, {} new accounts, {} refused",
            snapshot.minute.logins,
            snapshot.minute.resumes,
            snapshot.minute.signups,
            snapshot.minute.refused
        ),
        format!("this server: {}", usage_text(snapshot.usage.as_ref())),
        "relays:".into(),
    ];
    for relay in &snapshot.relays {
        lines.push(format!(
            "  {} {}: {:.1} of {:.0} Mbit/s, {} allocations, report {:.0} s ago{}; {}",
            queqiao_core::account::relay_public_name(&relay.name),
            relay.address,
            relay.rate_mbps,
            relay.capacity_mbps,
            relay.allocations,
            relay.seen_s,
            if relay.available {
                ""
            } else {
                " (not handed out)"
            },
            usage_text(relay.usage.as_ref())
        ));
    }
    if snapshot.alerts.is_empty() {
        lines.push("alerts: none".into());
    } else {
        lines.push("ALERTS:".into());
        lines.extend(snapshot.alerts.iter().map(|alert| format!("  {alert}")));
    }
    lines.join("\n")
}

/// `queqiao-server status --hours N`: per hour, the most programs online, the most logins in a minute, the account
/// server's highest CPU, and each relay's highest rate.
pub fn describe_history(snapshots: &[Snapshot]) -> String {
    let mut hours: BTreeMap<u64, Vec<&Snapshot>> = BTreeMap::new();
    for snapshot in snapshots {
        hours.entry(snapshot.at / 3600).or_default().push(snapshot);
    }
    let mut lines = Vec::new();
    for (hour, snapshots) in hours {
        let most =
            |f: &dyn Fn(&Snapshot) -> f64| snapshots.iter().map(|s| f(s)).fold(0.0_f64, f64::max);
        let mut relays: BTreeMap<&str, f64> = BTreeMap::new();
        for snapshot in &snapshots {
            for relay in &snapshot.relays {
                let rate = relays
                    .entry(queqiao_core::account::relay_public_name(&relay.name))
                    .or_default();
                *rate = rate.max(relay.rate_mbps);
            }
        }
        let alerts = snapshots.iter().filter(|s| !s.alerts.is_empty()).count();
        lines.push(format!(
            "hour {} (UTC {:02}:00): programs up to {:.0}, logins up to {:.0}/min (resumed up to {:.0}/min), CPU up to {:.1} %; relays up to {}{}",
            hour,
            hour % 24,
            most(&|s| (s.agents + s.viewers) as f64),
            most(&|s| s.minute.logins as f64),
            most(&|s| s.minute.resumes as f64),
            most(&|s| s.usage.map_or(0.0, |u| u.cpu_percent)),
            relays
                .iter()
                .map(|(name, rate)| format!("{name} {rate:.1}"))
                .collect::<Vec<_>>()
                .join(", "),
            if alerts > 0 {
                format!(" Mbit/s; alerts in {alerts} minutes")
            } else {
                " Mbit/s".into()
            }
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(cpu: f64, available: f64) -> Usage {
        Usage {
            cpu_percent: cpu,
            rss_mb: 200.0,
            mem_total_mb: 2000.0,
            mem_available_mb: available,
            cpus: 2,
        }
    }

    fn snapshot(cpu: f64) -> Snapshot {
        Snapshot {
            usage: Some(usage(cpu, 1500.0)),
            ..Snapshot::default()
        }
    }

    #[test]
    fn enabling_failover_requires_distinct_recent_term_witnesses() {
        let folder = std::env::temp_dir().join(format!("qq-failover-ready-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let store = crate::store::Store::open(&folder.join("test.db")).unwrap();
        store.set_setting("failover.voters", "a a b c").unwrap();
        let (_, voters) = store.failover_settings().unwrap();
        assert_eq!(voters, ["a", "b", "c"]);
        let mut status = Snapshot {
            at: crate::failover::unix_now(),
            relays: voters
                .iter()
                .map(|name| RelayStatus {
                    name: name.clone(),
                    usage: Some(usage(10.0, 500.0)),
                    ..RelayStatus::default()
                })
                .collect(),
            ..Snapshot::default()
        };
        let ready = |snapshot: &Snapshot| {
            std::fs::write(
                folder.join("status.json"),
                serde_json::to_vec(snapshot).unwrap(),
            )
            .unwrap();
            crate::failover_ready(&folder, &voters).is_ok()
        };
        status.relays[0].term_witness = true;
        assert!(!ready(&status));
        status.relays[1].term_witness = true;
        status.relays[1].usage = None;
        assert!(ready(&status));
        status.relays[1].seen_s = 30.0;
        assert!(!ready(&status));
        drop(store);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn cpu_counts_only_when_it_lasted() {
        let before = vec![snapshot(90.0); 3];
        assert!(alerts(&snapshot(90.0), &before, &[]).is_empty());
        let before = vec![snapshot(90.0); 4];
        assert_eq!(alerts(&snapshot(90.0), &before, &[]).len(), 1);
        // One quiet minute among them.
        let mut before = vec![snapshot(90.0); 4];
        before[2] = snapshot(10.0);
        assert!(alerts(&snapshot(90.0), &before, &[]).is_empty());
    }

    #[test]
    fn memory_busy_silent_and_missing_relays() {
        let mut now = Snapshot {
            usage: Some(usage(5.0, 100.0)),
            relays: vec![
                RelayStatus {
                    name: "shanghai".into(),
                    rate_mbps: 80.0,
                    capacity_mbps: 100.0,
                    seen_s: 2.0,
                    available: true,
                    usage: Some(usage(3.0, 50.0)),
                    ..RelayStatus::default()
                },
                RelayStatus {
                    name: "chengdu".into(),
                    capacity_mbps: 100.0,
                    seen_s: 90.0,
                    ..RelayStatus::default()
                },
            ],
            ..Snapshot::default()
        };
        let found = alerts(&now, &[], &["shanghai".into(), "la1".into()]);
        assert_eq!(found.len(), 5, "{found:?}");
        assert!(
            found
                .iter()
                .any(|a| a.starts_with("account server: memory low"))
        );
        assert!(
            found
                .iter()
                .any(|a| a == "relay shanghai: over 70 % of its 100 Mbit/s")
        );
        assert!(
            found
                .iter()
                .any(|a| a.starts_with("relay shanghai: memory low"))
        );
        assert!(
            found
                .iter()
                .any(|a| a == "relay chengdu: no report for over 60 s")
        );
        assert!(found.iter().any(|a| a == "relay la1: not linked"));
        now.usage = Some(usage(5.0, 1500.0));
        now.relays.clear();
        assert!(alerts(&now, &[], &[]).is_empty());
    }

    #[test]
    fn a_relay_before_figures_reads_as_none() {
        let text = r#"{"name":"la1","address":"a","rate_mbps":1,"capacity_mbps":100,"allocations":0,"seen_s":1,"available":true}"#;
        let relay: RelayStatus = serde_json::from_str(text).unwrap();
        assert_eq!(relay.usage, None);
    }

    #[test]
    fn the_log_keeps_its_newer_half_past_its_size() {
        let folder = std::env::temp_dir().join(format!("qq_status_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let _ = std::fs::remove_file(folder.join("status.log"));
        let line = serde_json::to_string(&Snapshot::default()).unwrap().len() as u64 + 1;
        // Room for about 10 lines: the 11th write keeps the newer half.
        for at in 1..=11 {
            write_within(
                &folder,
                &Snapshot {
                    at,
                    ..Snapshot::default()
                },
                10 * line + line / 2,
            )
            .unwrap();
        }
        let kept = history(&folder, 1_000, 11);
        assert_eq!(
            kept.iter().map(|s| s.at).collect::<Vec<_>>(),
            (6..=11).collect::<Vec<_>>()
        );
        let shown: Snapshot =
            serde_json::from_str(&std::fs::read_to_string(folder.join("status.json")).unwrap())
                .unwrap();
        assert_eq!(shown.at, 11);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn this_process_can_be_sampled_on_linux() {
        let mut sampler = Sampler::default();
        let first = sampler.sample();
        if cfg!(target_os = "linux") {
            let first = first.unwrap();
            assert!(first.rss_mb > 0.0 && first.mem_total_mb > 0.0 && first.cpus >= 1);
            assert!(sampler.sample().unwrap().cpu_percent >= 0.0);
        }
    }
}
