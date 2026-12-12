//! Two independent measurements on a TCP allocation. Both upload receipts return on TCP;
//! the simultaneous UDP/TCP download probes start at the relay. No clock synchronization.
use super::*;
use policy::{Policy, Route, Snapshot};
use queqiao_core::relay_path::Traffic;
use stun::{Class, Message, attr, method};

const INTERVAL: Duration = Duration::from_secs(1);
const TOLERANCE: Duration = Duration::from_millis(25);

pub(super) enum Receipt {
    Reference([u8; 12], Option<Traffic>),
    Upload([u8; 12]),
}

pub(super) fn receipt(frame: &[u8]) -> Option<Receipt> {
    if !stun::is_stun(frame) {
        return None;
    }
    let m = Message::decode(frame)?;
    if m.class != Class::Success || m.method != method::BINDING {
        return None;
    }
    if m.get(attr::PATH_RECEIPT).is_some() {
        Some(Receipt::Upload(m.transaction))
    } else {
        m.get(attr::PATH_PROBE).map(|_| {
            Receipt::Reference(
                m.transaction,
                m.get(attr::PATH_TRAFFIC).and_then(Traffic::decode),
            )
        })
    }
}

#[derive(Default)]
struct Preference {
    udp: bool,
    contrary: u8,
}

impl Preference {
    fn observe(&mut self, udp: Option<Instant>, tcp: Option<Instant>) {
        let better = udp.is_some_and(|at| tcp.is_none_or(|reference| at <= reference + TOLERANCE));
        if better == self.udp {
            self.contrary = 0;
        } else {
            self.contrary += 1;
            if self.contrary >= 2 {
                self.udp = better;
                self.contrary = 0;
            }
        }
    }
}

