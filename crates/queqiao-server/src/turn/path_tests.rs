//! Real Peer, ICE/DTLS/SCTP and TURN on loopback. Only account signaling and the two
//! independently switchable packet-loss directions between one client and its relay are fixtures.
use super::*;
use queqiao_core::viewer_settings::RelayChoice;
use queqiao_transport::{
    Addresses, Error, IceServers, Peer, PeerEvent, Restarter, Role, Signaling, TurnServer,
};
use std::sync::{atomic::AtomicBool, mpsc as channel};

type SignalMessage = (String, String);

struct Wire {
    tx: channel::Sender<SignalMessage>,
    rx: channel::Receiver<SignalMessage>,
    held: Vec<SignalMessage>,
    servers: IceServers,
}

impl Signaling for Wire {
    fn send(&mut self, kind: &str, body: &str) -> Result<(), Error> {
        self.tx
            .send((kind.into(), body.into()))
            .map_err(|e| Error(e.to_string()))
    }
    fn expect(&mut self, kind: &str) -> Result<String, Error> {
        loop {
            if let Some(body) = self.take(kind) {
                return Ok(body);
            }
            self.held.push(
                self.rx
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(|e| Error(e.to_string()))?,
            );
        }
    }
    fn take(&mut self, kind: &str) -> Option<String> {
        self.held.extend(self.rx.try_iter());
        let at = self.held.iter().position(|(k, _)| k == kind)?;
        Some(self.held.remove(at).1)
    }
    fn ice_servers(&mut self, _: Option<&str>) -> Result<IceServers, Error> {
        Ok(self.servers.clone())
    }
    fn local_ip(&self) -> Result<IpAddr, Error> {
        Ok(Ipv4Addr::LOCALHOST.into())
    }
}

fn access(config: &TurnConfig, address: SocketAddr, name: &str, device: &str) -> TurnServer {
    let (username, password, _) = config.credentials(1, device, "test");
    TurnServer {
        address,
        name: name.into(),
        username,
        password,
        tcp: config.prefer_tcp,
    }
}

struct Side {
    peer: Peer,
    wire: Wire,
    restart: Restarter,
    open: bool,
    video_frames: usize,
    path: String,
    transport: &'static str,
    notes: Vec<String>,
}

async fn peers(viewer: Vec<TurnServer>, agent: Vec<TurnServer>) -> [Side; 2] {
    let (a_tx, b_rx) = channel::channel();
    let (b_tx, a_rx) = channel::channel();
    let start = |role, nodes: Vec<TurnServer>, tx, rx| {
        tokio::task::spawn_blocking(move || {
            let mut nodes = nodes.into_iter();
            let servers = IceServers {
                turn: nodes.next(),
                backups: nodes.collect(),
                ..Default::default()
            };
            let mut wire = Wire {
                tx,
                rx,
                servers,
                held: Vec::new(),
            };
            let choice = RelayChoice {
                always: true,
                server: "chosen".into(),
            };
            let peer =
                Peer::start_with_relay(role, &mut wire, Addresses::RouteOnly, choice).unwrap();
            Side {
                notes: peer.candidates().to_vec(),
                peer,
                wire,
                restart: Restarter::new(role),
                open: false,
                video_frames: 0,
                path: String::new(),
                transport: "",
            }
        })
    };
    let (viewer, agent) = tokio::join!(
        start(Role::Viewer, viewer, a_tx, a_rx),
        start(Role::Agent, agent, b_tx, b_rx)
    );
    [viewer.unwrap(), agent.unwrap()]
}

impl Side {
    fn drive(&mut self, expected: &[u8]) -> bool {
        let mut delivered = false;
        while let Some(event) = self.peer.try_event() {
            self.restart
                .on_event(&event, &self.peer, &mut self.wire, &mut self.notes);
            match event {
                PeerEvent::ChannelOpen => self.open = true,
                PeerEvent::Video { .. } | PeerEvent::TrackVideo { .. } => self.video_frames += 1,
                PeerEvent::Path(path) => {
                    self.transport = queqiao_transport::path_transport(&path);
                    self.path = path;
                }
                PeerEvent::PathTransport(_, transport) => self.transport = transport,
                PeerEvent::Note(note) => self.notes.push(note),
                PeerEvent::Data(data) => delivered |= data == expected,
                PeerEvent::Closed(why) => panic!("session closed: {why}, {:?}", self.notes),
                _ => {}
            }
        }
        self.restart
            .step(&self.peer, &mut self.wire, &mut self.notes);
        delivered
    }
}

