//! Independent UDP upload and download on an authenticated TCP allocation. Confirmation of a
//! download requires a fresh secret delivered only to the UDP tuple and returned on the owning TCP
//! connection. Media never goes to an address merely because a client named it.
use super::*;
use queqiao_core::relay_path::{TcpPath, Traffic};

const MIN_INTERVAL: Duration = Duration::from_millis(400);
const FRESH: Duration = Duration::from_secs(4);

#[derive(Default)]
pub(super) struct Paths {
    receipt: Option<Instant>,
    challenge: Option<Challenge>,
    verified: Option<(SocketAddr, Instant)>,
    use_udp: bool,
    streams: bool,
    secondary: [Option<Sink>; 3],
    download: TcpPath,
    sequence: u64,
    traffic: Traffic,
    last_attach: [Option<Instant>; 3],
}

struct Challenge {
    address: SocketAddr,
    transaction: [u8; 12],
    secret: [u8; 16],
    sent: Instant,
    confirmed: bool,
}

impl Paths {
    pub(super) fn new(streams: bool) -> Self {
        Self {
            streams,
            ..Self::default()
        }
    }

    pub(super) fn received(&mut self, len: usize) {
        if self.streams {
            self.traffic.upload = self.traffic.upload.wrapping_add(len as u64);
        }
    }

    pub(super) fn forget_address(&mut self) {
        self.verified = None;
        self.challenge = None;
        self.use_udp = false;
    }
}

impl Allocation {
    pub(super) fn delivery(
        &mut self,
        tcp_address: SocketAddr,
        now: Instant,
        channel_bytes: Option<usize>,
    ) -> (Sink, SocketAddr) {
        if let (Some(paths), Some(len)) = (&mut self.directions, channel_bytes)
            && paths.streams
        {
            paths.traffic.download = paths.traffic.download.wrapping_add(len as u64);
            paths.sequence = paths.sequence.wrapping_add(1);
            let sink = paths
                .download
                .extra_index(paths.sequence)
                .and_then(|i| paths.secondary[i].as_ref())
                .unwrap_or(&self.sink);
            if !paths.use_udp
                && let Sink::Tcp(queue, _) = sink
                && queue.max_capacity() - queue.capacity() >= 8
            {
                paths.traffic.queued = paths.traffic.queued.wrapping_add(1);
            }
        }
        if let Sink::Tcp(_, udp) = &self.sink
            && let Some(paths) = &self.directions
            && paths.use_udp
            && let Some((address, at)) = paths.verified
            && now.saturating_duration_since(at) < FRESH
        {
            (Sink::Udp(udp.clone()), address)
        } else if let Some(paths) = &self.directions
            && channel_bytes.is_some()
            && let Some(index) = paths.download.extra_index(paths.sequence)
            && let Some(sink @ Sink::Tcp(queue, _)) = &paths.secondary[index]
            && queue.capacity() > 0
        {
            (sink.clone(), tcp_address)
        } else {
            (self.sink.clone(), tcp_address)
        }
    }
}

/// Bind one additional TCP connection to its owner's live, authenticated allocation.
pub(super) fn attach(
    table: &mut Table,
    client: Client,
    sink: &Sink,
    request: &Message,
    frame: &[u8],
) -> Option<((Client, usize), Vec<u8>)> {
    if table.allocations.contains_key(&client)
        || request.class != Class::Request
        || request.method != method::BINDING
    {
        return None;
    }
    let (index, token) = request.get(attr::PATH_STREAM)?.split_last()?;
    let index = usize::from(*index);
    let token: &[u8; 16] = token.try_into().ok()?;
    let owner = *table.up_tokens.get(token)?;
    let allocation = table.allocations.get_mut(&owner)?;
    let paths = allocation.directions.as_mut()?;
    let now = Instant::now();
    if !paths.streams
        || owner.address.ip() != client.address.ip()
        || paths.secondary.get(index)?.is_some()
        || allocation.expires <= now
        || paths.last_attach[index].is_some_and(|t| now - t < Duration::from_secs(2))
        || !stun::check_integrity(frame, &allocation.key)
    {
        return None;
    }
    paths.last_attach[index] = Some(now);
    paths.secondary[index] = Some(sink.clone());
    let reply = request
        .reply(Class::Success)
        .with(attr::PATH_STREAM, [])
        .encode(Some(&allocation.key), true);
    Some(((owner, index), reply))
}

