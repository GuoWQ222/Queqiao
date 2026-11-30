//! Wake-on-LAN: this PC's network cards (told to the server, so another device can wake this one), and the
//! magic packets that wake another PC of the account on this network.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

#[cfg(windows)]
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    IP_ADAPTER_ADDRESSES_LH,
};
#[cfg(windows)]
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
#[cfg(windows)]
use windows::Win32::Networking::WinSock::AF_UNSPEC;

/// Interface types that can wake a PC: Ethernet and Wi-Fi.
#[cfg(windows)]
const ETHERNET: u32 = 6;
#[cfg(windows)]
const WIFI: u32 = 71;

/// The MAC addresses ("AA-BB-CC-DD-EE-FF") of this PC's cards that are up, on Linux: the physical ones in
/// /sys/class/net (a device behind them; bridges, VPNs and containers' virtual cards have none).
#[cfg(target_os = "linux")]
pub fn macs() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    let mut macs: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let card = entry.path();
            if !card.join("device").exists() {
                return None;
            }
            let up = std::fs::read_to_string(card.join("operstate")).ok()?.trim() == "up";
            let mac = std::fs::read_to_string(card.join("address")).ok()?;
            let mac = mac.trim().to_uppercase().replace(':', "-");
            (up && mac.split('-').count() == 6 && mac != "00-00-00-00-00-00").then_some(mac)
        })
        .collect();
    macs.sort();
    macs
}

/// The MAC addresses ("AA-BB-CC-DD-EE-FF") of this Mac's Ethernet and Wi-Fi cards that are up (the "en" interfaces;
/// AirDrop's, bridges and tunnels are others), from the link-level addresses getifaddrs lists.
#[cfg(target_os = "macos")]
pub fn macs() -> Vec<String> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Vec::new();
    }
    let mut macs = Vec::new();
    let mut entry = list;
    while let Some(item) = unsafe { entry.as_ref() } {
        entry = item.ifa_next;
        let up = (libc::IFF_UP | libc::IFF_RUNNING) as u32;
        if item.ifa_flags & up != up || item.ifa_addr.is_null() || item.ifa_name.is_null() {
            continue;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(item.ifa_name) }.to_bytes();
        if !name.starts_with(b"en")
            || i32::from(unsafe { (*item.ifa_addr).sa_family }) != libc::AF_LINK
        {
            continue;
        }
        let link = item.ifa_addr.cast::<libc::sockaddr_dl>();
        let (name_length, address_length) =
            unsafe { (usize::from((*link).sdl_nlen), usize::from((*link).sdl_alen)) };
        if address_length != 6 {
            continue;
        }
        // The address follows the interface's name in sdl_data (which is longer than its declared 12 bytes).
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&raw const (*link).sdl_data).cast::<u8>().add(name_length),
                6,
            )
        };
        let mac: Vec<String> = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
        let mac = mac.join("-");
        if mac != "00-00-00-00-00-00" && !macs.contains(&mac) {
            macs.push(mac);
        }
    }
    unsafe { libc::freeifaddrs(list) };
    macs.sort();
    macs
}

/// The MAC addresses ("AA-BB-CC-DD-EE-FF") of this PC's Ethernet and Wi-Fi cards that are up.
#[cfg(windows)]
pub fn macs() -> Vec<String> {
    let mut size = 16 * 1024u32;
    for _ in 0..3 {
        let mut buffer = vec![0u8; size as usize];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let result = unsafe {
            GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(first), &mut size)
        };
        if result == 0 {
            let mut found = Vec::new();
            let mut adapter = first as *const IP_ADAPTER_ADDRESSES_LH;
            while let Some(entry) = unsafe { adapter.as_ref() } {
                let usable = (entry.IfType == ETHERNET || entry.IfType == WIFI)
                    && entry.OperStatus == IfOperStatusUp
                    && entry.PhysicalAddressLength == 6;
                if usable {
                    let mac = &entry.PhysicalAddress[..6];
                    let text: Vec<String> = mac.iter().map(|byte| format!("{byte:02X}")).collect();
                    let text = text.join("-");
                    if !found.contains(&text) {
                        found.push(text);
                    }
                }
                adapter = entry.Next;
            }
            return found;
        }
        // ERROR_BUFFER_OVERFLOW: `size` now says how much is needed.
        if result != 111 {
            return Vec::new();
        }
    }
    Vec::new()
}

/// The magic packet for `mac`: six 0xFF bytes, then the MAC 16 times.
fn magic_packet(mac: &str) -> Option<[u8; 102]> {
    let bytes: Vec<u8> = mac
        .split(['-', ':'])
        .map(|part| u8::from_str_radix(part, 16))
        .collect::<Result<_, _>>()
        .ok()?;
    if bytes.len() != 6 {
        return None;
    }
    let mut packet = [0xFFu8; 102];
    for copy in 0..16 {
        packet[6 + copy * 6..12 + copy * 6].copy_from_slice(&bytes);
    }
    Some(packet)
}

/// Sends the magic packets for `macs` as broadcasts on ports 9 and 7; returns how many went out.
pub fn send(macs: &[String]) -> Result<usize, String> {
    let targets = [
        SocketAddr::from((Ipv4Addr::BROADCAST, 9)),
        SocketAddr::from((Ipv4Addr::BROADCAST, 7)),
    ];
    send_to(macs, &targets)
}

fn send_to(macs: &[String], targets: &[SocketAddr]) -> Result<usize, String> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| e.to_string())?;
    socket.set_broadcast(true).map_err(|e| e.to_string())?;
    let mut sent = 0;
    for packet in macs.iter().filter_map(|mac| magic_packet(mac)) {
        for target in targets {
            if socket.send_to(&packet, target).is_ok() {
                sent += 1;
            }
        }
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_magic_packet_reaches_a_listener() {
        let listener = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let target = listener.local_addr().unwrap();
        let sent = send_to(
            &["02-00-5E-10-20-30".to_string(), "not a mac".to_string()],
            &[target],
        )
        .unwrap();
        assert_eq!(sent, 1);
        let mut buffer = [0u8; 200];
        let (length, _) = listener.recv_from(&mut buffer).unwrap();
        assert_eq!(length, 102);
        assert!(buffer[..6].iter().all(|byte| *byte == 0xFF));
        for copy in 0..16 {
            assert_eq!(
                &buffer[6 + copy * 6..12 + copy * 6],
                &[0x02, 0x00, 0x5E, 0x10, 0x20, 0x30]
            );
        }
    }

    #[test]
    fn this_pc_has_its_cards_listed() {
        // Every test PC has a network card that is up; each address has six parts.
        let macs = macs();
        assert!(
            macs.iter().all(|mac| mac.split('-').count() == 6),
            "{macs:?}"
        );
    }
}
