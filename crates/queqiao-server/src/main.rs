//! queqiao-server: accounts, devices, presence, and the signaling that lets an account's devices connect
//! to each other (TLS WebSockets), plus STUN and the TURN relay (over UDP and TCP) for devices that cannot reach
//! each other directly.
//!
//! queqiao-server serve [--listen 0.0.0.0:47100] [--data <folder>] [--name <host name or IP>]...
//!                      [--public-ip <IP>] [--turn-port 3478] [--relay-ports 47200-47399] [--relay-private]
//!     Starts the server. On first start it makes a self-signed certificate for the given names and prints
//!     its SHA-256 fingerprint, which clients pin (--pin). STUN/TURN listen on UDP and TCP --turn-port (0: off) and
//!     need the address clients reach this server at (--public-ip, or the first --name that is an IP);
//!     relayed addresses use --relay-ports. --relay-private also relays to private and 100.64/10
//!     addresses (tests, LAN-only servers).
//! queqiao-server init [--data <folder>] [--name <host name or IP>]...
//!     Makes the certificate if there is none yet and prints its fingerprint.
//! queqiao-server add-user <name> [--data <folder>]
//!     Adds a user; the password is one line on standard input (never the command line, where process lists and
//!     shell history show it).
//! queqiao-server remove-user <name> [--data <folder>]
//!     Takes a user out, with their devices and logins.
//!
//! Several relays (the user, 2026-11-26: spread the relayed traffic over the servers): the account server hands out
//! its own relay and those of the relay servers that joined it, each session the one nearest to both ends with room.
//! queqiao-server add-relay <name> [--data <folder>]
//!     On the account server: lets relay <name> join; prints its key ("name:key") once, for `relay-key` there.
//! queqiao-server remove-relay <name> [--data <folder>] / queqiao-server relays [--data <folder>]
//! queqiao-server relay-key [--data <folder>]
//!     On a relay server: keeps the key (one line on standard input, never the command line) in relay.key.
//! queqiao-server relay --central <host:port> --pin <sha256> --public-ip <IP> [--data <folder>] [--turn-port 3478]
//!                      [--relay-ports 47200-47399] [--capacity-mbps 100] [--prefer-tcp]
//!                      [--standby [--accounts-port 47100]]
//!     Runs STUN/TURN only, joined to the account server at --central (its certificate pinned). More than one
//!     --central/--pin: the first that takes it (the account server, then a standby made the account server).
//!     --standby: also keeps a live copy of the accounts in its folder; `serve` on that folder makes it the account
//!     server (stop the relay first, and the old account server if it still runs).
//!     --prefer-tcp: for a relay whose provider sends UDP from it by a slower route than TCP (2026-12-01). The account
//!     server then gives it only to sessions whose two programs reach relays over TCP, both ends on it, and it relays
//!     only between its own allocations, so none of its traffic leaves it as UDP (TCP --turn-port must be open).
//! --capacity-mbps (serve and relay): what the server may send in all; nearly full, it shares that fairly.
//! queqiao-server punch [on|off] [--rounds <n>] [--reports on|off] [--data <folder>]
//!     Punching for the sessions from now on, switched on the server alone: on or off, the most rounds a
//!     relayed session punches (0: no limit), whether the sessions' anonymous path reports are collected (on until set).
//! queqiao-server path-stats [--days 30] [--data <folder>]
//!     Those reports summed: per pair of NAT kinds, how many sessions went direct, how, how long it took. A report holds
//!     only NAT kinds, the method and a duration; the server keeps counts by day (90 days), never who sent one.
//! queqiao-server carrier-stun [<host:port>... | none] [--data <folder>]
//!     On the account server: the STUN servers on one carrier's addresses each (China Telecom, Unicom or Mobile only)
//!     that sessions ask as well, from the next session on (none until set; without addresses it prints them). A site
//!     on several lines whose router picks the line by the destination's carrier shows each its address on that line.
//! queqiao-server stun [--listen 0.0.0.0:3478]
//!     On such a server: answers STUN Binding requests over UDP and nothing else (see stun_only.rs).
//! queqiao-server status [--hours <n>] [--data <folder>]
//!     On the account server (or a standby): how it stands, as it wrote it the last minute (status.rs): programs
//!     online, logins, CPU and memory of it and of each relay, alerts; with --hours, per hour over that many.
//! queqiao-server own-relay [normal|last] [--data <folder>]
//!     On the account server: its own relay as any other (normal, until set), or after every other with room (last).
//! queqiao-server failover [on|off] [--voters <name,name...>|all] [--force] [--data <folder>]
//!     On the account server: automatic failover to a standby (failover.rs), off until set; the relays whose links
//!     count (every relay of the server by default). `on` only while a majority of the voters is linked with a
//!     program that knows failover (from status.json; --force: anyway). A standby that may take over runs
//!     `relay ... --standby [--accounts-port 47100] [--allow-signup] [--relay-name <place>]`; once it took over it
//!     starts as the account server (`serve` on its folder, with those).
//! Without arguments it prints its version.

mod cert;
mod failover;
mod hub;
mod link;
mod relays;
mod replica;
mod status;
mod store;
mod stun_only;
mod turn;

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use store::Store;

/// A server's capacity when none is given (the user's servers: 100 to 200 Mbit/s each, 2026-11-26).
const DEFAULT_CAPACITY_MBPS: f64 = 100.0;

