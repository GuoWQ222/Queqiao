//! TURN over TCP (RFC 8656 section 12.5) for the TURN client: a relay that wants TCP (`TurnServer::tcp`: its provider
//! sends UDP from it by a slower route, found 2026-12-01) is reached through a shim, two threads that hold the TCP
//! connection and a UDP socket on this machine. The network thread sends its TURN datagrams to the shim's socket as it
//! would to the relay, and gets the relay's from there: gathering and the session's network thread handle TURN as they
//! always did, with the shim's address standing for the relay's.
//!
//! - The shim's socket takes datagrams only from the network thread's socket (it is connected to it), so nothing else on
//!   this machine or its network can use the allocation.
//! - On the stream ChannelData is padded to a multiple of 4 bytes; what comes back loses its padding, as a datagram
//!   would have come.
//! - The TCP connection leaves from the address the network thread's socket is on (past a VPN's or a proxy's TUN
//!   adapter, as the UDP would).
//! - It ends when its handle is dropped, or the relay closes the connection. A connection that cannot be made, or
//!   breaks, is told to the TURN client as its failure: the next relay is asked, as with UDP.
//! - The two threads share each socket (`&TcpStream` and `&UdpSocket` read and write): nothing is duplicated. Windows
//!   duplicates a socket through its process, which the agent the service starts (its token made strict) may not do:
//!   its TCP connection "could not be shared", and a switch to such a relay froze the session (2026-12-01).
//! - With a negotiated PATH_PROBE, authenticated allocation control stays on TCP. Media can go over UDP in
//!   either direction after independent measurements (`directions`).
//! - Legacy UDP upload: when the relay's Allocate answer carries just a token (`attr::UP_TOKEN`), the shim sends a Binding with
//!   it over UDP from a socket of its own, and while the relay answers (every UP_EVERY; UP_FRESH without an answer and
//!   it stops) ChannelData, the session's own data, goes to the relay over UDP; requests and everything from the relay
//!   stay on TCP. From Beijing to the Hong Kong relay, TCP took 223 ms (median) and up to 645 ms for a
//!   picture of 12 Mbit/s, waiting for each lost packet (0.1 to 0.6 % were lost), where UDP took 41 ms (2026-12-01).

mod directions;
mod policy;
mod secondary;
use queqiao_core::relay_path::{TcpPath, bulk};
use std::sync::atomic::{AtomicU8, AtomicU64};

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use queqiao_core::stun::{self, TcpFrames};

/// How long the connection may take (a relay is under 300 ms away from anywhere it is offered).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// A relay that has not taken what was written in this long is gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the thread that writes checks whether it should stop.
const STOP_CHECK: Duration = Duration::from_millis(250);
/// The Binding that ties the UDP socket to the allocation: again this often while the relay answers (a NAT's new
/// address is tied again in that time), UP_RETRY until it first does, UP_SLOW after UP_TRIES without an answer.
const UP_EVERY: Duration = Duration::from_secs(2);
const UP_RETRY: Duration = Duration::from_millis(500);
const UP_SLOW: Duration = Duration::from_secs(10);
const UP_TRIES: u32 = 10;
/// Without an answer for this long, data goes over TCP again.
const UP_FRESH: Duration = Duration::from_millis(5500);

/// A TCP connection to `address` from `source` (as the routes say when it is unspecified).
pub fn connect_tcp_from(
    source: IpAddr,
    address: SocketAddr,
    timeout: Duration,
) -> std::io::Result<TcpStream> {
    if source.is_unspecified() || source.is_ipv4() != address.is_ipv4() {
        return TcpStream::connect_timeout(&address, timeout);
    }
    crate::interfaces::connect_from(source, address, timeout)
}

/// What the shim's threads share with its handle.
#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    stream: Mutex<Option<Arc<TcpStream>>>,
    failure: Mutex<Option<String>>,
    /// The relay's token for sending over UDP (from its Allocate answer), and whether data goes so now.
    up_token: Mutex<Option<[u8; 16]>>,
    up: AtomicBool,
    down: AtomicBool,
    directional_token: OnceLock<[u8; 16]>,
    directional_udp: OnceLock<Arc<UdpSocket>>,
    write_lock: Mutex<()>,
    stream_key: OnceLock<[u8; 16]>,
    secondary: Mutex<[Option<secondary::Secondary>; 3]>,
    tcp_up: AtomicU8,
    tcp_down: AtomicU8,
    sent: AtomicU64,
    received: AtomicU64,
    up_trouble: AtomicBool,
    down_trouble: AtomicBool,
    blocked: AtomicBool,
}

