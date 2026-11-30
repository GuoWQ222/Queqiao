//! The Wake-on-LAN check on macOS (Windows: wol_check.rs; Linux: linux/wol_check.rs), with their API. A Mac wakes on a
//! magic packet when its energy setting "Wake for network access" is on (pmset's `womp`); it is one setting for all of
//! its cards, so each wired card counts as ready with it. The cards are the hardware ports networksetup lists. Fast
//! Startup is Windows' own; here it is not asked.

use std::process::{Command, Stdio};

use queqiao_core::text::{tr, trf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// The port's name ("Ethernet", "Thunderbolt Ethernet Slot 1") and its device ("en0").
    pub connection: String,
    pub device: String,
    pub wired: bool,
    /// May wake the Mac ("Wake for network access"); None: unknown.
    pub armed: Option<bool>,
    /// Wakes on a magic packet: on a Mac the same setting.
    pub magic_packet: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub cards: Vec<Card>,
    pub fast_startup: Option<bool>,
}

pub fn check() -> Check {
    let womp = output("/usr/bin/pmset", &["-g"]).and_then(|text| wake_on_network(&text));
    let ports = output("/usr/sbin/networksetup", &["-listallhardwareports"]).unwrap_or_default();
    Check {
        cards: cards(&ports, womp),
        fast_startup: None,
    }
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// pmset's `womp` (" womp                 1").
fn wake_on_network(pmset: &str) -> Option<bool> {
    pmset.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("womp")).then(|| words.next() == Some("1"))
    })
}

/// The hardware ports with a device: Ethernet, Thunderbolt or USB Ethernet (wired), Wi-Fi. Bridges, Bluetooth and
/// Thunderbolt networking are left out: nothing wakes the Mac through them.
fn cards(ports: &str, womp: Option<bool>) -> Vec<Card> {
    let mut cards = Vec::new();
    let mut port: Option<String> = None;
    for line in ports.lines() {
        if let Some(name) = line.strip_prefix("Hardware Port:") {
            port = Some(name.trim().to_string());
        } else if let Some(device) = line.strip_prefix("Device:") {
            let (Some(name), device) = (port.take(), device.trim().to_string()) else {
                continue;
            };
            let wifi = name.contains("Wi-Fi") || name.contains("AirPort");
            let wired = !wifi && name.contains("Ethernet") && !name.contains("Bridge");
            if (wifi || wired) && !device.is_empty() {
                cards.push(Card {
                    connection: name,
                    device,
                    wired,
                    armed: womp,
                    magic_packet: womp,
                });
            }
        }
    }
    cards
}

fn yes_no(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

pub fn report(check: &Check) -> Vec<String> {
    let mut lines: Vec<String> = check
        .cards
        .iter()
        .map(|card| {
            format!(
                "wake-on-lan: {} ({}, {}): may wake the Mac: {}; on a magic packet: {}",
                card.connection,
                card.device,
                if card.wired { "wired" } else { "Wi-Fi" },
                yes_no(card.armed),
                yes_no(card.magic_packet)
            )
        })
        .collect();
    if check.cards.is_empty() {
        lines.push("wake-on-lan: no network card that can wake the Mac".into());
    }
    lines.push(format!(
        "wake-on-lan: ready as far as macOS can tell: {}",
        if ready(check) { "yes" } else { "no" }
    ));
    lines
}

/// A wired card, with "Wake for network access" on.
pub fn ready(check: &Check) -> bool {
    check
        .cards
        .iter()
        .any(|card| card.wired && card.armed == Some(true))
}

/// For the person: what was found, and what to set where it is not.
pub fn advice(check: &Check) -> String {
    let mut out = vec![tr("Wake-on-LAN on this PC (another device of your account wakes it through a PC on the same network):").to_string()];
    let word = |value: Option<bool>| match value {
        Some(true) => tr("yes"),
        Some(false) => tr("no"),
        None => tr("unknown"),
    };
    for card in &check.cards {
        out.push(trf(
            "- {connection} ({device}): may wake the PC: {armed}; on a magic packet: {magic}",
            &[
                ("connection", &card.connection),
                ("device", &card.device),
                ("armed", word(card.armed)),
                ("magic", word(card.magic_packet)),
            ],
        ));
    }
    if check.cards.is_empty() {
        out.push(tr("No physical network card was found.").into());
    }
    if !ready(check) {
        out.push(tr("To set it on a Mac: System Settings > Energy (or Battery > Options) > Wake for network access, and connect it by cable (a Mac asleep on Wi-Fi often does not wake).").into());
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wake_setting_and_the_cards_are_read() {
        let pmset = "System-wide power settings:\nCurrently in use:\n standby              1\n womp                 1\n sleep                0\n";
        assert_eq!(wake_on_network(pmset), Some(true));
        assert_eq!(wake_on_network(" womp 0\n"), Some(false));
        assert_eq!(wake_on_network(" sleep 1\n"), None);
        let ports = "\nHardware Port: Ethernet\nDevice: en0\nEthernet Address: aa:bb:cc:dd:ee:ff\n\nHardware Port: Wi-Fi\nDevice: en1\nEthernet Address: aa:bb:cc:dd:ee:00\n\nHardware Port: Thunderbolt Bridge\nDevice: bridge0\nEthernet Address: N/A\n";
        let found = cards(ports, Some(true));
        assert_eq!(found.len(), 2);
        assert!(found[0].wired && found[0].device == "en0");
        assert!(!found[1].wired && found[1].device == "en1");
        let check = Check {
            cards: found,
            fast_startup: None,
        };
        assert!(ready(&check));
        let off = Check {
            cards: cards(ports, Some(false)),
            fast_startup: None,
        };
        assert!(!ready(&off));
        assert!(advice(&off).contains("Wake for network access"));
    }
}