/// A TCP-only last hop. Drop some primary media packets after TURN framing, while the
/// auxiliary stream carries all its packets. The real client and relay measure the deficit.
async fn congested_leg(
    server: SocketAddr,
    upload: bool,
) -> (SocketAddr, Arc<AtomicUsize>, Arc<tokio::sync::Notify>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let extra_packets = Arc::new(AtomicUsize::new(0));
    let cut = Arc::new(tokio::sync::Notify::new());
    let seen = extra_packets.clone();
    let breaker = cut.clone();
    tokio::spawn(async move {
        loop {
            let Ok((front, _)) = listener.accept().await else {
                break;
            };
            let seen = seen.clone();
            let breaker = breaker.clone();
            tokio::spawn(async move {
                let Ok(back) = TcpStream::connect(server).await else {
                    return;
                };
                let _ = front.set_nodelay(true);
                let _ = back.set_nodelay(true);
                let (mut from_client, mut to_client) = front.into_split();
                let (mut from_server, mut to_server) = back.into_split();
                let extra = AtomicBool::new(false);
                tokio::select! {
                    _ = forward_media(&mut from_client,&mut to_server,upload,&extra,&seen,&breaker) => {},
                    _ = forward_media(&mut from_server,&mut to_client,!upload,&extra,&seen,&breaker) => {}
                }
            });
        }
    });
    (addr, extra_packets, cut)
}