fn main() {
    let banner = queqiao_core::banner(env!("CARGO_PKG_NAME"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("serve") => serve(&args[1..]),
        Some("add-user") => add_user(&args[1..]),
        Some("remove-user") => remove_user(&args[1..]),
        Some("remove-device") => remove_device(&args[1..]),
        Some("init") => init(&args[1..]),
        Some("add-relay") => add_relay(&args[1..]),
        Some("approve-standby") => approve_standby(&args[1..]),
        Some("revoke-standby") => revoke_standby(&args[1..]),
        Some("remove-relay") => remove_relay(&args[1..]),
        Some("relays") => list_relays(&args[1..]),
        Some("relay-key") => relay_key(&args[1..]),
        Some("relay") => relay(&args[1..]),
        Some("punch") => punch(&args[1..]),
        Some("path-stats") => path_stats(&args[1..]),
        Some("carrier-stun") => carrier_stun(&args[1..]),
        Some("stun") => stun(&args[1..]),
        Some("status") => show_status(&args[1..]),
        Some("own-relay") => own_relay(&args[1..]),
        Some("failover") => failover_command(&args[1..]),
        _ => {
            println!("{banner}");
            println!(
                "usage: queqiao-server serve [--listen 0.0.0.0:47100] [--data <folder>] [--name <host or IP>] [--allow-signup]..."
            );
            println!(
                "                            [--public-ip <IP>] [--turn-port 3478] [--relay-ports 47200-47399] [--relay-private]"
            );
            println!(
                "                            [--capacity-mbps 100] [--relay-name <its relay's place>]"
            );
            println!("       queqiao-server init [--data <folder>] [--name <host or IP>]...");
            println!(
                "       queqiao-server add-user <name> [--data <folder>]   (the password on standard input)"
            );
            println!("       queqiao-server remove-user <name> [--data <folder>]");
            println!("       queqiao-server remove-device <user> <device id> [--data <folder>]");
            println!(
                "       queqiao-server approve-standby <relay> <IP:port> <certificate SHA-256> [--data <folder>]"
            );
            println!("       queqiao-server revoke-standby <relay> [--data <folder>]");
            println!(
                "       queqiao-server add-relay <name> | remove-relay <name> | relays   [--data <folder>]"
            );
            println!(
                "       queqiao-server relay-key [--data <folder>]   (the key add-relay printed, on standard input)"
            );
            println!(
                "       queqiao-server relay --central <host:port> --pin <sha256> --public-ip <IP> [--data <folder>]"
            );
            println!(
                "                            [--turn-port 3478] [--relay-ports 47200-47399] [--capacity-mbps 100] [--prefer-tcp]"
            );
            println!(
                "                            [--standby [--accounts-port 47100] [--allow-signup] [--relay-name <place>]]"
            );
            println!(
                "       queqiao-server punch [on|off] [--rounds <n, 0: no limit>] [--reports on|off] [--data <folder>]"
            );
            println!("       queqiao-server path-stats [--days 30] [--data <folder>]");
            println!(
                "       queqiao-server carrier-stun [<host:port>... | none] [--data <folder>]"
            );
            println!("       queqiao-server stun [--listen 0.0.0.0:3478]");
            println!("       queqiao-server status [--hours <n>] [--data <folder>]");
            println!("       queqiao-server own-relay [normal|last] [--data <folder>]");
            println!(
                "       queqiao-server failover [on|off] [--voters <name,name...>|all] [--force] [--data <folder>]"
            );
            return;
        }
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

/// The value after `flag` in `args`, for each time it appears.
fn values(args: &[String], flag: &str) -> Vec<String> {
    args.windows(2)
        .filter(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
        .collect()
}

fn data_folder(args: &[String]) -> Result<PathBuf, String> {
    let folder = values(args, "--data")
        .pop()
        .map_or_else(|| PathBuf::from("queqiao-server-data"), PathBuf::from);
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    // Only its owner may read or enter it: the server's private key and the database are in it (on Linux a new folder
    // is usually readable by every user; the security review of 2026-11-22).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    Ok(folder)
}

fn add_user(args: &[String]) -> Result<(), String> {
    let usage = "usage: queqiao-server add-user <name> [--data <folder>], the password as one line on standard input";
    let Some(name) = args.first().filter(|name| !name.starts_with("--")) else {
        return Err(usage.into());
    };
    // Never on the command line, where process lists and shell history show it (the security review of 2026-11-22).
    if args.get(1).is_some_and(|next| !next.starts_with("--")) {
        return Err(format!(
            "{usage} (a password on the command line is refused)"
        ));
    }
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        eprint!("password for {name}: ");
    }
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let password = line.trim_end_matches(['\r', '\n']);
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    store.add_user(name, password)?;
    println!("user {name} added");
    Ok(())
}

/// Removes an account and records each device's revocation for the running hub.
fn remove_user(args: &[String]) -> Result<(), String> {
    let Some(name) = args.first().filter(|name| !name.starts_with("--")) else {
        return Err("usage: queqiao-server remove-user <name> [--data <folder>]".into());
    };
    let mut store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    let _guard = store::membership_guard(&store.membership_lock, true)?;
    if store.remove_user(name)? {
        println!("user {name} removed");
        Ok(())
    } else {
        Err(format!("no user {name}"))
    }
}

/// Removes one device of a user (with its saved logins), as its owner's "Remove" in the device list does. A running
/// server shows the shorter list from the account's next change.
fn remove_device(args: &[String]) -> Result<(), String> {
    let usage = "usage: queqiao-server remove-device <user> <device id> [--data <folder>]";
    let mut plain = args.iter().take_while(|arg| !arg.starts_with("--"));
    let (Some(user), Some(device)) = (plain.next(), plain.next()) else {
        return Err(usage.into());
    };
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    let _guard = store::membership_guard(&store.membership_lock, true)?;
    let record = store.password_record(user)?;
    if record.id < 0 {
        return Err(format!("no user {user}"));
    }
    if store.remove_device(record.id, device)? {
        println!("device {device} of {user} removed");
        Ok(())
    } else {
        Err(format!("{user} has no device {device}"))
    }
}

fn init(args: &[String]) -> Result<(), String> {
    let (_, fingerprint) = cert::load_or_create(&data_folder(args)?, &values(args, "--name"))?;
    println!("certificate fingerprint: {fingerprint}");
    Ok(())
}

/// The first argument when it is not an option.
fn plain_argument<'a>(args: &'a [String], usage: &str) -> Result<&'a str, String> {
    args.first()
        .filter(|name| !name.starts_with("--"))
        .map(String::as_str)
        .ok_or_else(|| usage.to_string())
}

/// Punching for every session from now on (a running server reads it at each session's relays): on or off, the most
/// rounds a relayed session punches, and whether the sessions' anonymous path reports are collected. Prints the
/// settings.
fn punch(args: &[String]) -> Result<(), String> {
    let usage = "usage: queqiao-server punch [on|off] [--rounds <n, 0: no limit>] [--reports on|off] [--data <folder>]";
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    let mut settings = store.punch_settings()?;
    let switch = |word: &str| match word {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(usage.to_string()),
    };
    if let Some(word) = args.first().filter(|word| !word.starts_with("--")) {
        settings.enabled = switch(word)?;
    }
    if let Some(rounds) = values(args, "--rounds").pop() {
        settings.rounds = rounds.parse().map_err(|_| usage.to_string())?;
    }
    if let Some(word) = values(args, "--reports").pop() {
        settings.reports = switch(&word)?;
    }
    store.set_punch_settings(&settings)?;
    println!(
        "punching {}, rounds {}, path reports {}",
        if settings.enabled { "on" } else { "off" },
        match settings.rounds {
            0 => "without limit".to_string(),
            rounds => format!("at most {rounds}"),
        },
        if settings.reports {
            "collected"
        } else {
            "not collected"
        }
    );
    Ok(())
}

/// `carrier-stun`: sets (or prints) the STUN servers on one carrier's addresses each that the sessions ask as well.
fn carrier_stun(args: &[String]) -> Result<(), String> {
    let usage = "usage: queqiao-server carrier-stun [<host:port>... | none] [--data <folder>]";
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    // The words that are not --data and its folder.
    let mut words = Vec::new();
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "--data" => {
                rest.next();
            }
            flag if flag.starts_with("--") => return Err(usage.to_string()),
            _ => words.push(word.clone()),
        }
    }
    let servers = match words.as_slice() {
        [] => store.carrier_stun()?,
        [none] if none == "none" => {
            store.set_carrier_stun(&[])?;
            Vec::new()
        }
        servers => {
            for server in servers {
                let valid = server.rsplit_once(':').is_some_and(|(host, port)| {
                    !host.is_empty()
                        && !host.contains(char::is_whitespace)
                        && port.parse::<u16>().is_ok_and(|port| port != 0)
                });
                if !valid {
                    return Err(format!("{server}: not host:port\n{usage}"));
                }
            }
            store.set_carrier_stun(servers)?;
            servers.to_vec()
        }
    };
    if servers.is_empty() {
        println!("carrier STUN servers: none");
    } else {
        println!("carrier STUN servers: {}", servers.join(", "));
    }
    Ok(())
}

