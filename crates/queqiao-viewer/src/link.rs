//! A session on a thread of its own (the device list's sessions) still signals through the account during the session
//! (an ICE restart after a network change: `queqiao_transport::Restarter`), and the account lives on the list's thread.
//! [`LinkedSignal`] is the session thread's [`Signaling`], through channels; [`SessionLink`] is the list thread's end,
//! served on each pass of its loop: what the session sends goes out through the account (signed there), the other
//! side's restart messages for this session come in (checked there), the server connection's state and address, the
//! relays when asked, and the relay servers the account offers by name (the control center's choice of relay server).

use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use queqiao_account::{Account, AccountEvent, Role as AccountRole};
use queqiao_core::account::{NamedRelay, PathReport};
use queqiao_core::relay_monitor::RelayMonitor;
use queqiao_transport::{Error, IceServers, Signaling};

/// The messages of an ICE restart a viewer receives.
const RESTART_KINDS: [&str; 4] = [
    "restart-request",
    "restart-answer",
    "relay-candidate",
    "direct-candidate",
];

/// What the session thread asks of the list's thread.
enum Request {
    Send(String, String),
    /// The relays, the one named first (the session's relay choice).
    IceServers(Option<String>, Sender<Result<IceServers, String>>),
    Picture(IpAddr, u32, bool),
    Report(PathReport),
}

/// The session thread's signaling during the session.
pub(crate) struct LinkedSignal {
    requests: Sender<Request>,
    inbox: Receiver<(String, String)>,
    held: Vec<(String, String)>,
    online: Arc<AtomicBool>,
    local_ip: Arc<Mutex<IpAddr>>,
    relays: Arc<Mutex<Vec<NamedRelay>>>,
    monitor: Arc<Mutex<RelayMonitor>>,
}

/// The list thread's end of one session's link.
pub(crate) struct SessionLink {
    agent: String,
    session: String,
    requests: Receiver<Request>,
    inbox: Sender<(String, String)>,
    online: Arc<AtomicBool>,
    local_ip: Arc<Mutex<IpAddr>>,
    relays: Arc<Mutex<Vec<NamedRelay>>>,
    monitor: Arc<Mutex<RelayMonitor>>,
}

/// A link for the session `session` with the agent `agent`: the list's end and the session's.
pub(crate) fn pair(agent: &str, session: &str, local_ip: IpAddr) -> (SessionLink, LinkedSignal) {
    let (request_sender, requests) = mpsc::channel();
    let (inbox_sender, inbox) = mpsc::channel();
    let online = Arc::new(AtomicBool::new(true));
    let local_ip = Arc::new(Mutex::new(local_ip));
    let relays = Arc::new(Mutex::new(Vec::new()));
    let monitor = Arc::new(Mutex::new(RelayMonitor::default()));
    (
        SessionLink {
            agent: agent.to_string(),
            session: session.to_string(),
            requests,
            inbox: inbox_sender,
            online: online.clone(),
            local_ip: local_ip.clone(),
            relays: relays.clone(),
            monitor: monitor.clone(),
        },
        LinkedSignal {
            requests: request_sender,
            inbox,
            held: Vec::new(),
            online,
            local_ip,
            relays,
            monitor,
        },
    )
}

/// A session's signaling that goes nowhere (a test that runs sessions on threads without the list's loop).
pub(crate) fn unlinked() -> LinkedSignal {
    pair("", "", IpAddr::V4(Ipv4Addr::UNSPECIFIED)).1
}

impl SessionLink {
    /// On each pass of the list thread's loop: the other side's restart messages for this session in, what the session
    /// sends out, the relays when asked (waits for the server, up to 5 s), the connection's state and address.
    pub(crate) fn serve(&self, account: &mut Account) {
        let mut signal = account.session(&self.agent, AccountRole::Agent, &self.session);
        self.online.store(signal.online(), Ordering::Relaxed);
        if let Some(source) = signal.relay_monitor()
            && let Ok(mut monitor) = self.monitor.lock()
        {
            monitor.follow(&source);
        }
        for kind in RESTART_KINDS {
            while let Some(body) = signal.take(kind) {
                let _ = self.inbox.send((kind.to_string(), body));
            }
        }
        while let Ok(request) = self.requests.try_recv() {
            match request {
                Request::Send(kind, body) => {
                    let _ = signal.send(&kind, &body);
                }
                Request::IceServers(prefer, reply) => {
                    let _ = reply.send(
                        signal
                            .ice_servers(prefer.as_deref())
                            .map_err(|error| error.to_string()),
                    );
                }
                Request::Picture(ip, kbps, bad) => {
                    signal.report_relay_quality(ip, kbps, bad);
                }
                Request::Report(report) => signal.report_path(&report),
            }
        }
        if let Ok(mut ip) = self.local_ip.lock() {
            *ip = account.local_ip();
        }
        if let Ok(mut relays) = self.relays.lock() {
            *relays = account.relays();
        }
    }

