//! STUN (RFC 8489) and TURN (RFC 8656) messages, shared by the TURN client in queqiao-transport and the
//! STUN/TURN server in queqiao-server. Only what Queqiao uses: Binding, Allocate, Refresh, CreatePermission,
//! ChannelBind, Send and Data, long-term credentials (MESSAGE-INTEGRITY with HMAC-SHA1), FINGERPRINT, and
//! ChannelData framing, over UDP and over TCP ([`TcpFrames`]).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;

pub const MAGIC: u32 = 0x2112_A442;
const HEADER: usize = 20;
const FINGERPRINT_XOR: u32 = 0x5354_554E;

pub mod method {
    pub const BINDING: u16 = 0x001;
    pub const ALLOCATE: u16 = 0x003;
    pub const REFRESH: u16 = 0x004;
    pub const SEND: u16 = 0x006;
    pub const DATA: u16 = 0x007;
    pub const CREATE_PERMISSION: u16 = 0x008;
    pub const CHANNEL_BIND: u16 = 0x009;
}

pub mod attr {
    pub const USERNAME: u16 = 0x0006;
    pub const MESSAGE_INTEGRITY: u16 = 0x0008;
    pub const ERROR_CODE: u16 = 0x0009;
    pub const CHANNEL_NUMBER: u16 = 0x000C;
    pub const LIFETIME: u16 = 0x000D;
    pub const XOR_PEER_ADDRESS: u16 = 0x0012;
    pub const DATA: u16 = 0x0013;
    pub const REALM: u16 = 0x0014;
    pub const NONCE: u16 = 0x0015;
    pub const XOR_RELAYED_ADDRESS: u16 = 0x0016;
    pub const REQUESTED_TRANSPORT: u16 = 0x0019;
    pub const XOR_MAPPED_ADDRESS: u16 = 0x0020;
    pub const SOFTWARE: u16 = 0x8022;
    pub const FINGERPRINT: u16 = 0x8028;
    /// Queqiao's own, comprehension-optional (other STUN servers and clients pass over it): a relay that wants TCP
    /// puts 16 random bytes in its Allocate answer over TCP, and a Binding request over UDP that carries them ties the
    /// UDP address it came from to that allocation, whose client may then send its ChannelData over UDP (the relay's
    /// answer carries the attribute back, empty). What the relay sends its client stays on TCP: from such a relay UDP
    /// takes a slower route, while UDP to it is as fast as ever and loses nothing to TCP's resending (2026-12-01).
    pub const UP_TOKEN: u16 = 0xC0E1;
    /// Negotiated on authenticated TCP Allocate. Paired Binding measurements distinguish
    /// UDP upload receipts on TCP from UDP download challenges acknowledged on TCP.
    pub const PATH_PROBE: u16 = 0xC0E2;
    pub const PATH_RECEIPT: u16 = 0xC0E3;
    pub const PATH_CHALLENGE: u16 = 0xC0E4;
    /// Empty in Allocate to negotiate extra TCP streams. On a probe, the requested
    /// downstream TCP selection. On a new stream, the allocation token and slot,
    /// authenticated with the owning allocation's key and a fresh connection challenge.
    pub const PATH_STREAM: u16 = 0xC0E5;
    /// Cumulative bulk upload received, download offered and queued download packets.
    pub const PATH_TRAFFIC: u16 = 0xC0E6;
    pub const PADDING: u16 = 0x0026;
}

/// The largest frame on a TCP stream: a STUN message of the largest length, or ChannelData of the largest length with
/// its padding.
pub const MAX_TCP_FRAME: usize = HEADER + 0xFFFF;

/// REQUESTED-TRANSPORT value for UDP (protocol 17).
pub const TRANSPORT_UDP: [u8; 4] = [17, 0, 0, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Request,
    Indication,
    Success,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub class: Class,
    pub method: u16,
    pub transaction: [u8; 12],
    /// Attributes in order, without MESSAGE-INTEGRITY and FINGERPRINT (`encode` adds those).
    pub attributes: Vec<(u16, Vec<u8>)>,
    /// Whether the decoded message carried MESSAGE-INTEGRITY (check it with [`check_integrity`]).
    pub has_integrity: bool,
}