/// `stun`: a STUN server on one carrier's addresses (stun_only.rs).
fn stun(args: &[String]) -> Result<(), String> {
    let listen = match values(args, "--listen").pop() {
        Some(listen) => listen
            .parse()
            .map_err(|_| format!("--listen {listen}: not IP:port"))?,
        None => SocketAddr::from(([0, 0, 0, 0], 3478)),
    };
    stun_only::run(listen)
}

/// The sessions' anonymous path reports of the last days, summed: per pair of NAT kinds (the viewer's, the agent's),
/// how many went direct and how, and how long that took.
fn path_stats(args: &[String]) -> Result<(), String> {
    let days: i64 = match values(args, "--days").pop() {
        Some(days) => days
            .parse()
            .ok()
            .filter(|days| *days > 0)
            .ok_or("usage: queqiao-server path-stats [--days 30] [--data <folder>]")?,
        None => 30,
    };
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    let rows = store.path_stats(days)?;
    let total: i64 = rows.iter().map(|row| row.4).sum();
    let direct: i64 = rows
        .iter()
        .filter(|row| row.2 != "relay")
        .map(|row| row.4)
        .sum();
    println!("sessions of the last {days} days: {total}, direct {direct}");
    println!(
        "{:<9} {:<9} {:<13} {:<14} {:>8}",
        "viewer", "agent", "how", "to direct", "sessions"
    );
    for (local, remote, method, bucket, count) in rows {
        println!("{local:<9} {remote:<9} {method:<13} {bucket:<14} {count:>8}");
    }
    Ok(())
}

