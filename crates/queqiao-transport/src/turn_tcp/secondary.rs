//! A second bounded data stream in the same TURN allocation. Its failure never closes
//! the primary stream. The primary carries all TURN control and owns the permissions and quota.
use super::*;

fn exchange(
    stream: &mut TcpStream,
    request: stun::Message,
    key: Option<&[u8; 16]>,
) -> std::io::Result<stun::Message> {
    stream.write_all(&request.encode(key.map(|v| v.as_slice()), true))?;
    let mut head = [0; 20];
    stream.read_exact(&mut head)?;
    let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
    if size > 512 {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut reply = head.to_vec();
    reply.resize(20 + size, 0);
    stream.read_exact(&mut reply[20..])?;
    if key.is_some_and(|k| !stun::check_integrity(&reply, k)) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    stun::Message::decode(&reply)
        .filter(|m| {
            m.class == stun::Class::Success
                && m.method == stun::method::BINDING
                && m.transaction == request.transaction
        })
        .ok_or_else(|| ErrorKind::InvalidData.into())
}

fn authenticate(
    stream: &mut TcpStream,
    token: [u8; 16],
    key: [u8; 16],
    index: usize,
) -> std::io::Result<()> {
    let request = || -> std::io::Result<stun::Message> {
        let mut id = [0; 12];
        getrandom::fill(&mut id).map_err(std::io::Error::other)?;
        Ok(stun::Message::new(
            stun::Class::Request,
            stun::method::BINDING,
            id,
        ))
    };
    let challenge = exchange(stream, request()?.with(stun::attr::PATH_STREAM, []), None)?;
    let nonce: &[u8; 16] = challenge
        .get(stun::attr::PATH_CHALLENGE)
        .and_then(|v| v.try_into().ok())
        .ok_or(ErrorKind::InvalidData)?;
    let mut binding = token.to_vec();
    binding.push(index as u8);
    let reply = exchange(
        stream,
        request()?
            .with(stun::attr::PATH_STREAM, binding)
            .with(stun::attr::PATH_CHALLENGE, *nonce),
        Some(&key),
    )?;
    if reply.get(stun::attr::PATH_STREAM) != Some(&[]) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[derive(Default)]
struct Life {
    ready: AtomicBool,
    closed: AtomicBool,
    socket: Mutex<Option<Arc<TcpStream>>>,
}

impl Life {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.ready.store(false, Ordering::Release);
        if let Some(s) = self
            .socket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

pub(super) struct Secondary {
    life: Arc<Life>,
    queue: mpsc::SyncSender<(Instant, Vec<u8>)>,
}

impl Drop for Secondary {
    fn drop(&mut self) {
        self.life.close();
    }
}

impl Secondary {
    pub(super) fn ready(&self) -> bool {
        self.life.ready.load(Ordering::Acquire)
    }
    pub(super) fn failed(&self) -> bool {
        self.life.closed.load(Ordering::Acquire)
    }

    pub(super) fn send(&self, frame: &[u8]) -> bool {
        self.ready()
            && self
                .queue
                .try_send((Instant::now(), stun::tcp_frame(frame.to_vec())))
                .is_ok()
    }

    pub(super) fn open(
        relay: SocketAddr,
        source: IpAddr,
        token: [u8; 16],
        key: [u8; 16],
        index: usize,
        owner: Arc<UdpSocket>,
        shared: Arc<Shared>,
    ) -> std::io::Result<Self> {
        let (queue, rx) = mpsc::sync_channel::<(Instant, Vec<u8>)>(32);
        let life = Arc::new(Life::default());
        let worker = life.clone();
        std::thread::Builder::new()
            .name("queqiao-turn-extra".into())
            .spawn(move || {
                let run = || -> std::io::Result<()> {
                    let mut stream =
                        crate::interfaces::connect_stream(source, relay, CONNECT_TIMEOUT, true)?;
                    stream.set_nodelay(true)?;
                    stream.set_read_timeout(Some(CONNECT_TIMEOUT))?;
                    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
                    authenticate(&mut stream, token, key, index)?;
                    stream.set_read_timeout(None)?;
                    let stream = Arc::new(stream);
                    {
                        let mut held = worker
                            .socket
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if worker.closed.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        *held = Some(stream.clone());
                        worker.ready.store(true, Ordering::Release);
                    }
                    let reader = stream.clone();
                    let reading = worker.clone();
                    let stats = shared.clone();
                    std::thread::Builder::new()
                        .name("queqiao-turn-extra-in".into())
                        .spawn(move || {
                            let mut frames = TcpFrames::default();
                            let mut buf = [0; 16384];
                            'read: loop {
                                match (&*reader).read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => frames.push(&buf[..n]),
                                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                                    Err(_) => break,
                                }
                                loop {
                                    match frames.next_frame() {
                                        Ok(Some(frame))
                                            if stun::parse_channel_data(&frame).is_some() =>
                                        {
                                            stats.record_received(&frame);
                                            let _ = owner.send(&frame);
                                        }
                                        Ok(None) => break,
                                        _ => break 'read,
                                    }
                                }
                            }
                            reading.close();
                        })?;
                    while !worker.closed.load(Ordering::Acquire) {
                        match rx.recv_timeout(STOP_CHECK) {
                            Ok((at, frame)) => {
                                if at.elapsed() > Duration::from_millis(250) {
                                    shared.blocked.store(true, Ordering::Relaxed);
                                    continue;
                                }
                                (&*stream).write_all(&frame)?;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                        }
                    }
                    Ok(())
                };
                let _ = run();
                worker.close();
            })?;
        Ok(Self { life, queue })
    }
}
