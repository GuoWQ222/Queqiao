//! Network transport between viewer and agent: WebRTC through str0m (ICE, DTLS-SRTP, H.264 over RTP, an
//! SCTP data channel for input and control), driven on its own thread ([`Peer`]), and the signaling that
//! sets it up ([`Signaling`]: a direct TCP connection ([`Signal`]) or queqiao-server through queqiao-account).

mod direct;
mod fec;
/// Windows: lets its firewall ask, once per program, whether the program may take connections ([`firewall::let_windows_ask`]).
#[cfg(windows)]
pub mod firewall;
mod flow;
mod gather;
mod interfaces;
mod lines;
mod peer;
mod portmap;
mod punch;
mod quic;
mod resolve;
mod restart;
mod shape;
mod signal;
mod turn;
mod turn_tcp;

pub use interfaces::{
    GivenNetwork, connect_direct, connect_direct_noted, network_of, public_address, set_networks,
    uplinks,
};
pub use peer::{
    Addresses, AudioSender, DeliverySample, PathVia, Peer, PeerEvent, RESTART_LIMIT, Role,
    STALL_AFTER, STREAM_IN_FLIGHT, Stream, TrackSender, start_bitrate, tune,
};
pub use portmap::prepare as prepare_port_mapping;
pub use resolve::resolve_server;
pub use restart::Restarter;
pub use signal::{
    BUSY, Hello, Interruption, SessionRequest, Signal, Signaling, busy_controller, check_hello,
    hello_body,
};
pub use turn::{IceServers, TurnServer};
pub use turn_tcp::connect_tcp_from;

/// A transport error, with a readable reason.
#[derive(Debug)]
pub struct Error(pub String);

/// The start of the error when only a relay may carry a session (the viewer's "Always through a relay server", or the
/// test switch network:relay) and none can: no relay given, or no answer from it. The viewer then offers to connect
/// directly once, at the person's click, never by itself (the security check of 2026-11-29, L-3).
pub const NO_RELAY: &str = "no relay server can carry this session";

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error(error.to_string())
    }
}

pub(crate) fn err(error: impl std::fmt::Display) -> Error {
    Error(error.to_string())
}

/// The relay's name in a path as the session reports it (`PeerEvent::Path`): "relayed through 198.51.100.1:3478
/// (shanghai) to ...", or straight to the other side's relay "relayed through that PC's relay 198.51.100.1:47203 (shanghai)
/// (from ...)" -> "shanghai"; none for a direct path or a relay without a name.
pub fn relay_name(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("relayed through ")?;
    let (_, after) = rest.split_once(" (")?;
    let (name, tail) = after.split_once(')')?;
    ((tail.starts_with(" to ") || tail.starts_with(" (from "))
        && !name.is_empty()
        && !name.contains(' '))
    .then_some(name)
}

/// This side's address on a path (`PeerEvent::Path`): "... (from 192.168.1.7:51000)" -> 192.168.1.7, the socket the
/// session's packets leave from (`interfaces::network_of` tells its network: Wi-Fi or mobile data on a phone).
pub fn path_source(path: &str) -> Option<std::net::IpAddr> {
    let (_, rest) = path.rsplit_once(" (from ")?;
    let address = rest.strip_suffix(')')?;
    address
        .parse::<std::net::SocketAddr>()
        .ok()
        .map(|address| address.ip())
}

/// How this side's packets travel on a path (`PeerEvent::Path`), for the session's figures: "TCP" when relayed through
/// a relay reached over TCP ("relayed through 198.51.100.1:3478 over TCP (hong-kong-2) to ..."), else "UDP" (a direct
/// path, a relay over UDP, the other side's relay: this side sends datagrams).
pub fn path_transport(path: &str) -> &'static str {
    // The relay's address, then "over TCP" when so.
    let mut words = path
        .strip_prefix("relayed through ")
        .unwrap_or("")
        .split(' ');
    if words.nth(1) == Some("over") && words.next() == Some("TCP") {
        "TCP"
    } else {
        "UDP"
    }
}