/// Lets relay `name` join; its key goes to standard output only, once, as "name:key" for `relay-key`.
fn add_relay(args: &[String]) -> Result<(), String> {
    let name = plain_argument(
        args,
        "usage: queqiao-server add-relay <name> [--data <folder>]",
    )?;
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    let key = store.add_relay(name)?;
    eprintln!(
        "relay {name} may join; give the next line to `queqiao-server relay-key` on it, and to nobody else:"
    );
    println!("{name}:{}", store::hex(&key));
    Ok(())
}

fn approve_standby(args: &[String]) -> Result<(), String> {
    let usage = "usage: queqiao-server approve-standby <relay> <IP:port> <certificate SHA-256> [--data <folder>]";
    let [name, address, pin, rest @ ..] = args else {
        return Err(usage.into());
    };
    if !(rest.is_empty() || matches!(rest, [flag, _] if flag == "--data")) {
        return Err(usage.into());
    }
    let store = Store::open(&data_folder(rest)?.join("queqiao.db"))?;
    store.approve_standby(name, address, pin)?;
    println!("standby {name} approved at {address}");
    Ok(())
}

fn revoke_standby(args: &[String]) -> Result<(), String> {
    let usage = "usage: queqiao-server revoke-standby <relay> [--data <folder>]";
    let [name, rest @ ..] = args else {
        return Err(usage.into());
    };
    if !(rest.is_empty() || matches!(rest, [flag, _] if flag == "--data")) {
        return Err(usage.into());
    }
    let store = Store::open(&data_folder(rest)?.join("queqiao.db"))?;
    store.revoke_standby(name)?;
    println!("standby approval revoked for {name}");
    Ok(())
}

fn remove_relay(args: &[String]) -> Result<(), String> {
    let name = plain_argument(
        args,
        "usage: queqiao-server remove-relay <name> [--data <folder>]",
    )?;
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    if store.remove_relay(name)? {
        println!("relay {name} removed");
        Ok(())
    } else {
        Err(format!("no relay {name}"))
    }
}

fn list_relays(args: &[String]) -> Result<(), String> {
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    for (name, created) in store.relays()? {
        println!("{name} (added {created})");
    }
    Ok(())
}

/// The key `add-relay` printed, from standard input into relay.key (its owner's only).
fn relay_key(args: &[String]) -> Result<(), String> {
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        eprint!("relay key (name:key): ");
    }
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let (name, _) = link::parse_key_line(&line)?;
    let path = data_folder(args)?.join("relay.key");
    write_private(&path, line.trim().as_bytes())?;
    println!("relay {name}: key kept in {}", path.display());
    Ok(())
}

