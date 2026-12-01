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

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use queqiao_core::stun::{self, TcpFrames};

/// How long the connection may take (a relay is under 300 ms away from anywhere it is offered).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// A relay that has not taken what was written in this long is gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the thread that writes checks whether it should stop.
const STOP_CHECK: Duration = Duration::from_millis(250);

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

    fn end(&self) {
        self.stop.store(true, Ordering::Relaxed);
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
    while !shared.stop.load(Ordering::Relaxed) {
        let length = match socket.recv(&mut buffer) {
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
        if let Err(error) = (&*stream).write_all(&stun::tcp_frame(buffer[..length].to_vec())) {
            shared.fail(format!("TCP connection to {relay}: {error}"));
            break;
        }
    }
    shared.end();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Instant;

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
