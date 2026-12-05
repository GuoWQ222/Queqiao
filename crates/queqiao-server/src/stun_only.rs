//! `queqiao-server stun`: answers STUN Binding requests over UDP (the public address a request came from) and nothing
//! else, for a server on one carrier's addresses (China Telecom, Unicom or Mobile only). The account server names such
//! servers to the sessions (`queqiao-server carrier-stun`): a site on several lines whose router picks the line by the
//! destination's carrier shows each its address on that carrier's line, which the relays (on every carrier's routes at
//! once) never see (found 2026-12-05: an office on China Telecom and China Mobile, and a phone on Mobile relayed).
//!
//! No state, no data folder, no accounts, nothing relayed. An answer is the request's transaction, the address it came
//! from (XOR-MAPPED-ADDRESS) and a FINGERPRINT: 40 bytes for IPv4 (52 for IPv6). Only a request that ends in a
//! FINGERPRINT, as the programs' do, is answered: 28 bytes at least, so a forged source address gets less than twice
//! what was sent. Anything that is not such a Binding request goes unanswered, as do requests from addresses no reply can go
//! to.

use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use queqiao_core::stun::{self, Class, Message, attr, method};

/// How often the counts go to the log.
const REPORT_EVERY: Duration = Duration::from_secs(3600);

/// The answer to `packet` from `from`: only for a Binding request.
pub fn answer(packet: &[u8], from: SocketAddr) -> Option<Vec<u8>> {
    if from.port() == 0 || from.ip().is_unspecified() || from.ip().is_multicast() {
        return None;
    }
    // Its last attribute a FINGERPRINT (`decode` checks its value).
    let fingerprint = packet.len() >= 28
        && packet[packet.len() - 8..packet.len() - 6] == attr::FINGERPRINT.to_be_bytes();
    if !stun::is_stun(packet) || !fingerprint {
        return None;
    }
    let request = Message::decode(packet)?;
    (request.class == Class::Request && request.method == method::BINDING).then(|| {
        request
            .reply(Class::Success)
            .with_address(attr::XOR_MAPPED_ADDRESS, from)
            .encode(None, true)
    })
}

/// Serves on `listen` until the socket fails.
pub fn run(listen: SocketAddr) -> Result<(), String> {
    let socket = UdpSocket::bind(listen).map_err(|e| format!("UDP {listen}: {e}"))?;
    println!("STUN on UDP {listen}: Binding requests answered, nothing else");
    let mut buffer = [0u8; 1500];
    let (mut answered, mut left_out) = (0u64, 0u64);
    let mut since = Instant::now();
    loop {
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => match answer(&buffer[..length], from) {
                Some(reply) => {
                    let _ = socket.send_to(&reply, from);
                    answered += 1;
                }
                None => left_out += 1,
            },
            // An ICMP error for an earlier answer, reported on this socket by some systems: nothing to do.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Interrupted
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionRefused
                ) => {}
            Err(error) => return Err(format!("UDP {listen}: {error}")),
        }
        if since.elapsed() >= REPORT_EVERY {
            println!(
                "STUN: {answered} answered, {left_out} left out in {} min",
                since.elapsed().as_secs() / 60
            );
            (answered, left_out) = (0, 0);
            since = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: &str = "198.51.100.20:40000";

    #[test]
    fn a_binding_request_is_answered_with_the_address_it_came_from() {
        let from: SocketAddr = FROM.parse().unwrap();
        let request = Message::new(Class::Request, method::BINDING, [7; 12]).encode(None, true);
        let reply = answer(&request, from).unwrap();
        assert_eq!(reply.len(), 40);
        let reply = Message::decode(&reply).unwrap();
        assert_eq!(reply.class, Class::Success);
        assert_eq!(reply.method, method::BINDING);
        assert_eq!(reply.transaction, [7; 12]);
        assert_eq!(reply.address(attr::XOR_MAPPED_ADDRESS), Some(from));
        // IPv6 too.
        let from6: SocketAddr = "[2001:db8::20]:40000".parse().unwrap();
        let reply6 = answer(&request, from6).unwrap();
        assert_eq!(reply6.len(), 52);
        assert_eq!(
            Message::decode(&reply6)
                .unwrap()
                .address(attr::XOR_MAPPED_ADDRESS),
            Some(from6)
        );
    }

    #[test]
    fn anything_else_is_left_unanswered() {
        let from: SocketAddr = FROM.parse().unwrap();
        // Not a request, another method, not STUN at all, a cut-off message.
        let success = Message::new(Class::Success, method::BINDING, [1; 12]).encode(None, true);
        let allocate = Message::new(Class::Request, method::ALLOCATE, [2; 12]).encode(None, true);
        let indication =
            Message::new(Class::Indication, method::BINDING, [3; 12]).encode(None, true);
        let request = Message::new(Class::Request, method::BINDING, [4; 12]).encode(None, true);
        // Without FINGERPRINT (20 bytes, which would be answered with 40), or a wrong one.
        let bare = Message::new(Class::Request, method::BINDING, [5; 12]).encode(None, false);
        let mut wrong = request.clone();
        *wrong.last_mut().unwrap() ^= 1;
        for packet in [
            &success[..],
            &allocate[..],
            &indication[..],
            &bare[..],
            &wrong[..],
            b"GET / HTTP/1.1\r\n\r\n",
            &[0u8; 4][..],
            &request[..request.len() - 3],
        ] {
            assert_eq!(answer(packet, from), None, "{packet:?}");
        }
        // Nowhere to reply to.
        for nowhere in ["0.0.0.0:40000", "198.51.100.20:0", "224.0.0.1:40000"] {
            assert_eq!(
                answer(&request, nowhere.parse().unwrap()),
                None,
                "{nowhere}"
            );
        }
    }
}