/// Writes a file only its owner may read (on Linux; the data folder is its owner's only anyway).
fn write_private(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(data)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The capacity option (Mbit/s), DEFAULT_CAPACITY_MBPS without it.
fn capacity_mbps(args: &[String]) -> Result<f64, String> {
    match values(args, "--capacity-mbps").pop() {
        Some(value) => value
            .parse::<f64>()
            .ok()
            .filter(|mbps| mbps.is_finite() && *mbps >= 0.0)
            .ok_or_else(|| "--capacity-mbps: a number of Mbit/s (0: no sharing)".to_string()),
        None => Ok(DEFAULT_CAPACITY_MBPS),
    }
}

/// A relay server: STUN/TURN with the key the account server gave it, joined to that server.
fn relay(args: &[String]) -> Result<(), String> {
    let folder = data_folder(args)?;
    let standby_wanted = args.iter().any(|arg| arg == "--standby");
    // A standby that took over (failover.rs) starts as the account server, on its copy.
    if standby_wanted
        && failover::Failover::open(&folder, true, false, failover::unix_now())?
            .state()
            .promoted
    {
        println!("this standby took over as the account server: starting as one");
        return exec_serve(args);
    }
    // The account server and its standbys, in order, each --central with the --pin after it.
    let centrals: Vec<(String, String)> = values(args, "--central")
        .into_iter()
        .zip(values(args, "--pin"))
        .collect();
    if centrals.is_empty() || centrals.len() != values(args, "--central").len() {
        return Err(
            "relay: --central <host:port> --pin <its certificate fingerprint>, for each account server".into(),
        );
    }
    let central = centrals
        .iter()
        .map(|(address, _)| address.as_str())
        .collect::<Vec<_>>()
        .join(", then ");
    let Some(public_ip) = values(args, "--public-ip").pop() else {
        return Err("relay: --public-ip <the address clients reach this server at>".into());
    };
    // A standby keeps a copy of the accounts in its folder, and the certificate it would serve them with.
    let standby = if standby_wanted {
        let (_, pin) = cert::load_or_create(&folder, std::slice::from_ref(&public_ip))?;
        let port = values(args, "--accounts-port")
            .pop()
            .unwrap_or_else(|| "47100".into());
        let accounts = format!("{public_ip}:{port}");
        accounts
            .parse::<SocketAddr>()
            .map_err(|e| format!("--accounts-port: {e}"))?;
        println!(
            "standby: a copy of the accounts in {}; would serve them at {accounts}, certificate {pin}",
            folder.display()
        );
        Some(link::StandbySide {
            store: Mutex::new(Store::open(&folder.join("queqiao.db"))?),
            accounts,
            pin,
            failover: failover::Failover::open(&folder, true, false, failover::unix_now())?,
        })
    } else {
        None
    };
    let path = folder.join("relay.key");
    let line = std::fs::read_to_string(&path)
        .map_err(|e| format!("{}: {e} (queqiao-server relay-key first)", path.display()))?;
    let (name, key) = link::parse_key_line(&line)?;
    let capacity = capacity_mbps(args)?;
    let mut config = turn_config(args, &[])?.ok_or("relay: --turn-port 0 leaves nothing to do")?;
    config.secret = key;
    let turn = Arc::new(config);
    println!("{}", queqiao_core::banner(env!("CARGO_PKG_NAME")));
    println!(
        "relay {name}: STUN/TURN on UDP and TCP {} for {}, relay ports {}-{}, {capacity} Mbit/s{}; account server {central}",
        turn.listen,
        turn.public_ip,
        turn.relay_ports.0,
        turn.relay_ports.1,
        if turn.prefer_tcp {
            ", clients over TCP, relaying between its own allocations only"
        } else {
            ""
        }
    );
    // A standby's side of failover reads the copy on a connection of its own (opened before the copy is written to).
    let candidate = match &standby {
        Some(standby) => Some((
            Store::open(&folder.join("queqiao.db"))?,
            standby.failover.clone(),
            standby.accounts.clone(),
        )),
        None => None,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let args = args.to_vec();
    runtime.block_on(async move {
        let terms = Mutex::new(failover::RelayTerms::load(&folder));
        let side = Arc::new(link::RelaySide {
            centrals,
            name,
            key,
            turn: turn.clone(),
            capacity_mbps: capacity,
            standby,
            folder: folder.clone(),
            terms,
        });
        if let Some((store, failover, accounts)) = candidate {
            let candidate_side = side.clone();
            tokio::spawn(async move {
                if let Err(error) = stand_by(
                    store,
                    failover,
                    &accounts,
                    &candidate_side,
                    &public_ip,
                    &args,
                )
                .await
                {
                    eprintln!("standby: failover: {error}");
                }
            });
        }
        tokio::select! {
            result = turn::serve(turn) => result.map_err(|e| format!("STUN/TURN: {e}")),
            () = link::keep_linked(side) => Ok(()),
        }
    })
}

fn serve(args: &[String]) -> Result<(), String> {
    let folder = data_folder(args)?;
    let listen: SocketAddr = values(args, "--listen")
        .pop()
        .unwrap_or_else(|| "0.0.0.0:47100".into())
        .parse()
        .map_err(|e| format!("--listen: {e}"))?;
    let names = values(args, "--name");
    let store = Store::open(&folder.join("queqiao.db"))?;
    // Failover (failover.rs): whether it serves the programs now; while it does not, only relays get its certificate.
    let (failover_on, _) = store.failover_settings()?;
    let failover = failover::Failover::open(&folder, false, failover_on, failover::unix_now())?;
    let (tls, fingerprint) = cert::load_or_create_with(&folder, &names, Some(failover.clone()))?;
    let turn = turn_config(args, &names)?.map(Arc::new);
    println!("{}", queqiao_core::banner(env!("CARGO_PKG_NAME")));
    println!("listening on {listen}, data in {}", folder.display());
    println!("certificate fingerprint (clients: --pin): {fingerprint}");
    match &turn {
        Some(turn) => println!(
            "STUN/TURN on UDP and TCP {} for {}, relay ports {}-{}{}",
            turn.listen,
            turn.public_ip,
            turn.relay_ports.0,
            turn.relay_ports.1,
            if turn.allow_private {
                ", private addresses allowed"
            } else {
                ""
            }
        ),
        None => println!("STUN/TURN off"),
    }
    println!(
        "failover {}: {} (term {})",
        if failover_on { "on" } else { "off" },
        failover.describe(failover::unix_now()),
        failover.term()
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    // New accounts from the programs' login forms: only when the server's owner allows it.
    let signup = args.iter().any(|arg| arg == "--allow-signup");
    println!(
        "new accounts from the login form: {}",
        if signup {
            "allowed (--allow-signup)"
        } else {
            "no (queqiao-server add-user)"
        }
    );
    let capacity = capacity_mbps(args)?;
    // The name the session windows show for this server's own relay ("beijing").
    let relay_name = values(args, "--relay-name").pop().unwrap_or_default();
    if !relay_name.is_empty() && !store::valid_relay_name(&relay_name) {
        return Err("--relay-name: 1 to 32 letters, digits, - or _".into());
    }
    let relays = relays::Relays::new(turn.clone(), capacity, &relay_name);
    // The update manifests this server hands out (`GetUpdate`): its operator puts the release's signed files here.
    let hub = hub::Hub::new(
        store,
        relays.clone(),
        signup,
        folder.join("update"),
        failover.clone(),
    );
    let server_name = if relay_name.is_empty() {
        names.first().cloned().unwrap_or_else(|| listen.to_string())
    } else {
        relay_name.clone()
    };
    runtime.block_on(async move {
        tokio::spawn(relays.clone().watch_local());
        tokio::spawn(drive_account_server(
            hub.clone(),
            failover.clone(),
            relay_name,
        ));
        tokio::spawn(write_status(
            hub.clone(),
            failover,
            folder.clone(),
            server_name,
            false,
        ));
        // The change log keeps the last changes only (a standby further behind gets a full copy).
        let pruning = hub.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                pruning.prune_changes();
            }
        });
        // The relays' state in the log every few minutes.
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(300)).await;
                println!("relays: {}", relays.summary());
            }
        });
        let accounts = hub.serve(listen, tokio_rustls::TlsAcceptor::from(tls));
        match turn {
            Some(turn) => tokio::select! {
                result = accounts => result.map_err(|e| format!("accounts: {e}")),
                result = turn::serve(turn) => result.map_err(|e| format!("STUN/TURN: {e}")),
            },
            None => accounts.await.map_err(|e| format!("accounts: {e}")),
        }
    })
}