    /// A message the list's loop took from the account: this session's restart message, checked and handed on (true),
    /// or not this session's (false).
    pub(crate) fn forward(&self, account: &mut Account, event: &AccountEvent) -> bool {
        let AccountEvent::Signal {
            from,
            from_role,
            session,
            kind,
            body,
            signature,
            ..
        } = event
        else {
            return false;
        };
        if *from != self.agent
            || *session != self.session
            || !RESTART_KINDS.contains(&kind.as_str())
        {
            return false;
        }
        if account
            .check_signal(from, *from_role, session, kind, body, signature)
            .is_ok()
        {
            let _ = self.inbox.send((kind.clone(), body.clone()));
        }
        true
    }
}

impl Signaling for LinkedSignal {
    fn send(&mut self, kind: &str, body: &str) -> Result<(), Error> {
        self.requests
            .send(Request::Send(kind.to_string(), body.to_string()))
            .map_err(|_| Error("the device list is closed".into()))
    }

    fn expect(&mut self, kind: &str) -> Result<String, Error> {
        Err(Error(format!("no {kind} during a session")))
    }

    fn local_ip(&self) -> Result<IpAddr, Error> {
        self.local_ip
            .lock()
            .map(|ip| *ip)
            .map_err(|_| Error("the link is broken".into()))
    }

    fn ice_servers(&mut self, prefer: Option<&str>) -> Result<IceServers, Error> {
        let (reply, answer) = mpsc::channel();
        self.requests
            .send(Request::IceServers(prefer.map(str::to_string), reply))
            .map_err(|_| Error("the device list is closed".into()))?;
        match answer.recv_timeout(Duration::from_secs(6)) {
            Ok(result) => result.map_err(Error),
            Err(_) => Err(Error("no relays from the server in 6 s".into())),
        }
    }

    fn take(&mut self, kind: &str) -> Option<String> {
        while let Ok(message) = self.inbox.try_recv() {
            self.held.push(message);
        }
        let at = self.held.iter().position(|(got, _)| got == kind)?;
        Some(self.held.remove(at).1)
    }

    fn online(&mut self) -> bool {
        self.online.load(Ordering::Relaxed)
    }

    fn report_relay_quality(&mut self, relay: IpAddr, kbps: u32, impaired: bool) -> bool {
        self.requests
            .send(Request::Picture(relay, kbps, impaired))
            .is_ok()
    }

    fn report_path(&mut self, report: &PathReport) {
        let _ = self.requests.send(Request::Report(report.clone()));
    }

    fn relay_monitor(&self) -> Option<RelayMonitor> {
        self.monitor.lock().ok().map(|m| m.clone())
    }

    fn relays(&mut self) -> Vec<NamedRelay> {
        self.relays
            .lock()
            .map(|relays| relays.clone())
            .unwrap_or_default()
    }
}

#[test]
fn linked_sessions_share_readings_but_not_their_live_paths() {
    let account = RelayMonitor::default();
    let (first, left) = pair("one", "first", IpAddr::V4(Ipv4Addr::LOCALHOST));
    let (second, right) = pair("two", "second", IpAddr::V4(Ipv4Addr::LOCALHOST));
    left.relay_monitor().unwrap().set_path(Some(String::new()));
    first.monitor.lock().unwrap().follow(&account);
    second.monitor.lock().unwrap().follow(&account);
    let left = left.relay_monitor().unwrap();
    let right = right.relay_monitor().unwrap();
    right.set_path(Some("beijing".into()));
    account.publish(
        &[NamedRelay {
            name: "beijing".into(),
            address: "a".into(),
            tcp: false,
        }],
        &[],
        &[("a".into(), 24)],
    );
    assert_eq!(left.cached().0, Some(String::new()));
    assert_eq!(right.cached().0.as_deref(), Some("beijing"));
    assert_eq!(left.snapshot().1[0].load, Some(24));
    assert_eq!(account.requested(), (true, false));
    right.refresh();
    assert_eq!(account.requested(), (true, true));
}