pub(super) fn owns_secondary(table: &Table, (owner, index): (Client, usize), sink: &Sink) -> bool {
    let Some(paths) = table
        .allocations
        .get(&owner)
        .and_then(|a| a.directions.as_ref())
    else {
        return false;
    };
    matches!((&paths.secondary[index], sink), (Some(Sink::Tcp(a, _)), Sink::Tcp(b, _)) if a.same_channel(b))
}

pub(super) fn detach(table: &mut Table, owner: (Client, usize), sink: &Sink) {
    if owns_secondary(table, owner, sink)
        && let Some(paths) = table
            .allocations
            .get_mut(&owner.0)
            .and_then(|a| a.directions.as_mut())
    {
        paths.secondary[owner.1] = None;
        if paths.download.extra_count() > owner.1 {
            paths.download = TcpPath::Primary;
        }
    }
}

pub(super) fn probe(
    table: &mut Table,
    client: Client,
    message: &Message,
    now: Instant,
) -> Option<Action> {
    if !client.tcp {
        if message.class != Class::Request {
            return None;
        }
        let token: &[u8; 16] = message.get(attr::UP_TOKEN)?.try_into().ok()?;
        let owner = *table.up_tokens.get(token)?;
        let paths = table.allocations.get_mut(&owner)?.directions.as_mut()?;
        if paths.receipt.is_some_and(|last| now - last < MIN_INTERVAL) {
            return None;
        }
        paths.receipt = Some(now);
        if !table.bind_up(token, client.address) {
            return None;
        }
        let Sink::Tcp(queue, _) = &table.allocations.get(&owner)?.sink else {
            return None;
        };
        let receipt = message
            .reply(Class::Success)
            .with(attr::PATH_RECEIPT, [])
            .encode(None, true);
        let _ = queue.try_send((None, stun::tcp_frame(receipt)));
        return None;
    }
    let allocation = table.allocations.get_mut(&client)?;
    let Sink::Tcp(queue, udp) = &allocation.sink else {
        return None;
    };
    let paths = allocation.directions.as_mut()?;
    match message.class {
        Class::Indication => {
            let challenge = paths.challenge.as_mut()?;
            let ack = message.get(attr::PATH_CHALLENGE)?;
            // The owning TCP connection can immediately request TCP delivery when its UDP
            // challenge is lost. Enabling UDP still needs a fresh proof from that address.
            if ack.is_empty() && challenge.transaction == message.transaction {
                paths.use_udp = false;
                challenge.confirmed = true;
                return None;
            }
            if !challenge.confirmed
                && now - challenge.sent < FRESH
                && challenge.transaction == message.transaction
                && ack.len() == 17
                && ack[..16] == challenge.secret
            {
                paths.verified = Some((challenge.address, now));
                paths.use_udp = ack[16] == 1;
                challenge.confirmed = true;
            }
            None
        }
        Class::Request => {
            if paths
                .challenge
                .as_ref()
                .is_some_and(|last| now - last.sent < MIN_INTERVAL)
            {
                return None;
            }
            // When no upload reaches us, try the TCP peer's own tuple. The client binds UDP on
            // the same port. NATs that don't preserve it continue on TCP until a tuple is learned.
            let address = allocation.up.unwrap_or(client.address);
            let mut secret = [0; 16];
            getrandom::fill(&mut secret).ok()?;
            let mut challenge = message
                .reply(Class::Success)
                .with(attr::PATH_CHALLENGE, secret);
            // Use media-sized samples only after return routability for this tuple was proven.
            if paths
                .verified
                .is_some_and(|(verified, at)| verified == address && now - at < FRESH)
            {
                challenge = challenge.with(attr::PADDING, [0; 960]);
            }
            let mut reference = message
                .reply(Class::Success)
                .with(attr::PATH_PROBE, [])
                .with(attr::PADDING, [0; 960]);
            if paths.streams {
                paths.download = TcpPath::decode(message.get(attr::PATH_STREAM));
                reference = reference.with(attr::PATH_TRAFFIC, paths.traffic.encode());
            }
            let _ = queue.try_send((None, stun::tcp_frame(reference.encode(None, true))));
            paths.challenge = Some(Challenge {
                address,
                transaction: message.transaction,
                secret,
                sent: now,
                confirmed: false,
            });
            Some(Action::Relay(
                udp.clone(),
                address,
                challenge.encode(None, true),
            ))
        }
        _ => None,
    }
}