impl Shared {
    fn fail(&self, why: String) {
        let mut failure = self
            .failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if failure.is_none() && !self.stop.load(Ordering::Relaxed) {
            *failure = Some(why);
        }
    }

    fn write(&self, mut stream: &TcpStream, data: Vec<u8>) -> std::io::Result<()> {
        let _lock = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stream.write_all(&stun::tcp_frame(data))
    }

    fn record_received(&self, data: &[u8]) {
        if self.stream_key.get().is_some()
            && let Some((_, payload)) = stun::parse_channel_data(data)
            && bulk(payload)
        {
            self.received
                .fetch_add(payload.len() as u64, Ordering::Relaxed);
        }
    }

    fn end(&self) {
        self.stop.store(true, Ordering::Relaxed);
        *self
            .secondary
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Default::default();
        if let Some(stream) = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// A TCP connection to a relay, reached at `local` by the socket it was made for.
pub(crate) struct TcpShim {
    pub local: SocketAddr,
    shared: Arc<Shared>,
}

impl TcpShim {
    /// A shim to `relay` for the network thread's socket bound at `owner` (its address as `local_addr` gives it).
    pub fn start(relay: SocketAddr, owner: SocketAddr) -> std::io::Result<TcpShim> {
        // The address the network thread's datagrams come from: its own when bound to one, else the loopback.
        let ip = match owner.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        let socket = UdpSocket::bind(SocketAddr::new(ip, 0))?;
        socket.connect(SocketAddr::new(ip, owner.port()))?;
        socket.set_read_timeout(Some(STOP_CHECK))?;
        let local = socket.local_addr()?;
        let shared = Arc::new(Shared::default());
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("queqiao-turn-tcp".into())
            .spawn(move || run(relay, owner.ip(), socket, thread_shared))?;
        Ok(TcpShim { local, shared })
    }

    /// Whether the session's data currently goes to the relay over UDP.
    pub fn sending_udp(&self) -> bool {
        self.shared.up.load(Ordering::Relaxed)
    }

    pub fn tcp_paths(&self) -> (TcpPath, TcpPath) {
        let read = |v: &AtomicU8| TcpPath::decode(Some(&[v.load(Ordering::Relaxed)]));
        (read(&self.shared.tcp_up), read(&self.shared.tcp_down))
    }

    pub fn enable_streams(&self, key: [u8; 16]) {
        let _ = self.shared.stream_key.set(key);
    }

    pub fn media_trouble(&self, upload: bool) {
        let trouble = if upload {
            &self.shared.up_trouble
        } else {
            &self.shared.down_trouble
        };
        trouble.store(true, Ordering::Relaxed);
    }

    pub fn enable_directions(&self, token: [u8; 16]) {
        let _ = self.shared.directional_token.set(token);
    }

    pub fn adaptive(&self) -> bool {
        self.shared.directional_token.get().is_some()
    }

    pub fn receiving_udp(&self) -> bool {
        self.shared.down.load(Ordering::Relaxed)
    }

    /// Why the connection could not be made or broke, once it did.
    pub fn failure(&self) -> Option<String> {
        self.shared
            .failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Drop for TcpShim {
    fn drop(&mut self) {
        self.shared.end();
    }
}

/// Connects, then writes what the network thread sends (here), while a second thread passes on what the relay sends.
fn run(relay: SocketAddr, source: IpAddr, socket: UdpSocket, shared: Arc<Shared>) {
    let stream = match connect_tcp_from(source, relay, CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(error) => {
            shared.fail(format!("no TCP connection to {relay}: {error}"));
            return;
        }
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let stream = Arc::new(stream);
    {
        let mut kept = shared
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shared.stop.load(Ordering::Relaxed) {
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        *kept = Some(stream.clone());
    }
    let socket = Arc::new(socket);
    let (reader, answers) = (stream.clone(), socket.clone());
    let reading = shared.clone();
    let (receipts, receiver) = mpsc::sync_channel(16);
    let mut receiver = Some(receiver);
    let reader_thread = std::thread::Builder::new()
        .name("queqiao-turn-tcp-in".into())
        .spawn(move || {
            let mut frames = TcpFrames::default();
            let mut buffer = vec![0u8; 16384];
            loop {
                match (&*reader).read(&mut buffer) {
                    Ok(0) => {
                        reading.fail(format!("the relay {relay} closed the TCP connection"));
                        break;
                    }
                    Ok(length) => frames.push(&buffer[..length]),
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(error) => {
                        reading.fail(format!("TCP connection to {relay}: {error}"));
                        break;
                    }
                }
                loop {
                    match frames.next_frame() {
                        Ok(Some(frame)) => {
                            if let Some(sample) = directions::receipt(&frame) {
                                let _ = receipts.try_send((
                                    sample,
                                    Instant::now(),
                                    reading.received.load(Ordering::Relaxed),
                                ));
                                continue;
                            }
                            if let Some(token) = up_token(&frame) {
                                *reading
                                    .up_token
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                    Some(token);
                            }
                            reading.record_received(&frame);
                            let _ = answers.send(&frame);
                        }
                        Ok(None) => break,
                        Err(stun::NotTurn) => {
                            reading.fail(format!("the relay {relay} sent something not TURN"));
                            reading.end();
                            return;
                        }
                    }
                }
            }
            reading.end();
        });
    if reader_thread.is_err() {
        shared.end();
        return;
    }
    let mut buffer = vec![0u8; 65536];
    let mut up = Up::new(relay, source);
    let mut sequence = 0u64;
    while !shared.stop.load(Ordering::Relaxed) {
        let received = socket.recv(&mut buffer);
        let now = Instant::now();
        let token = *shared
            .up_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shared.directional_token.get().is_none() {
            up.tick(token, now);
            shared.up.store(up.ready(now), Ordering::Relaxed);
        }
        let length = match received {
            Ok(length) => length,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            // An ICMP report on the loopback (the network thread's socket was closed): it goes on until dropped.
            Err(_) => continue,
        };
        let datagram = &buffer[..length];
        // Most direct sessions also hold a relay in reserve. Start measuring only when
        // this allocation carries session traffic, after ICE has validated its path.
        if let Some(token) = shared.directional_token.get()
            && stun::parse_channel_data(datagram)
                .is_some_and(|(_, data)| data.first().is_some_and(|b| *b >= 20))
            && let Some(receiver) = receiver.take()
        {
            directions::start(
                relay,
                *token,
                stream.clone(),
                socket.clone(),
                shared.clone(),
                receiver,
            );
        }
        let bulk_len =
            stun::parse_channel_data(datagram).and_then(|(_, p)| bulk(p).then_some(p.len()));
        if let Some(len) = bulk_len {
            shared.sent.fetch_add(len as u64, Ordering::Relaxed);
            sequence = sequence.wrapping_add(1);
        }
        if shared.up.load(Ordering::Relaxed) && stun::parse_channel_data(datagram).is_some() {
            let sent = match shared.directional_udp.get() {
                Some(udp) => udp.send(datagram).is_ok(),
                None => up.send(datagram),
            };
            if sent {
                continue;
            }
        }
        if bulk_len.is_some()
            && let Some(index) = TcpPath::decode(Some(&[shared.tcp_up.load(Ordering::Relaxed)]))
                .extra_index(sequence)
            && shared
                .secondary
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)[index]
                .as_ref()
                .is_some_and(|s| s.send(datagram))
        {
            continue;
        }
        let began = Instant::now();
        if let Err(error) = shared.write(&stream, datagram.to_vec()) {
            shared.fail(format!("TCP connection to {relay}: {error}"));
            break;
        }
        if bulk_len.is_some() && began.elapsed() >= Duration::from_millis(20) {
            shared.blocked.store(true, Ordering::Relaxed);
        }
    }
    shared.end();
}

/// The token in the relay's Allocate answer, if `frame` is one with it.
fn up_token(frame: &[u8]) -> Option<[u8; 16]> {
    if !stun::is_stun(frame) {
        return None;
    }
    let message = stun::Message::decode(frame)?;
    if message.class != stun::Class::Success || message.method != stun::method::ALLOCATE {
        return None;
    }
    if message.get(stun::attr::PATH_PROBE).is_some() {
        // Activated by TurnClient after checking this Allocate response's integrity.
        return None;
    }
    message.get(stun::attr::UP_TOKEN)?.try_into().ok()
}

/// Sending to the relay over UDP: its socket (made once there is a token), the Binding last sent and when the relay
/// last answered one.
struct Up {
    relay: SocketAddr,
    source: IpAddr,
    socket: Option<UdpSocket>,
    /// The socket could not be made: TCP only.
    failed: bool,
    asked: Option<[u8; 12]>,
    tries: u32,
    next: Instant,
    answered: Option<Instant>,
}

impl Up {
    fn new(relay: SocketAddr, source: IpAddr) -> Up {
        Up {
            relay,
            source,
            socket: None,
            failed: false,
            asked: None,
            tries: 0,
            next: Instant::now(),
            answered: None,
        }
    }

    /// Takes the relay's answers, and sends the next Binding when it is due.
    fn tick(&mut self, token: Option<[u8; 16]>, now: Instant) {
        let Some(token) = token else {
            return;
        };
        if self.failed {
            return;
        }
        if self.socket.is_none() {
            match self.open() {
                Ok(socket) => self.socket = Some(socket),
                Err(_) => {
                    self.failed = true;
                    return;
                }
            }
        }
        let Some(socket) = &self.socket else {
            return;
        };
        let mut buffer = [0u8; 1500];
        while let Ok(length) = socket.recv(&mut buffer) {
            if let Some(message) = stun::Message::decode(&buffer[..length])
                && message.class == stun::Class::Success
                && message.method == stun::method::BINDING
                && Some(message.transaction) == self.asked
                && message.get(stun::attr::UP_TOKEN).is_some()
            {
                self.answered = Some(now);
                self.tries = 0;
            }
        }
        if now < self.next {
            return;
        }
        let mut transaction = [0u8; 12];
        if getrandom::fill(&mut transaction).is_err() {
            return;
        }
        let binding = stun::Message::new(stun::Class::Request, stun::method::BINDING, transaction)
            .with(stun::attr::UP_TOKEN, token.to_vec())
            .encode(None, true);
        let _ = socket.send(&binding);
        self.asked = Some(transaction);
        self.tries += 1;
        self.next = now
            + if self.ready(now) {
                UP_EVERY
            } else if self.tries < UP_TRIES {
                UP_RETRY
            } else {
                UP_SLOW
            };
    }

    /// A UDP socket to the relay from the address the TCP connection leaves from (as the routes say when that is
    /// unspecified), answers taken without waiting.
    fn open(&self) -> std::io::Result<UdpSocket> {
        let ip = if self.source.is_unspecified() || self.source.is_ipv4() != self.relay.is_ipv4() {
            if self.relay.is_ipv4() {
                IpAddr::V4(Ipv4Addr::UNSPECIFIED)
            } else {
                IpAddr::V6(Ipv6Addr::UNSPECIFIED)
            }
        } else {
            self.source
        };
        let socket = UdpSocket::bind(SocketAddr::new(ip, 0))?;
        socket.connect(self.relay)?;
        socket.set_nonblocking(true)?;
        Ok(socket)
    }

    /// Whether data goes over UDP: the relay answered a Binding within UP_FRESH.
    fn ready(&self, now: Instant) -> bool {
        self.answered
            .is_some_and(|answered| now.duration_since(answered) < UP_FRESH)
    }

    /// `datagram` to the relay over UDP; false when it could not go (it goes over TCP then).
    fn send(&self, datagram: &[u8]) -> bool {
        self.socket
            .as_ref()
            .is_some_and(|socket| socket.send(datagram).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn datagrams_go_over_tcp_framed_and_come_back_as_datagrams() {
        // A "relay" that echoes each frame it gets, and says what it got.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let relay = listener.local_addr().unwrap();
        let (seen_sender, seen) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut frames = TcpFrames::default();
            let mut buffer = [0u8; 4096];
            loop {
                let length = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(length) => length,
                };
                let raw = buffer[..length].to_vec();
                frames.push(&raw);
                let _ = seen_sender.send(raw);
                while let Ok(Some(frame)) = frames.next_frame() {
                    stream.write_all(&stun::tcp_frame(frame)).unwrap();
                }
            }
        });
        let owner = UdpSocket::bind("0.0.0.0:0").unwrap();
        owner
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let shim = TcpShim::start(relay, owner.local_addr().unwrap()).unwrap();
        assert!(shim.local.ip().is_loopback());
        let data = stun::channel_data(0x4001, b"hello");
        owner.send_to(&data, shim.local).unwrap();
        // On the stream: padded to 12 bytes.
        let raw = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(raw.len(), 12);
        // Back as the datagram it was, from the shim's address.
        let mut buffer = [0u8; 1500];
        let (length, from) = owner.recv_from(&mut buffer).unwrap();
        assert_eq!((&buffer[..length], from), (&data[..], shim.local));
        // Nobody else may send through it.
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        stranger.send_to(&data, shim.local).unwrap();
        assert!(seen.recv_timeout(Duration::from_millis(500)).is_err());
        assert!(shim.failure().is_none());
        // Dropped: the connection ends.
        drop(shim);
    }

    /// A relay with a token: data goes up over UDP while it answers the Bindings, and over TCP before and after.
    #[test]
    fn data_goes_up_over_udp_while_the_relay_answers() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;
        const TOKEN: [u8; 16] = [7; 16];
        // The "relay": TCP and UDP on one port number.
        let (listener, udp) = loop {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            if let Ok(udp) = UdpSocket::bind(listener.local_addr().unwrap()) {
                break (listener, udp);
            }
        };
        let relay = listener.local_addr().unwrap();
        let (tcp_sender, over_tcp) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut frames = TcpFrames::default();
            let mut buffer = [0u8; 4096];
            loop {
                let length = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(length) => length,
                };
                frames.push(&buffer[..length]);
                while let Ok(Some(frame)) = frames.next_frame() {
                    // An Allocate is answered with the token.
                    if let Some(request) = stun::Message::decode(&frame)
                        && request.method == stun::method::ALLOCATE
                    {
                        let answer = request
                            .reply(stun::Class::Success)
                            .with(stun::attr::UP_TOKEN, TOKEN.to_vec())
                            .encode(None, true);
                        stream.write_all(&stun::tcp_frame(answer)).unwrap();
                    }
                    let _ = tcp_sender.send(frame);
                }
            }
        });
        let answering = Arc::new(AtomicBool::new(true));
        let still_answering = answering.clone();
        let (udp_sender, over_udp) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1500];
            loop {
                let Ok((length, from)) = udp.recv_from(&mut buffer) else {
                    return;
                };
                let datagram = &buffer[..length];
                if let Some(binding) = stun::Message::decode(datagram) {
                    if binding.get(stun::attr::UP_TOKEN) == Some(&TOKEN[..])
                        && still_answering.load(Ordering::Relaxed)
                    {
                        let answer = binding
                            .reply(stun::Class::Success)
                            .with(stun::attr::UP_TOKEN, Vec::new())
                            .encode(None, true);
                        udp.send_to(&answer, from).unwrap();
                    }
                    continue;
                }
                let _ = udp_sender.send(datagram.to_vec());
            }
        });
        let owner = UdpSocket::bind("127.0.0.1:0").unwrap();
        owner
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let shim = TcpShim::start(relay, owner.local_addr().unwrap()).unwrap();
        let wait = Duration::from_secs(5);
        // Before the token: over TCP.
        let early = stun::channel_data(0x4001, b"early");
        owner.send_to(&early, shim.local).unwrap();
        assert_eq!(over_tcp.recv_timeout(wait).unwrap(), early);
        // The Allocate goes over TCP, its answer (with the token) comes back to the network thread.
        let allocate = stun::Message::new(stun::Class::Request, stun::method::ALLOCATE, [1; 12])
            .encode(None, true);
        owner.send_to(&allocate, shim.local).unwrap();
        assert_eq!(over_tcp.recv_timeout(wait).unwrap(), allocate);
        let mut buffer = [0u8; 1500];
        let (length, _) = owner.recv_from(&mut buffer).unwrap();
        assert!(up_token(&buffer[..length]).is_some());
        let start = Instant::now();
        while !shim.sending_udp() {
            assert!(start.elapsed() < wait, "no UDP up");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Data over UDP (unpadded, as it was); a request still over TCP.
        let picture = stun::channel_data(0x4001, b"picture");
        owner.send_to(&picture, shim.local).unwrap();
        assert_eq!(over_udp.recv_timeout(wait).unwrap(), picture);
        assert!(over_tcp.recv_timeout(Duration::from_millis(300)).is_err());
        let refresh = stun::Message::new(stun::Class::Request, stun::method::REFRESH, [2; 12])
            .encode(None, true);
        owner.send_to(&refresh, shim.local).unwrap();
        assert_eq!(over_tcp.recv_timeout(wait).unwrap(), refresh);
        // The relay stops answering: within UP_FRESH and a Binding's time, data goes over TCP again.
        answering.store(false, Ordering::Relaxed);
        let start = Instant::now();
        while shim.sending_udp() {
            assert!(start.elapsed() < UP_FRESH + UP_EVERY + wait, "still UDP up");
            std::thread::sleep(Duration::from_millis(50));
        }
        let late = stun::channel_data(0x4001, b"late");
        owner.send_to(&late, shim.local).unwrap();
        assert_eq!(over_tcp.recv_timeout(wait).unwrap(), late);
        assert!(shim.failure().is_none());
    }

    #[test]
    fn a_relay_that_cannot_be_reached_is_a_failure() {
        // A port nobody listens on (taken, then let go).
        let gone = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let owner = UdpSocket::bind("127.0.0.1:0").unwrap();
        let shim = TcpShim::start(gone, owner.local_addr().unwrap()).unwrap();
        let start = Instant::now();
        while shim.failure().is_none() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            shim.failure()
                .is_some_and(|why| why.contains("no TCP connection"))
        );
    }
}