impl Message {
    pub fn new(class: Class, method: u16, transaction: [u8; 12]) -> Message {
        Message {
            class,
            method,
            transaction,
            attributes: Vec::new(),
            has_integrity: false,
        }
    }

    /// A response to `self` (same method and transaction).
    pub fn reply(&self, class: Class) -> Message {
        Message::new(class, self.method, self.transaction)
    }

    pub fn with(mut self, kind: u16, value: impl Into<Vec<u8>>) -> Message {
        self.attributes.push((kind, value.into()));
        self
    }

    pub fn with_address(self, kind: u16, address: SocketAddr) -> Message {
        let value = xor_address(address, &self.transaction);
        self.with(kind, value)
    }

    pub fn with_error(self, code: u16, reason: &str) -> Message {
        let mut value = vec![0, 0, (code / 100) as u8, (code % 100) as u8];
        value.extend_from_slice(reason.as_bytes());
        self.with(attr::ERROR_CODE, value)
    }

    pub fn get(&self, kind: u16) -> Option<&[u8]> {
        self.attributes
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, v)| v.as_slice())
    }

    pub fn text(&self, kind: u16) -> Option<String> {
        self.get(kind)
            .map(|v| String::from_utf8_lossy(v).into_owned())
    }

    pub fn address(&self, kind: u16) -> Option<SocketAddr> {
        unxor_address(self.get(kind)?, &self.transaction)
    }

    pub fn u32(&self, kind: u16) -> Option<u32> {
        Some(u32::from_be_bytes(
            self.get(kind)?.get(..4)?.try_into().ok()?,
        ))
    }

    pub fn error_code(&self) -> Option<u16> {
        let value = self.get(attr::ERROR_CODE)?;
        Some(u16::from(*value.get(2)? & 7) * 100 + u16::from(*value.get(3)?))
    }

    /// The message as bytes, with MESSAGE-INTEGRITY when `integrity_key` is given, and FINGERPRINT when
    /// asked.
    pub fn encode(&self, integrity_key: Option<&[u8]>, fingerprint: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + 64);
        out.extend_from_slice(&message_type(self.class, self.method).to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&MAGIC.to_be_bytes());
        out.extend_from_slice(&self.transaction);
        for (kind, value) in &self.attributes {
            push_attribute(&mut out, *kind, value);
        }
        if let Some(key) = integrity_key {
            let length = out.len() - HEADER + 24;
            set_length(&mut out, length);
            let mac = hmac_sha1(key, &out);
            push_attribute(&mut out, attr::MESSAGE_INTEGRITY, &mac);
        }
        if fingerprint {
            let length = out.len() - HEADER + 8;
            set_length(&mut out, length);
            let crc = crc32fast::hash(&out) ^ FINGERPRINT_XOR;
            push_attribute(&mut out, attr::FINGERPRINT, &crc.to_be_bytes());
        }
        let length = out.len() - HEADER;
        set_length(&mut out, length);
        out
    }

    /// Parses a STUN message. `None` for anything else, or when its FINGERPRINT is wrong.
    pub fn decode(bytes: &[u8]) -> Option<Message> {
        if !is_stun(bytes) {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        if HEADER + length != bytes.len() || !length.is_multiple_of(4) {
            return None;
        }
        let (class, method) = split_type(u16::from_be_bytes([bytes[0], bytes[1]]));
        let mut message = Message::new(class, method, bytes[8..20].try_into().ok()?);
        let mut at = HEADER;
        while at + 4 <= bytes.len() {
            let kind = u16::from_be_bytes([bytes[at], bytes[at + 1]]);
            let size = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
            let value = bytes.get(at + 4..at + 4 + size)?;
            match kind {
                attr::MESSAGE_INTEGRITY => message.has_integrity = true,
                attr::FINGERPRINT => {
                    let expected = crc32fast::hash(&bytes[..at]) ^ FINGERPRINT_XOR;
                    if value != expected.to_be_bytes() {
                        return None;
                    }
                }
                // Only FINGERPRINT may follow MESSAGE-INTEGRITY.
                _ if message.has_integrity => {}
                _ => message.attributes.push((kind, value.to_vec())),
            }
            at += 4 + size.div_ceil(4) * 4;
        }
        Some(message)
    }
}