/// The account server's failover, every second (failover.rs): fenced, it closes the programs' connections. Its own
/// relay counts as linked when it is a voter (a standby that took over, under its relay's name).
async fn drive_account_server(hub: Arc<hub::Hub>, failover: Arc<failover::Failover>, own: String) {
    let mut every = tokio::time::interval(Duration::from_secs(1));
    let mut was_serving = failover.serving();
    loop {
        every.tick().await;
        if let Err(error) = hub.poll_removals() {
            eprintln!("device revocations: {error}");
        }
        let (enabled, voters) = hub.failover_settings();
        let linked = hub.linked_relays();
        let count = voters
            .iter()
            .filter(|voter| linked.contains(voter) || (!own.is_empty() && **voter == own))
            .count();
        let inputs = failover::Inputs {
            now: failover::unix_now(),
            enabled,
            voters: voters.len(),
            linked: count,
            has_copy: true,
        };
        failover.tick(inputs);
        let serving = failover.serving();
        if was_serving && !serving {
            eprintln!(
                "failover: FENCED ({}): {count} of {} voters linked, {} needed; the programs go to the standbys",
                failover.describe(inputs.now),
                voters.len(),
                failover::majority(voters.len())
            );
            hub.fence();
        } else if !was_serving && serving {
            eprintln!(
                "failover: serving in term {}: {count} of {} voters linked",
                failover.term(),
                voters.len()
            );
        }
        was_serving = serving;
    }
}

/// Every minute: the server's status (status.rs) in its folder and a line in its log; alerts as they start and end.
/// A standby leaves out the relays not linked to it (they are where they should be).
async fn write_status(
    hub: Arc<hub::Hub>,
    failover: Arc<failover::Failover>,
    folder: PathBuf,
    server: String,
    standby: bool,
) {
    let mut sampler = status::Sampler::default();
    let _ = sampler.sample();
    let mut recent: VecDeque<status::Snapshot> = VecDeque::new();
    let mut every = tokio::time::interval(Duration::from_secs(60));
    every.tick().await;
    loop {
        every.tick().await;
        let now = failover::unix_now();
        let usage = sampler.sample();
        let (agents, viewers, minute) = hub.take_status();
        let mut snapshot = status::Snapshot {
            at: now,
            server: server.clone(),
            role: failover.describe(now),
            term: failover.term(),
            agents,
            viewers,
            minute,
            usage,
            relays: hub.relay_statuses(usage),
            alerts: Vec::new(),
        };
        let known = if standby {
            Vec::new()
        } else {
            hub.relay_names()
        };
        snapshot.alerts = status::alerts(&snapshot, recent.make_contiguous(), &known);
        if !standby && !failover.serving() {
            snapshot
                .alerts
                .push("account server: not serving (failover)".into());
        }
        let before = recent
            .back()
            .map(|last| last.alerts.clone())
            .unwrap_or_default();
        for alert in snapshot
            .alerts
            .iter()
            .filter(|alert| !before.contains(alert))
        {
            eprintln!("ALERT: {alert}");
        }
        for alert in before
            .iter()
            .filter(|alert| !snapshot.alerts.contains(alert))
        {
            eprintln!("alert over: {alert}");
        }
        println!(
            "status: {} agents, {} viewers; this minute {} logins, {} resumed, {} new accounts, {} refused; {}; {}",
            agents,
            viewers,
            minute.logins,
            minute.resumes,
            minute.signups,
            minute.refused,
            usage.map_or_else(String::new, |u| format!(
                "CPU {:.1} %, {:.0} MB, machine {:.0} MB free",
                u.cpu_percent, u.rss_mb, u.mem_available_mb
            )),
            snapshot.role
        );
        if let Err(error) = status::write(&folder, &snapshot) {
            eprintln!("status: {error}");
        }
        recent.push_back(snapshot);
        while recent.len() > 10 {
            recent.pop_front();
        }
    }
}