pub(super) fn start(
    relay: SocketAddr,
    token: [u8; 16],
    stream: Arc<TcpStream>,
    owner: Arc<UdpSocket>,
    shared: Arc<Shared>,
    receipts: mpsc::Receiver<(Receipt, Instant, u64)>,
) {
    let _ = std::thread::Builder::new()
        .name("queqiao-turn-paths".into())
        .spawn(move || {
            let Ok(local) = stream.local_addr() else {
                return;
            };
            let mut udp = UdpSocket::bind(local)
                .or_else(|_| UdpSocket::bind(SocketAddr::new(local.ip(), 0)))
                .and_then(|socket| {
                    crate::interfaces::keep_on_network(&socket, local.ip())?;
                    socket.connect(relay)?;
                    socket.set_read_timeout(Some(Duration::from_millis(40)))?;
                    Ok(Arc::new(socket))
                })
                .ok();
            if let Some(socket) = &udp {
                let _ = shared.directional_udp.set(socket.clone());
            }
            let (mut up, mut down) = (Preference::default(), Preference::default());
            let (mut tx, mut rx) = (Policy::default(), Policy::default());
            let mut previous: Option<Snapshot> = None;
            let mut down_tcp = TcpPath::Primary;
            let mut missed = 0u8;
            let mut buf = vec![0; 65536];
            while !shared.stop.load(Ordering::Relaxed) {
                let mut id = [0; 12];
                if getrandom::fill(&mut id).is_err() {
                    break;
                }
                let mut request =
                    Message::new(Class::Request, method::BINDING, id).with(attr::PATH_PROBE, []);
                if shared.stream_key.get().is_some() {
                    request = request.with(attr::PATH_STREAM, [down_tcp as u8]);
                }
                let began = Instant::now();
                let sent = shared.sent.load(Ordering::Relaxed);
                let upload = request
                    .clone()
                    .with(attr::UP_TOKEN, token)
                    .with(attr::PADDING, [0; 960]);
                if let Some(socket) = &udp {
                    let _ = socket.send(&upload.encode(None, true));
                }
                if shared
                    .write(
                        &stream,
                        request.with(attr::PADDING, [0; 960]).encode(None, true),
                    )
                    .is_err()
                {
                    break;
                }
                let end = Instant::now() + INTERVAL;
                let (mut reference, mut uploaded, mut download) = (None, None, None);
                let mut sample = None;
                while Instant::now() < end && !shared.stop.load(Ordering::Relaxed) {
                    for (receipt, at, received) in receipts.try_iter() {
                        match receipt {
                            Receipt::Reference(tx, traffic) if tx == id => {
                                reference.get_or_insert(at);
                                sample = traffic.map(|relay| Snapshot {
                                    at,
                                    relay,
                                    local: Traffic {
                                        upload: sent,
                                        download: received,
                                        queued: 0,
                                    },
                                });
                            }
                            Receipt::Upload(tx) if tx == id => {
                                uploaded.get_or_insert(at);
                            }
                            _ => {}
                        }
                    }
                    let Some(socket) = udp.as_ref() else {
                        std::thread::sleep(Duration::from_millis(40));
                        continue;
                    };
                    match socket.recv(&mut buf) {
                        Ok(n) => {
                            let frame = &buf[..n];
                            if stun::parse_channel_data(frame).is_some() {
                                shared.record_received(frame);
                                let _ = owner.send(frame);
                            } else if let Some(m) = Message::decode(frame) {
                                if m.class == Class::Indication && m.method == method::DATA {
                                    let _ = owner.send(frame);
                                } else if m.class == Class::Success
                                    && m.method == method::BINDING
                                    && m.transaction == id
                                    && let Some(secret) = m
                                        .get(attr::PATH_CHALLENGE)
                                        .and_then(|v| <[u8; 16]>::try_from(v).ok())
                                {
                                    download.get_or_insert((Instant::now(), secret));
                                }
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                ErrorKind::WouldBlock
                                    | ErrorKind::TimedOut
                                    | ErrorKind::Interrupted
                            ) || crate::icmp_report(&e) => {}
                        Err(_) => {
                            udp = None;
                        }
                    }
                }
                up.observe(uploaded, reference);
                down.observe(download.map(|(at, _)| at), reference);
                tx.probe(up.udp, uploaded.is_some(), reference.is_some());
                rx.probe(down.udp, download.is_some(), reference.is_some());
                if let Some(key) = shared.stream_key.get() {
                    if let Some(current) = sample {
                        missed = 0;
                        if let Some(before) = previous.as_ref() {
                            current.measure(
                                before,
                                &mut tx,
                                &mut rx,
                                &shared,
                                down_tcp,
                                current.at.saturating_duration_since(began),
                            );
                        }
                        previous = Some(current);
                    } else {
                        previous = None;
                        tx.gap();
                        rx.gap();
                        missed = missed.saturating_add(1);
                    }
                    let mut slots = shared
                        .secondary
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (i, slot) in slots.iter_mut().enumerate() {
                        if missed >= 3 || slot.as_ref().is_some_and(secondary::Secondary::failed) {
                            tx.secondary_failed(i);
                            rx.secondary_failed(i);
                            slot.take();
                        }
                        let needed = tx
                            .route
                            .tcp()
                            .extra_count()
                            .max(rx.route.tcp().extra_count());
                        if i >= needed || shared.stop.load(Ordering::Relaxed) {
                            slot.take();
                        } else if slot.is_none() {
                            *slot = secondary::Secondary::open(
                                relay,
                                local.ip(),
                                token,
                                *key,
                                i,
                                owner.clone(),
                                shared.clone(),
                            )
                            .ok();
                            if slot.is_none() {
                                tx.secondary_failed(i);
                                rx.secondary_failed(i);
                            }
                        }
                    }
                    let ready = |route: Route| {
                        let tcp = route.tcp();
                        if slots[..tcp.extra_count()]
                            .iter()
                            .all(|s| s.as_ref().is_some_and(secondary::Secondary::ready))
                        {
                            tcp
                        } else {
                            TcpPath::Primary
                        }
                    };
                    shared
                        .tcp_up
                        .store(ready(tx.route) as u8, Ordering::Relaxed);
                    down_tcp = ready(rx.route);
                    shared.tcp_down.store(down_tcp as u8, Ordering::Relaxed);
                }
                shared.up.store(tx.route == Route::Udp, Ordering::Relaxed);
                shared.down.store(rx.route == Route::Udp, Ordering::Relaxed);
                if download.is_some() || rx.route != Route::Udp {
                    let ack = download.map_or_else(Vec::new, |(_, secret)| {
                        let mut ack = secret.to_vec();
                        ack.push(u8::from(rx.route == Route::Udp));
                        ack
                    });
                    let receipt = Message::new(Class::Indication, method::BINDING, id)
                        .with(attr::PATH_PROBE, [])
                        .with(attr::PATH_CHALLENGE, ack);
                    if shared.write(&stream, receipt.encode(None, true)).is_err() {
                        break;
                    }
                }
            }
            shared.up.store(false, Ordering::Relaxed);
            shared.down.store(false, Ordering::Relaxed);
            shared.tcp_up.store(0, Ordering::Relaxed);
            shared.tcp_down.store(0, Ordering::Relaxed);
            *shared
                .secondary
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Default::default();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_delays_favour_udp_and_a_single_late_or_missing_sample_does_not_switch() {
        let tcp = Instant::now();
        let similar = Some(tcp + TOLERANCE);
        let slower = Some(tcp + TOLERANCE + Duration::from_millis(1));
        let mut preference = Preference::default();
        for (udp, expected) in [
            (similar, false),
            (similar, true),
            (None, true),
            (similar, true),
            (slower, true),
            (slower, false),
            (similar, false),
            (similar, true),
        ] {
            preference.observe(udp, Some(tcp));
            assert_eq!(preference.udp, expected);
        }
    }
}