/// Whether a UDP receive failed only because an earlier datagram drew an ICMP message: Windows reports "port
/// unreachable" as WSAECONNRESET (10054) and "time to live exceeded" as WSAENETRESET (10052) on the next receive. The
/// socket is fine and the next receive goes on. On a campus network (2026-11-29), "time exceeded" came 430 times in a
/// 147 s session with a phone in the US; each was taken for a network change, and the session gathered again and asked
/// for an ICE restart 318 times (the picture stuttered).
pub(crate) fn icmp_report(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::ConnectionReset
        || (cfg!(windows) && error.raw_os_error() == Some(WSAENETRESET))
}

/// Windows' WSAENETRESET: on a UDP socket, an earlier datagram's time to live expired on the way.
const WSAENETRESET: i32 = 10052;

#[cfg(test)]
mod path_tests {
    #[test]
    fn the_relays_name_is_read_back_from_the_path() {
        assert_eq!(
            super::relay_name(
                "relayed through 198.51.100.1:3478 over TCP (hong-kong-2) to 198.51.100.1:47203"
            ),
            Some("hong-kong-2")
        );
        let named = "relayed through 198.51.100.1:3478 (shanghai) to 198.51.100.1:47203";
        assert_eq!(super::relay_name(named), Some("shanghai"));
        assert_eq!(
            super::relay_name("relayed through 198.51.100.1:3478 to 198.51.100.1:47203"),
            None
        );
        assert_eq!(
            super::relay_name(
                "relayed through that PC's relay 198.51.100.1:47203 (from 10.0.0.2:5000)"
            ),
            None
        );
        assert_eq!(
            super::relay_name("direct to 203.0.113.5:4000 (from 10.0.0.2:5000)"),
            None
        );
        // Straight to the other side's relay, named by its address (it showed no name, 2026-11-26).
        assert_eq!(
            super::relay_name(
                "relayed through that PC's relay 198.51.100.1:47203 (shanghai) (from 10.0.0.2:5000)"
            ),
            Some("shanghai")
        );
    }

    #[test]
    fn this_sides_address_is_read_from_the_path() {
        use super::path_source;
        let ip = |text: &str| Some(text.parse::<std::net::IpAddr>().unwrap());
        assert_eq!(
            path_source("direct to 203.0.113.5:4000 (from 10.0.0.2:5000)"),
            ip("10.0.0.2")
        );
        assert_eq!(
            path_source(
                "relayed through 198.51.100.1:3478 over TCP (hong-kong-2) to 198.51.100.1:47203 (from 192.168.1.7:51000)"
            ),
            ip("192.168.1.7")
        );
        assert_eq!(
            path_source(
                "relayed through that PC's relay 198.51.100.1:47203 (shanghai) (from [2408:8207::5]:6000)"
            ),
            ip("2408:8207::5")
        );
        // Before 2026-12-04 a path through this side's relay did not say.
        assert_eq!(
            path_source("relayed through 198.51.100.1:3478 (shanghai) to 198.51.100.1:47203"),
            None
        );
    }

    #[test]
    fn the_transport_is_read_from_the_path() {
        use super::path_transport;
        assert_eq!(
            path_transport(
                "relayed through 198.51.100.1:3478 over TCP (hong-kong-2) to 198.51.100.1:47203"
            ),
            "TCP"
        );
        assert_eq!(
            path_transport("relayed through 198.51.100.1:3478 over TCP to 198.51.100.1:47203"),
            "TCP"
        );
        assert_eq!(
            path_transport("relayed through 198.51.100.1:3478 (shanghai) to 198.51.100.1:47203"),
            "UDP"
        );
        assert_eq!(
            path_transport(
                "relayed through that PC's relay 198.51.100.1:47203 (from 10.0.0.2:5000)"
            ),
            "UDP"
        );
        assert_eq!(
            path_transport("direct to 203.0.113.5:4000 (from 10.0.0.2:5000)"),
            "UDP"
        );
    }

    #[test]
    fn an_icmp_report_is_not_a_failure() {
        use std::io::{Error, ErrorKind};
        assert!(super::icmp_report(&Error::from(ErrorKind::ConnectionReset)));
        assert!(!super::icmp_report(&Error::from(
            ErrorKind::AddrNotAvailable
        )));
        assert!(!super::icmp_report(&Error::from(
            ErrorKind::NetworkUnreachable
        )));
        // "Time exceeded" is Windows' own code; elsewhere the same number is no such report.
        assert_eq!(
            super::icmp_report(&Error::from_raw_os_error(10052)),
            cfg!(windows)
        );
    }
}