/// A standby's side of failover (failover.rs): it takes relays on its accounts port (programs fail there while it
/// does not serve) and counts the voters linked to it; once it has held a majority long enough and has their promises,
/// it takes over and starts as the account server on its copy. Returns only if it cannot.
async fn stand_by(
    store: Store,
    failover: Arc<failover::Failover>,
    accounts: &str,
    side: &link::RelaySide,
    public_ip: &str,
    args: &[String],
) -> Result<(), String> {
    let folder = side.folder.as_path();
    let port: u16 = accounts
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .ok_or("no accounts port")?;
    let listen = SocketAddr::from(([0, 0, 0, 0], port));
    let (tls, pin) =
        cert::load_or_create_with(folder, &[public_ip.to_string()], Some(failover.clone()))?;
    let hub = hub::Hub::new(
        store,
        relays::Relays::new(None, 0.0, ""),
        false,
        folder.join("update"),
        failover.clone(),
    );
    let listening = hub.clone();
    tokio::spawn(async move {
        if let Err(error) = listening
            .serve(listen, tokio_rustls::TlsAcceptor::from(tls))
            .await
        {
            eprintln!("standby: taking relays on {listen}: {error}");
        }
    });
    tokio::spawn(write_status(
        hub.clone(),
        failover.clone(),
        folder.to_path_buf(),
        format!("standby at {accounts}"),
        true,
    ));
    // Applying the account server's changes writes the copy's own change log too (its triggers: it is the log this
    // server would hand out after taking over); it keeps the last ones only, as the account server's.
    let pruning = hub.clone();
    tokio::spawn(async move {
        loop {
            pruning.prune_changes();
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
    let mut every = tokio::time::interval(Duration::from_secs(1));
    loop {
        every.tick().await;
        let (enabled, voters) = hub.failover_settings();
        let linked = hub.linked_relays();
        let count = voters.iter().filter(|voter| linked.contains(voter)).count();
        let inputs = failover::Inputs {
            now: failover::unix_now(),
            enabled,
            voters: voters.len(),
            linked: count,
            has_copy: hub.has_approved_copy(&side.name, &side.key, accounts, &pin),
        };
        let failover::Tick::Ask { term } = failover.tick(inputs) else {
            continue;
        };
        eprintln!(
            "failover: {count} of {} voters have been linked here for {} s: asking them to promise term {term}",
            voters.len(),
            failover::PROMOTE_HOLD_S
        );
        let election = hub.election(term)?;
        hub.tell_relays(&link::ToRelay::Promise { term });
        let mut approved = None;
        for _ in 0..failover::PROMISES_WAIT_S {
            tokio::time::sleep(Duration::from_secs(1)).await;
            approved =
                hub.try_take_over(&election, &voters, &side.name, &side.key, accounts, &pin)?;
            if approved.is_some() {
                break;
            }
        }
        let Some(promised) = approved else {
            eprintln!("failover: no current, authorized majority for term {term}: not taking over");
            continue;
        };
        eprintln!(
            "failover: TAKING OVER as the account server in term {term} ({promised} of {} voters promised it)",
            voters.len()
        );
        hub.tell_relays(&link::ToRelay::Term {
            term,
            serving: true,
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        // The relays now link to no server of a lower term: this one must serve. If it cannot start so here, it ends,
        // and started again (systemd) it starts as the account server (`relay` reads the take-over).
        let error = exec_serve(args).err().unwrap_or_default();
        eprintln!("failover: {error}; ending, to start again as the account server");
        std::process::exit(1);
    }
}

/// Runs `serve` in this process's place with a standby's options (failover.rs).
fn exec_serve(args: &[String]) -> Result<(), String> {
    let serve = serve_args(args)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The program as it was started (an update may have put a new one there), else this one as it runs.
        let started = std::env::args()
            .next()
            .filter(|program| program.starts_with('/'))
            .unwrap_or_else(|| "/proc/self/exe".into());
        let first = std::process::Command::new(&started).args(&serve).exec();
        let second = std::process::Command::new("/proc/self/exe")
            .args(&serve)
            .exec();
        Err(format!(
            "starting as the account server: {started}: {first}; /proc/self/exe: {second}"
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = serve;
        Err("a standby takes over on Linux only".into())
    }
}

/// `serve`'s options from a standby's `relay` options: the same folder, STUN/TURN and capacity, its accounts port, its
/// address as the certificate's name (the certificate is there already), its relay's name for its own relay.
fn serve_args(args: &[String]) -> Result<Vec<String>, String> {
    let mut serve = vec!["serve".to_string()];
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--standby" => {}
            "--accounts-port" | "--central" | "--pin" => {
                rest.next();
            }
            _ => serve.push(arg.clone()),
        }
    }
    let port = values(args, "--accounts-port")
        .pop()
        .unwrap_or_else(|| "47100".into());
    serve.extend(["--listen".into(), format!("0.0.0.0:{port}")]);
    if values(args, "--name").is_empty()
        && let Some(ip) = values(args, "--public-ip").pop()
    {
        serve.extend(["--name".into(), ip]);
    }
    if values(args, "--relay-name").is_empty() {
        let path = data_folder(args)?.join("relay.key");
        let line =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (name, _) = link::parse_key_line(&line)?;
        serve.extend(["--relay-name".into(), name]);
    }
    Ok(serve)
}

/// `status`: the server's last status, or its hours.
fn show_status(args: &[String]) -> Result<(), String> {
    let folder = data_folder(args)?;
    let now = failover::unix_now();
    match values(args, "--hours").pop() {
        Some(hours) => {
            let hours: u64 = hours.parse().map_err(|_| "--hours: a number of hours")?;
            let snapshots = status::history(&folder, hours, now);
            if snapshots.is_empty() {
                return Err(format!(
                    "no status in {} for the last {hours} hours",
                    folder.display()
                ));
            }
            println!("{}", status::describe_history(&snapshots));
        }
        None => {
            let path = folder.join("status.json");
            let text = std::fs::read_to_string(&path).map_err(|e| {
                format!(
                    "{}: {e} (the server writes it every minute)",
                    path.display()
                )
            })?;
            let snapshot: status::Snapshot =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            println!("{}", status::describe(&snapshot, now));
        }
    }
    Ok(())
}

/// `own-relay`: this server's own relay as any other, or after the others.
fn own_relay(args: &[String]) -> Result<(), String> {
    let store = Store::open(&data_folder(args)?.join("queqiao.db"))?;
    match args
        .first()
        .map(String::as_str)
        .filter(|word| !word.starts_with("--"))
    {
        Some("last") => store.set_own_relay_last(true)?,
        Some("normal") => store.set_own_relay_last(false)?,
        Some(_) => {
            return Err("usage: queqiao-server own-relay [normal|last] [--data <folder>]".into());
        }
        None => {}
    }
    println!(
        "this server's own relay: {} (from the next session on)",
        if store.own_relay_last()? {
            "after every other relay with room (last)"
        } else {
            "as any other relay (normal)"
        }
    );
    Ok(())
}

/// `failover`: on or off, and the voters.
fn failover_command(args: &[String]) -> Result<(), String> {
    let usage = "usage: queqiao-server failover [on|off] [--voters <name,name...>|all] [--force] [--data <folder>]";
    let folder = data_folder(args)?;
    let store = Store::open(&folder.join("queqiao.db"))?;
    let relays: Vec<String> = store.relays()?.into_iter().map(|(name, _)| name).collect();
    if let Some(list) = values(args, "--voters").pop() {
        let names: Vec<String> = if list == "all" {
            Vec::new()
        } else {
            list.split(',')
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect()
        };
        if let Some(unknown) = names.iter().find(|name| !relays.contains(name)) {
            return Err(format!(
                "{unknown} is not a relay of this server (queqiao-server relays)"
            ));
        }
        store.set_setting("failover.voters", &names.join(" "))?;
    }
    match args
        .first()
        .map(String::as_str)
        .filter(|word| !word.starts_with("--"))
    {
        Some("on") => {
            let (_, voters) = store.failover_settings()?;
            if !args.iter().any(|arg| arg == "--force") {
                failover_ready(&folder, &voters)?;
            }
            store.set_setting("failover", "on")?;
        }
        Some("off") => store.set_setting("failover", "off")?,
        Some(_) => return Err(usage.into()),
        None => {}
    }
    let (on, voters) = store.failover_settings()?;
    println!(
        "failover {}; voters ({} of {} needed): {}",
        if on { "on" } else { "off" },
        failover::majority(voters.len()),
        voters.len(),
        voters.join(", ")
    );
    if let Ok(text) = std::fs::read_to_string(folder.join("failover.json")) {
        println!(
            "this server: {}",
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        );
    }
    Ok(())
}

/// Before enabling failover, check the latest status for a majority of authenticated term witnesses.
fn failover_ready(folder: &Path, voters: &[String]) -> Result<(), String> {
    let path = folder.join("status.json");
    let snapshot: status::Snapshot = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(|| {
            format!(
                "{}: none yet (the account server writes it every minute; --force: on anyway)",
                path.display()
            )
        })?;
    let age = failover::unix_now().saturating_sub(snapshot.at);
    if age > 180 {
        return Err(format!(
            "{} is {age} s old: is the account server running? (--force: on anyway)",
            path.display()
        ));
    }
    let ready: Vec<&str> = snapshot
        .relays
        .iter()
        .filter(|relay| voters.contains(&relay.name) && relay.term_witness && relay.seen_s < 10.0)
        .map(|relay| relay.name.as_str())
        .collect();
    let needed = failover::majority(voters.len());
    if ready.len() < needed {
        return Err(format!(
            "only {} of the {} voters supplied authenticated failover terms ({}); {needed} needed (--force: on anyway)",
            ready.len(),
            voters.len(),
            ready.join(", ")
        ));
    }
    Ok(())
}

/// STUN/TURN settings from the options; `None` with --turn-port 0.
fn turn_config(args: &[String], names: &[String]) -> Result<Option<turn::TurnConfig>, String> {
    let port: u16 = match values(args, "--turn-port").pop() {
        Some(port) => port.parse().map_err(|e| format!("--turn-port: {e}"))?,
        None => 3478,
    };
    if port == 0 {
        return Ok(None);
    }
    let public_ip: IpAddr = match values(args, "--public-ip").pop() {
        Some(ip) => ip.parse().map_err(|e| format!("--public-ip: {e}"))?,
        None => names
            .iter()
            .find_map(|name| name.parse().ok())
            .ok_or("STUN/TURN needs the address clients reach this server at: --public-ip <IP> (or --turn-port 0)")?,
    };
    let relay_ports = match values(args, "--relay-ports").pop() {
        Some(range) => {
            let (first, last) = range.split_once('-').ok_or("--relay-ports: first-last")?;
            let first: u16 = first.parse().map_err(|e| format!("--relay-ports: {e}"))?;
            let last: u16 = last.parse().map_err(|e| format!("--relay-ports: {e}"))?;
            if first == 0 || last < first {
                return Err("--relay-ports: first-last, first above 0".into());
            }
            (first, last)
        }
        None => (47200, 47399),
    };
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|e| e.to_string())?;
    Ok(Some(
        turn::TurnConfig::new(
            SocketAddr::new(IpAddr::from([0, 0, 0, 0]), port),
            public_ip,
            relay_ports,
            args.iter().any(|arg| arg == "--relay-private"),
            secret,
            capacity_mbps(args)? * 1e6 / 8.0,
        )
        .preferring_tcp(args.iter().any(|arg| arg == "--prefer-tcp")),
    ))
}