async fn forward_media(
    input: &mut tokio::net::tcp::OwnedReadHalf,
    out: &mut tokio::net::tcp::OwnedWriteHalf,
    impair: bool,
    extra: &AtomicBool,
    seen: &AtomicUsize,
    cut: &tokio::sync::Notify,
) {
    let mut buf = [0; 16384];
    let mut frames = TcpFrames::default();
    let mut index = 0;
    loop {
        let n = tokio::select! {
            n = input.read(&mut buf) => n,
            _ = cut.notified(), if extra.load(Ordering::Relaxed) => return
        };
        let Ok(n) = n else { return };
        if n == 0 {
            return;
        }
        frames.push(&buf[..n]);
        while let Ok(Some(frame)) = frames.next_frame() {
            if let Some(m) = Message::decode(&frame)
                && m.method == method::BINDING
                && m.get(attr::PATH_STREAM).is_some_and(|v| v.len() == 17)
            {
                extra.store(true, Ordering::Relaxed);
            }
            if impair
                && stun::parse_channel_data(&frame)
                    .is_some_and(|(_, p)| queqiao_core::relay_path::bulk(p))
            {
                index += 1;
                if extra.load(Ordering::Relaxed) {
                    seen.fetch_add(1, Ordering::Relaxed);
                } else if index % 3 == 0 {
                    continue;
                }
            }
            if out.write_all(&stun::tcp_frame(frame)).await.is_err() {
                return;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn media_pressure_opens_an_extra_upload_stream() {
    media_trial(true, (47940, 47959)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn media_pressure_opens_an_extra_download_stream() {
    media_trial(false, (47960, 47979)).await;
}

async fn media_trial(upload: bool, ports: (u16, u16)) {
    let (config, server) = super::tcp_tests::start(false, ports).await;
    let (front, extras, cut) = congested_leg(server, upload).await;
    let tested = usize::from(upload);
    let mut sides = peers(
        vec![access(
            &config,
            if upload { server } else { front },
            "chosen",
            "viewer",
        )],
        vec![access(
            &config,
            if upload { front } else { server },
            "chosen",
            "agent",
        )],
    )
    .await;
    exchange(&mut sides, 1, |s| s.iter().all(|p| p.open)).await;
    assert_eq!(extras.load(Ordering::Relaxed), 0);
    let mut frame = vec![0x55; 6000];
    frame[..5].copy_from_slice(&[0, 0, 0, 1, 0x65]);
    let mut timestamp = 0;
    let deadline = Instant::now() + Duration::from_secs(30);
    while extras.load(Ordering::Relaxed) < 20 || sides[0].video_frames == 0 {
        sides[1].peer.send_video(
            frame.clone(),
            timestamp,
            queqiao_core::protocol::VideoCodec::H264,
            true,
        );
        timestamp += 3000;
        sides[0].drive(&[]);
        sides[1].drive(&[]);
        assert!(Instant::now() < deadline, "{:?}", sides[1].notes);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let opposite = if upload { "download" } else { "upload" };
    assert!(
        sides[tested]
            .notes
            .iter()
            .filter(|n| n.contains("TCP stream selection"))
            .all(|n| n.contains(&format!("{opposite} Primary")))
    );
    cut.notify_one();
    exchange(&mut sides, 2, |s| {
        s[tested]
            .notes
            .iter()
            .any(|note| note.contains("upload Primary, download Primary"))
    })
    .await;
}

async fn exchange(sides: &mut [Side; 2], phase: u8, ready: impl Fn(&[Side; 2]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(16);
    let mut delivered = [false; 2];
    loop {
        for (i, side) in sides.iter_mut().enumerate() {
            delivered[i] |= side.drive(&[phase, 1 - i as u8]);
            if side.open {
                side.peer.send_data(vec![phase, i as u8]);
            }
        }
        if delivered == [true; 2] && ready(sides) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "phase {phase}, delivered {delivered:?}, viewer {:?}, agent {:?}",
            sides[0].notes,
            sides[1].notes
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[derive(Default)]
struct Link {
    up: AtomicBool,
    down: AtomicBool,
    slow_down: AtomicBool,
    sent: AtomicUsize,
    received: AtomicUsize,
}

// Keep both sockets open. On Windows a run of ephemeral UDP ports can fall
// entirely within a TCP reservation (and vice versa), so alternate allocators.
async fn reserve_pair(tcp_first: bool) -> std::io::Result<(UdpSocket, tokio::net::TcpSocket)> {
    let any = SocketAddr::from(([127, 0, 0, 1], 0));
    let tcp = tokio::net::TcpSocket::new_v4()?;
    let udp = if tcp_first {
        tcp.bind(any)?;
        UdpSocket::bind(tcp.local_addr()?).await?
    } else {
        let udp = UdpSocket::bind(any).await?;
        tcp.bind(udp.local_addr()?)?;
        udp
    };
    Ok((udp, tcp))
}

async fn loopback_pair() -> (UdpSocket, tokio::net::TcpSocket) {
    for attempt in 0..64 {
        match reserve_pair(attempt % 2 == 0).await {
            Ok(pair) => return pair,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                ) => {}
            Err(error) => panic!("reserve a loopback port for both transports: {error}"),
        }
    }
    panic!("no loopback port available on both transports");
}

#[tokio::test]
async fn simultaneous_loopback_pairs_hold_distinct_matching_ports() {
    let mut held = Vec::new();
    let mut addresses = std::collections::HashSet::new();
    for _ in 0..8 {
        let (udp, tcp) = loopback_pair().await;
        let address = udp.local_addr().unwrap();
        assert!(address.ip().is_loopback());
        assert_eq!(tcp.local_addr().unwrap(), address);
        assert!(addresses.insert(address));
        held.push((udp, tcp));
    }
}

// Forward the TCP allocation and its UDP socket independently. Preserve the TCP source port for
// UDP at both ends, as on a public interface, so the relay can probe down even with no UDP upload.
async fn link(server: SocketAddr) -> (SocketAddr, Arc<Link>) {
    let (udp, tcp) = loopback_pair().await;
    let address = udp.local_addr().unwrap();
    let front = Arc::new(udp);
    let listener = tcp.listen(8).unwrap();
    let switches = Arc::new(Link::default());
    let wire = switches.clone();
    tokio::spawn(async move {
        let (mut client, peer) = listener.accept().await.unwrap();
        let (back, tcp) = loopback_pair().await;
        let mut backend = tcp.connect(server).await.unwrap();
        back.connect(server).await.unwrap();
        client.set_nodelay(true).unwrap();
        backend.set_nodelay(true).unwrap();
        let copy = tokio::io::copy_bidirectional(&mut client, &mut backend);
        tokio::pin!(copy);
        let mut up = vec![0; 65536];
        let mut down = vec![0; 65536];
        loop {
            tokio::select! {
                _ = &mut copy => break,
                Ok((n, from)) = front.recv_from(&mut up) => {
                    if from == peer && wire.up.load(Ordering::Relaxed) {
                        back.send(&up[..n]).await.unwrap();
                        if application_data(&up[..n]) { wire.sent.fetch_add(1, Ordering::Relaxed); }
                    }
                }
                Ok(n) = back.recv(&mut down) => {
                    if wire.down.load(Ordering::Relaxed) {
                        if wire.slow_down.load(Ordering::Relaxed) {
                            let front = front.clone();
                            let packet = down[..n].to_vec();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(120)).await;
                                let _ = front.send_to(&packet, peer).await;
                            });
                        } else {
                            front.send_to(&down[..n], peer).await.unwrap();
                        }
                        if application_data(&down[..n]) { wire.received.fetch_add(1, Ordering::Relaxed); }
                    }
                }
            }
        }
    });
    (address, switches)
}

fn application_data(frame: &[u8]) -> bool {
    stun::parse_channel_data(frame).is_some_and(|(_, bytes)| bytes.first() == Some(&23))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_session_keeps_healthy_directions_and_recovers_each_failed_leg() {
    let (config, server) = super::tcp_tests::start(false, (47720, 47739)).await;
    // Exercise both orders of failure and all four protocol combinations. A live
    // UDP leg with slightly slower probes still carries the application packets.
    for lose_up_first in [false, true] {
        let (front, wire) = link(server).await;
        wire.up.store(true, Ordering::Relaxed);
        wire.down.store(true, Ordering::Relaxed);
        let mut sides = peers(
            vec![access(&config, front, "chosen", "v")],
            vec![access(&config, server, "chosen", "a")],
        )
        .await;
        let mixed = if lose_up_first {
            "↑TCP ↓UDP"
        } else {
            "↑UDP ↓TCP"
        };
        for (phase, (up, down, slow, label)) in [
            (true, true, false, "UDP"),
            (true, true, true, "UDP"),
            (!lose_up_first, lose_up_first, false, mixed),
            (false, false, false, "TCP"),
            (true, true, false, "TCP"),
        ]
        .into_iter()
        .enumerate()
        {
            let sent = wire.sent.load(Ordering::Relaxed);
            let received = wire.received.load(Ordering::Relaxed);
            wire.up.store(up, Ordering::Relaxed);
            wire.down.store(down, Ordering::Relaxed);
            wire.slow_down.store(slow, Ordering::Relaxed);
            let since = Instant::now();
            exchange(&mut sides, phase as u8, |sides| {
                sides[0].transport == label
                    && (!matches!(phase, 1 | 4) || since.elapsed() >= Duration::from_secs(4))
                    && (label == "TCP" || !up || wire.sent.load(Ordering::Relaxed) > sent)
                    && (label == "TCP" || !down || wire.received.load(Ordering::Relaxed) > received)
            })
            .await;
            assert!(sides.iter().all(|side| side.path.contains("(chosen)")));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_udp_only_node_carries_the_session_without_contacting_the_backup() {
    // Reserve both protocols. An ephemeral TCP port alone can already be in use
    // by a UDP socket, making this fixture accidentally test backup failover.
    let (udp, tcp) = loopback_pair().await;
    let _occupied_tcp = tcp.listen(8).unwrap();
    let address = udp.local_addr().unwrap();
    let config = Arc::new(TurnConfig::new(
        address,
        address.ip(),
        (47780, 47799),
        false,
        [4; 32],
        0.0,
    ));
    tokio::spawn(serve_on_udp(config.clone(), udp));
    let (backup, b) = super::tcp_tests::start(false, (47800, 47819)).await;
    let nodes = |device| {
        vec![
            access(&config, address, "chosen", device),
            access(&backup, b, "backup", device),
        ]
    };
    let mut sides = peers(nodes("v"), nodes("a")).await;
    exchange(&mut sides, 7, |sides| {
        sides
            .iter()
            .all(|s| s.transport == "UDP" && s.path.contains("(chosen)"))
    })
    .await;
    assert!(config.inside.load(Ordering::Relaxed) > 0);
    assert_eq!(backup.inside.load(Ordering::Relaxed), 0);
    assert!(
        sides
            .iter()
            .all(|s| !s.notes.iter().any(|line| line.contains("trying")
                && line.contains(&b.to_string())
                || line.contains("checking backup relay")))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_that_allocates_but_cannot_relay_falls_back_after_ice_checks() {
    // Disjoint port ranges: both preferred listeners accept both transports, but neither can
    // forward to the other's allocations. Only the shared backup can carry application data.
    let (left, v) = super::tcp_tests::start(true, (47740, 47749)).await;
    let (right, a) = super::tcp_tests::start(true, (47750, 47759)).await;
    let (backup, b) = super::tcp_tests::start(false, (47760, 47779)).await;
    let mut sides = peers(
        vec![
            access(&left, v, "chosen", "v"),
            access(&backup, b, "backup", "v"),
        ],
        vec![
            access(&right, a, "chosen", "a"),
            access(&backup, b, "backup", "a"),
        ],
    )
    .await;
    exchange(&mut sides, 42, |_| {
        backup.inside.load(Ordering::Relaxed) > 0
    })
    .await;
    for side in &sides {
        assert!(side.path.contains("(backup)"), "{}", side.path);
        assert!(
            side.notes
                .iter()
                .any(|n| n.contains("checking backup relay"))
        );
    }
}