/// Checks the MESSAGE-INTEGRITY of a received message with `key` (constant time).
pub fn check_integrity(bytes: &[u8], key: &[u8]) -> bool {
    let mut at = HEADER;
    while at + 4 <= bytes.len() {
        let kind = u16::from_be_bytes([bytes[at], bytes[at + 1]]);
        let size = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
        if kind == attr::MESSAGE_INTEGRITY {
            let Some(received) = bytes.get(at + 4..at + 24) else {
                return false;
            };
            let mut covered = bytes[..at].to_vec();
            set_length(&mut covered, at - HEADER + 24);
            let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC takes any key length");
            mac.update(&covered);
            return mac.verify_slice(received).is_ok();
        }
        at += 4 + size.div_ceil(4) * 4;
    }
    false
}

/// A STUN message (rather than ChannelData, RTP, DTLS...): first two bits 0 and the magic cookie.
pub fn is_stun(bytes: &[u8]) -> bool {
    bytes.len() >= HEADER && bytes[0] & 0xC0 == 0 && bytes[4..8] == MAGIC.to_be_bytes()
}

/// ChannelData framing: channel number, length, payload (not padded: allowed over UDP).
pub fn channel_data(channel: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// The channel number and payload of a ChannelData message.
pub fn parse_channel_data(bytes: &[u8]) -> Option<(u16, &[u8])> {
    if bytes.len() < 4 || !(0x40..=0x7F).contains(&bytes[0]) {
        return None;
    }
    let channel = u16::from_be_bytes([bytes[0], bytes[1]]);
    let length = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
    Some((channel, bytes.get(4..4 + length)?))
}

/// A TCP stream that is not STUN or TURN (it is closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotTurn;

/// The length of the frame a TCP stream holds from `bytes` on, padding included, by its header: a STUN message (20 bytes
/// and its length) or ChannelData (4 bytes and its length, padded to a multiple of 4 over TCP: RFC 8656 section 12.5).
/// None until the first 4 bytes are in; NotTurn when they start neither.
pub fn tcp_frame_length(bytes: &[u8]) -> Result<Option<usize>, NotTurn> {
    let Some(header) = bytes.get(..4) else {
        return Ok(None);
    };
    let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
    match header[0] {
        0x00..=0x3F if length.is_multiple_of(4) => Ok(Some(HEADER + length)),
        0x40..=0x7F => Ok(Some(4 + length.next_multiple_of(4))),
        _ => Err(NotTurn),
    }
}

/// A frame for a TCP stream: ChannelData padded to a multiple of 4 bytes, a STUN message as it is.
pub fn tcp_frame(mut frame: Vec<u8>) -> Vec<u8> {
    if frame
        .first()
        .is_some_and(|first| (0x40..=0x7F).contains(first))
    {
        frame.resize(frame.len().next_multiple_of(4), 0);
    }
    frame
}

/// What a TCP stream of STUN and TURN carries, cut into its frames (each as it would come in a datagram: ChannelData
/// without its padding). It never holds more than one frame and what came with it.
pub struct TcpFrames {
    buffer: Vec<u8>,
    start: usize,
    limit: usize,
}

impl Default for TcpFrames {
    fn default() -> TcpFrames {
        TcpFrames::limited(MAX_TCP_FRAME)
    }
}

impl TcpFrames {
    /// Frames of at most `limit` bytes: a longer one makes the stream NotTurn (a server's bound on what it holds).
    pub fn limited(limit: usize) -> TcpFrames {
        TcpFrames {
            buffer: Vec::new(),
            start: 0,
            limit,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        if self.start > 0 && self.start >= self.buffer.len() / 2 {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        self.buffer.extend_from_slice(data);
    }

    /// The next whole frame, if one is in.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, NotTurn> {
        let rest = &self.buffer[self.start..];
        let Some(length) = tcp_frame_length(rest)? else {
            return Ok(None);
        };
        if length > self.limit {
            return Err(NotTurn);
        }
        if rest.len() < length {
            return Ok(None);
        }
        let used = if rest[0] & 0xC0 == 0 {
            length
        } else {
            4 + usize::from(u16::from_be_bytes([rest[2], rest[3]]))
        };
        let frame = rest[..used].to_vec();
        self.start += length;
        if self.start == self.buffer.len() {
            self.buffer.clear();
            self.start = 0;
        }
        Ok(Some(frame))
    }

    /// Bytes waiting for the rest of their frame.
    pub fn waiting(&self) -> usize {
        self.buffer.len() - self.start
    }
}

/// The long-term credential key: MD5("username:realm:password").
pub fn long_term_key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    Md5::digest(format!("{username}:{realm}:{password}").as_bytes()).into()
}

pub fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn message_type(class: Class, method: u16) -> u16 {
    let c: u16 = match class {
        Class::Request => 0,
        Class::Indication => 1,
        Class::Success => 2,
        Class::Error => 3,
    };
    (method & 0x000F)
        | ((method & 0x0070) << 1)
        | ((method & 0x0F80) << 2)
        | ((c & 1) << 4)
        | ((c & 2) << 7)
}

fn split_type(value: u16) -> (Class, u16) {
    let method = (value & 0x000F) | ((value >> 1) & 0x0070) | ((value >> 2) & 0x0F80);
    let class = match ((value >> 4) & 1) | ((value >> 7) & 2) {
        0 => Class::Request,
        1 => Class::Indication,
        2 => Class::Success,
        _ => Class::Error,
    };
    (class, method)
}

fn push_attribute(out: &mut Vec<u8>, kind: u16, value: &[u8]) {
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
    out.resize(out.len() + (4 - value.len() % 4) % 4, 0);
}

fn set_length(out: &mut [u8], length: usize) {
    out[2..4].copy_from_slice(&(length as u16).to_be_bytes());
}

fn xor_address(address: SocketAddr, transaction: &[u8; 12]) -> Vec<u8> {
    let port = address.port() ^ (MAGIC >> 16) as u16;
    let mut value = vec![0];
    match address.ip() {
        IpAddr::V4(ip) => {
            value.push(1);
            value.extend_from_slice(&port.to_be_bytes());
            value.extend_from_slice(&(u32::from(ip) ^ MAGIC).to_be_bytes());
        }
        IpAddr::V6(ip) => {
            value.push(2);
            value.extend_from_slice(&port.to_be_bytes());
            let mask = xor_mask_v6(transaction);
            value.extend(ip.octets().iter().zip(mask).map(|(a, b)| a ^ b));
        }
    }
    value
}

fn unxor_address(value: &[u8], transaction: &[u8; 12]) -> Option<SocketAddr> {
    let port = u16::from_be_bytes([*value.get(2)?, *value.get(3)?]) ^ (MAGIC >> 16) as u16;
    let ip = match value.get(1)? {
        1 => {
            let raw = u32::from_be_bytes(value.get(4..8)?.try_into().ok()?);
            IpAddr::V4(Ipv4Addr::from(raw ^ MAGIC))
        }
        2 => {
            let raw: [u8; 16] = value.get(4..20)?.try_into().ok()?;
            let mask = xor_mask_v6(transaction);
            let mut octets = [0u8; 16];
            for (i, octet) in octets.iter_mut().enumerate() {
                *octet = raw[i] ^ mask[i];
            }
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

fn xor_mask_v6(transaction: &[u8; 12]) -> [u8; 16] {
    let mut mask = [0u8; 16];
    mask[..4].copy_from_slice(&MAGIC.to_be_bytes());
    mask[4..].copy_from_slice(transaction);
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        let text: String = text.split_whitespace().collect();
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    const PASSWORD: &[u8] = b"VOkJxbRl1RmTxUk/WvJxBt";

    #[test]
    fn rfc5769_sample_request() {
        let bytes = unhex(
            "00010058 2112a442 b7e7a701 bc34d686 fa87dfae
             80220010 5354554e 20746573 7420636c 69656e74
             00240004 6e0001ff
             80290008 932ff9b1 51263b36
             00060009 6576746a 3a683676 59202020
             00080014 9aeaa70c bfd8cb56 781ef2b5 b2d3f249 c1b571a2
             80280004 e57a3bcf",
        );
        let message = Message::decode(&bytes).expect("valid, with a correct fingerprint");
        assert_eq!(
            (message.class, message.method),
            (Class::Request, method::BINDING)
        );
        assert_eq!(message.text(attr::USERNAME).as_deref(), Some("evtj:h6vY"));
        assert!(message.has_integrity);
        assert!(check_integrity(&bytes, PASSWORD));
        assert!(!check_integrity(&bytes, b"wrong password"));
        let mut corrupted = bytes.clone();
        corrupted[30] ^= 1;
        assert!(
            Message::decode(&corrupted).is_none(),
            "fingerprint must catch it"
        );
    }

    #[test]
    fn rfc5769_sample_ipv4_response() {
        let bytes = unhex(
            "0101003c 2112a442 b7e7a701 bc34d686 fa87dfae
             8022000b 74657374 20766563 746f7220
             00200008 0001a147 e112a643
             00080014 2b91f599 fd9e90c3 8c7489f9 2af9ba53 f06be7d7
             80280004 c07d4c96",
        );
        let message = Message::decode(&bytes).unwrap();
        assert_eq!(
            (message.class, message.method),
            (Class::Success, method::BINDING)
        );
        assert_eq!(
            message.address(attr::XOR_MAPPED_ADDRESS),
            Some("192.0.2.1:32853".parse().unwrap())
        );
        assert!(check_integrity(&bytes, PASSWORD));
    }

    #[test]
    fn own_messages_round_trip_with_long_term_key() {
        let key = long_term_key("user", "queqiao", "secret");
        let transaction = [7u8; 12];
        let v6: SocketAddr = "[2001:db8::1]:4000".parse().unwrap();
        let request = Message::new(Class::Request, method::CHANNEL_BIND, transaction)
            .with(attr::CHANNEL_NUMBER, [0x40, 0x01, 0, 0])
            .with_address(attr::XOR_PEER_ADDRESS, "203.0.113.9:5000".parse().unwrap())
            .with_address(attr::XOR_RELAYED_ADDRESS, v6)
            .with(attr::USERNAME, "user");
        let bytes = request.encode(Some(&key), true);
        let decoded = Message::decode(&bytes).unwrap();
        assert_eq!(decoded.attributes, request.attributes);
        assert_eq!(decoded.address(attr::XOR_RELAYED_ADDRESS), Some(v6));
        assert!(check_integrity(&bytes, &key));
        let error = request.reply(Class::Error).with_error(438, "Stale Nonce");
        assert_eq!(
            Message::decode(&error.encode(None, false))
                .unwrap()
                .error_code(),
            Some(438)
        );
        let framed = channel_data(0x4001, b"payload");
        assert_eq!(parse_channel_data(&framed), Some((0x4001, &b"payload"[..])));
        assert!(!is_stun(&framed));
    }

    #[test]
    fn tcp_streams_are_cut_into_their_frames() {
        let binding = Message::new(Class::Request, method::BINDING, [7; 12]).encode(None, true);
        let data = channel_data(0x4001, b"hello");
        assert_eq!(tcp_frame(data.clone()).len(), 12);
        assert_eq!(tcp_frame(binding.clone()), binding);
        let stream: Vec<u8> = [
            binding.clone(),
            tcp_frame(data.clone()),
            tcp_frame(channel_data(0x4002, b"")),
            binding.clone(),
        ]
        .concat();
        // Any cut of the stream: in one piece, a byte at a time, and split inside the headers.
        for step in [stream.len(), 1, 3, 7] {
            let mut frames = TcpFrames::default();
            let mut out = Vec::new();
            for piece in stream.chunks(step) {
                frames.push(piece);
                while let Some(frame) = frames.next_frame().unwrap() {
                    out.push(frame);
                }
            }
            assert_eq!(
                out,
                vec![
                    binding.clone(),
                    data.clone(),
                    channel_data(0x4002, b""),
                    binding.clone()
                ]
            );
            assert_eq!(frames.waiting(), 0);
        }
        // Neither STUN nor ChannelData (a TLS ClientHello), or a STUN length that is not a multiple of 4: not a TURN
        // stream.
        let mut frames = TcpFrames::default();
        frames.push(&[0x16, 3, 1, 2, 0, 1]);
        assert_eq!(frames.next_frame(), Err(NotTurn));
        assert_eq!(tcp_frame_length(&[0x80, 1, 0, 4]), Err(NotTurn));
        // Longer than the limit: not waited for.
        let mut frames = TcpFrames::limited(1024);
        frames.push(&[0x40, 1, 0x04, 0x01]);
        assert_eq!(frames.next_frame(), Err(NotTurn));
        let mut frames = TcpFrames::limited(1024);
        frames.push(&tcp_frame(channel_data(0x4001, &[7; 1020])));
        assert_eq!(
            frames.next_frame(),
            Ok(Some(channel_data(0x4001, &[7; 1020])))
        );
        assert_eq!(tcp_frame_length(&[0x00, 1, 0, 6]), Err(NotTurn));
        assert_eq!(tcp_frame_length(&[0x40, 1]), Ok(None));
        // The longest of each fits MAX_TCP_FRAME.
        assert_eq!(
            tcp_frame_length(&[0x7F, 0xFF, 0xFF, 0xFF]),
            Ok(Some(4 + 0x10000))
        );
        assert_eq!(
            tcp_frame_length(&[0x01, 0x01, 0xFF, 0xFC]),
            Ok(Some(20 + 0xFFFC))
        );
        assert!(
            [4 + 0x10000, 20 + 0xFFFC]
                .iter()
                .all(|length| *length <= MAX_TCP_FRAME)
        );
    }
}

/// Robustness: STUN and ChannelData come from anyone on the network. Random messages with well-formed and
/// broken attributes must never panic the decoder, the integrity check or the attribute readers.
#[cfg(test)]
mod robustness {
    use super::*;

    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.next() as u8).collect()
        }
    }

    /// A STUN-looking message: right header and cookie, random attributes (known kinds and others), and
    /// sometimes a length that does not fit.
    fn random_message(random: &mut Random) -> Vec<u8> {
        let kinds = [
            attr::USERNAME,
            attr::MESSAGE_INTEGRITY,
            attr::ERROR_CODE,
            attr::CHANNEL_NUMBER,
            attr::LIFETIME,
            attr::XOR_PEER_ADDRESS,
            attr::DATA,
            attr::REALM,
            attr::NONCE,
            attr::XOR_RELAYED_ADDRESS,
            attr::REQUESTED_TRANSPORT,
            attr::XOR_MAPPED_ADDRESS,
            attr::SOFTWARE,
            attr::FINGERPRINT,
        ];
        let mut attributes = Vec::new();
        for _ in 0..random.below(6) {
            let kind = if random.below(4) == 0 {
                random.next() as u16
            } else {
                kinds[random.below(kinds.len())]
            };
            let length = random.below(40);
            attributes.extend_from_slice(&kind.to_be_bytes());
            let claimed = if random.below(8) == 0 {
                random.next() as u16
            } else {
                length as u16
            };
            attributes.extend_from_slice(&claimed.to_be_bytes());
            attributes.extend(random.bytes(length));
            attributes.extend(vec![0u8; (4 - length % 4) % 4]);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&((random.next() as u16) & 0x3FFF).to_be_bytes());
        let length = if random.below(8) == 0 {
            random.next() as u16
        } else {
            attributes.len() as u16
        };
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(&0x2112_A442u32.to_be_bytes());
        out.extend(random.bytes(12));
        out.extend(attributes);
        out
    }

    #[test]
    fn random_messages_never_panic() {
        let mut random = Random(0xD1B5_4A32_D192_ED03);
        for round in 0..200_000 {
            let bytes = if round % 4 == 0 {
                let length = random.below(64);
                random.bytes(length)
            } else {
                random_message(&mut random)
            };
            let _ = check_integrity(&bytes, b"key");
            let _ = parse_channel_data(&bytes);
            if let Some(message) = Message::decode(&bytes) {
                for kind in [
                    attr::USERNAME,
                    attr::XOR_PEER_ADDRESS,
                    attr::XOR_MAPPED_ADDRESS,
                    attr::XOR_RELAYED_ADDRESS,
                    attr::LIFETIME,
                    attr::CHANNEL_NUMBER,
                    attr::REALM,
                ] {
                    let _ = (
                        message.get(kind),
                        message.text(kind),
                        message.address(kind),
                        message.u32(kind),
                    );
                }
                let _ = message.error_code();
                let _ = message.encode(Some(b"key"), true);
            }
        }
    }
}
