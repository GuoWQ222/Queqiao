//! A session kept through a network change (Wi-Fi to a phone's mobile data, a new address, a lost uplink): ICE starts
//! again inside the session (the DTLS session goes on, so nothing is set up again).
//!
//! - The side whose network changed ([`PeerEvent::NetworkChanged`]) waits for its server connection (made again by the
//!   account in the background), gathers on the new network ([`Peer::regather`]: new sockets, relay allocation, NAT
//!   classification) and, the agent, asks the viewer to start again ("restart-request").
//! - The viewer always makes the restart offer ([`Peer::restart_offer`], "restart-offer"), so the two sides never offer
//!   at once; the agent answers ("restart-answer"). The viewer also starts one when ICE has been without the other side
//!   for `QUIET` with no request (the other side's network changed and its request has not come, or a relay stopped).
//! - A restart that brought nothing back in `ANSWER_WAIT` + `ICE_WAIT` is tried again, gathering again first; the
//!   network thread ends the session after [`crate::RESTART_LIMIT`] without the other side.
//! - The selected path went quiet while ICE still counts it alive ([`PeerEvent::Stalled`], after
//!   [`crate::STALL_AFTER`]: a direct path that died, which ICE gives up only after about 20 s): the viewer starts a
//!   restart at once, the agent asks for one ("restart-request" with the body "stalled", which a viewer already
//!   restarting leaves out). The restart checks every pair afresh, and the first that works (a relay) carries on.
//!
//! - The server connection moved to another network (the account follows this PC's best one: Wi-Fi or a cable before
//!   mobile data, or makes the connection again on the network left when its own went away): its address is not the
//!   one this side gathered on, so it gathers there again and restarts as after a network change. The new network's
//!   candidates come first (str0m ranks a side's candidates by the order they are added), so ICE takes its pairs when
//!   they work and keeps the others as the way back (the user, 2026-11-27: "Do as you suggest").
//! - The viewer's relay switch or choice of relay server changed during the session (its control center, the user
//!   2026-11-29): it gathers again as that says and restarts as after a network change, once a restart under way is
//!   over ([`Restarter::gather_again`]). The agent follows: the offer comes after a "restart-relay" naming the
//!   viewer's relay (its IP address) when the viewer chose one, or "auto" when it went back to the automatic choice,
//!   and the agent gathers again with that relay first (or in the server's order) before it answers. Found
//!   2026-12-01: a person in Nanjing chose the Hong Kong relay for a PC in Hong Kong and nothing changed (the agent
//!   kept its relay in Beijing, and the path through it stayed); a switch to a relay reached over TCP, which relays
//!   only between its own allocations, froze the session. A restart for another reason names the viewer's relay only
//!   when it is reached over TCP.
//! - At a session's start the agent may have no address on the viewer's chosen relay (it asked the server for its
//!   relays before the viewer's choice got there). Over TCP the session cannot go through that relay otherwise: a
//!   restart at once, as for a changed choice. Over UDP the agent sends to the viewer's address on it all the same, so
//!   the viewer waits for the connection (found 2026-12-03: a restart during the DTLS handshake lost the agent's last
//!   flight when the viewer gathered again, and the session never connected) and restarts only when the path goes
//!   through another relay, or when nothing connected in [`START_WAIT`]. It keeps its own addresses for that restart
//!   (its relay is the chosen one): only the agent gathers again, with the relay first.
//! - Never on an address that is gone: gathering waits until the server connection is on one of this PC's addresses
//!   (the test laptop's mobile data switched off, 2026-11-27: each attempt gathered on the vanished address, through a
//!   server connection that was dead but not yet noticed, until the session ended after 40 s).
//!
//! The session loops hand it the events it uses ([`Restarter::on_event`]) and call [`Restarter::step`] on each pass.

use std::net::IpAddr;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::peer::{PathVia, Peer, PeerEvent, Role};
use crate::signal::Signaling;

/// How long the viewer waits, ICE without the other side and no request from it, before it starts again by itself.
const QUIET: Duration = Duration::from_secs(3);
/// How long the viewer waits for the answer to its restart offer.
const ANSWER_WAIT: Duration = Duration::from_secs(8);
/// How long it waits for ICE to have the other side again once the answer is in.
const ICE_WAIT: Duration = Duration::from_secs(10);
/// How long gathering on the new network may take before it is tried again (it failed: no route yet, say).
const GATHER_WAIT: Duration = Duration::from_secs(10);
/// How long the viewer waits at a session's start for the connection before it asks the agent onto its chosen relay
/// (UDP) anyway.
const START_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    /// Gathering on the new network (then the agent asks, the viewer offers).
    Gathering(Instant),
    /// The viewer asked for its offer (it comes as `RestartSdp`).
    Offering,
    /// The viewer sent its offer then.
    AwaitAnswer(Instant),
    /// The answer is in: ICE checks the new pairs.
    AwaitIce(Instant),
}

/// One session's ICE restarts.
pub struct Restarter {
    role: Role,
    stage: Stage,
    /// This side's network changed and it has not gathered on the new one yet.
    changed: bool,
    /// ICE is without the other side since then.
    disconnected_since: Option<Instant>,
    /// The agent: a restart offer that came while it was gathering (answered once it is done).
    waiting_offer: Option<String>,
    /// The viewer: the agent asked for a restart (its network changed) and none has started since.
    requested: bool,
    /// The selected path went quiet (this side saw it, or the agent said so): a restart if none is under way.
    stalled: bool,
    /// The server connection was up at the last pass (it is made again in the background when lost).
    online: bool,
    /// The server connection's address this side last gathered on (the session's start, then each gathering).
    gathered_on: Option<std::net::IpAddr>,
    /// Gathering waits: the server connection's address is gone (said once).
    waiting_said: bool,
    /// The relay choice changed while a restart was under way: gathering again once it is over.
    again: bool,
    /// The agent: the viewer's relay reached over TCP ("restart-relay"), to ask for first at the next gathering; and
    /// that the viewer's offer is on its way (no restart is asked for after that gathering).
    follow: Option<String>,
    offer_coming: bool,
    /// The viewer: the coming restart is for a change of the relay choice (the agent is told to follow).
    choice_changed: bool,
    quality_check: Option<std::net::IpAddr>,
    last_quality_check: Option<Instant>,
    quality_pending: Option<(IpAddr, Receiver<crate::IceServers>)>,
    // Tell the agent which relay the viewer actually allocated after an automatic switch.
    quality_follow: bool,
    /// The viewer: whether the agent's relays were checked against this side's at the session's start, and when the
    /// check began to wait for the connection.
    start_checked: bool,
    start_at: Option<Instant>,
    /// How many restarts brought the other side back.
    pub restarts: u32,
}

impl Restarter {
    pub fn new(role: Role) -> Restarter {
        Restarter {
            role,
            stage: Stage::Idle,
            changed: false,
            disconnected_since: None,
            waiting_offer: None,
            requested: false,
            stalled: false,
            online: true,
            gathered_on: None,
            waiting_said: false,
            again: false,
            follow: None,
            offer_coming: false,
            choice_changed: false,
            quality_check: None,
            last_quality_check: None,
            quality_pending: None,
            quality_follow: false,
            start_checked: false,
            start_at: None,
            restarts: 0,
        }
    }

    /// Whether a restart is under way or wanted (the session window can say "reconnecting").
    pub fn busy(&self) -> bool {
        self.stage != Stage::Idle || self.changed || self.disconnected_since.is_some()
    }

    /// One of the peer's events: true when it was one of the restart's (`NetworkChanged`, `Disconnected`,
    /// `Reconnected`, `Regathered`, `RestartSdp`), which the session loop then leaves to it.
    pub fn on_event(
        &mut self,
        event: &PeerEvent,
        peer: &Peer,
        signal: &mut dyn Signaling,
        lines: &mut Vec<String>,
    ) -> bool {
        match event {
            PeerEvent::NetworkChanged => {
                self.changed = true;
                lines.push(
                    "network changed: gathering again once the server connection is back".into(),
                );
            }
            PeerEvent::Disconnected => {
                self.disconnected_since.get_or_insert_with(Instant::now);
            }
            PeerEvent::Reconnected => {
                if let Some(since) = self.disconnected_since.take() {
                    lines.push(format!(
                        "the other side is back after {} ms",
                        since.elapsed().as_millis()
                    ));
                }
                // Only once the answer is in: ICE says "connected" for a moment as the offer is made, before the other
                // side has answered (measured 2026-11-27: 22 ms after the offer, the answer then dropped).
                if let Stage::AwaitIce(_) = self.stage {
                    self.restarts += 1;
                    self.stage = Stage::Idle;
                }
            }
            PeerEvent::Regathered => {
                self.changed = false;
                match self.role {
                    Role::Viewer => {
                        peer.restart_offer();
                        self.stage = Stage::Offering;
                    }
                    Role::Agent => {
                        self.stage = Stage::Idle;
                        // The viewer's relay over TCP came while this gathering was under way: again, with it first.
                        if self.follow.is_some() {
                            self.changed = true;
                            return true;
                        }
                        match self.waiting_offer.take() {
                            Some(offer) => {
                                self.offer_coming = false;
                                peer.accept_restart(offer);
                            }
                            // Gathered with the viewer's relay: its offer comes after the "restart-relay".
                            None if self.offer_coming => {}
                            None => {
                                let _ = signal.send("restart-request", "");
                                lines.push("restart asked of the viewer".into());
                            }
                        }
                    }
                }
            }
            PeerEvent::Stalled => match self.role {
                Role::Viewer => self.stalled = true,
                Role::Agent => {
                    // The viewer offers; asked unless a restart is under way here already.
                    if self.stage == Stage::Idle && !self.changed {
                        let _ = signal.send("restart-request", "stalled");
                        lines.push(
                            "the path carries nothing from the viewer: restart asked of it".into(),
                        );
                    }
                }
            },
            PeerEvent::RestartSdp(sdp) => match self.role {
                Role::Viewer => {
                    // The agent follows a relay chosen here (and one reached over TCP, which relays only between its
                    // own allocations), or goes back to the automatic choice with this side.
                    let follow = match (peer.tcp_relay(), self.choice_changed) {
                        (Some(relay), _) => Some(relay.to_string()),
                        (None, true) if self.quality_follow => {
                            peer.relay_ip().map(|ip| ip.to_string())
                        }
                        (None, true) => Some(
                            peer.relay_wanted()
                                .and(peer.relay_ip())
                                .map_or_else(|| "auto".to_string(), |relay| relay.to_string()),
                        ),
                        (None, false) => None,
                    };
                    self.quality_follow = false;
                    self.choice_changed = false;
                    if let Some(relay) = follow {
                        let _ = signal.send("restart-relay", &relay);
                        lines.push(if relay == "auto" {
                            "the agent asked to go back to the automatic relay too".into()
                        } else {
                            format!("the agent asked to gather with the relay {relay} too")
                        });
                    }
                    let _ = signal.send("restart-offer", sdp);
                    self.stage = Stage::AwaitAnswer(Instant::now());
                }
                Role::Agent => {
                    let _ = signal.send("restart-answer", sdp);
                }
            },
            _ => return false,
        }
        true
    }

    /// The sender saw sustained loss or queuing. Recheck the named path once on the next pass.
    pub fn check_relay(&mut self, current: std::net::IpAddr) {
        self.quality_check = Some(current);
    }

    /// The viewer's relay choice changed ([`Peer::set_relay_choice`]): gathers again with it and starts ICE again, as
    /// after a network change; after a restart under way, which gathered with the choice before.
    pub fn gather_again(&mut self, lines: &mut Vec<String>) {
        self.quality_check = None;
        self.quality_follow = false;
        self.quality_pending = None;
        self.last_quality_check = Some(Instant::now());
        self.follow = None;
        self.choice_changed = true;
        if self.stage == Stage::Idle {
            self.changed = true;
            lines.push("the relay choice changed: gathering again with it".into());
        } else {
            self.again = true;
            lines.push(
                "the relay choice changed: gathering again with it once the restart under way is over".into(),
            );
        }
    }

    /// The viewer: the agent asked onto this side's relay, which it has no address on: a restart whose offer comes
    /// after a "restart-relay" naming it. This side keeps its addresses (its relay is the right one), so the path it
    /// has goes on until the agent gathers again. A restart under way or a gathering to come names it in its offer.
    fn follow_relay(&mut self, peer: &Peer) {
        self.choice_changed = true;
        if self.stage == Stage::Idle && !self.changed {
            peer.restart_offer();
            self.stage = Stage::Offering;
        }
    }

    /// One pass of the session loop: gathers once the server connection is back, starts and follows a restart.
    pub fn step(&mut self, peer: &Peer, signal: &mut dyn Signaling, lines: &mut Vec<String>) {
        let now = Instant::now();
        // The viewer, at the start: the agent has no address on the relay this side chose (or reaches over TCP,
        // which relays only between its own allocations): it asked for its relays before this side's choice reached
        // the server. Over TCP a restart at once; over UDP once the connection shows which way it goes (module
        // notes), the agent following ("restart-relay").
        if self.role == Role::Viewer && !self.start_checked {
            let since = *self.start_at.get_or_insert(now);
            let tcp = peer.tcp_relay();
            let mine = tcp.or_else(|| peer.relay_wanted().and(peer.relay_ip()));
            match mine {
                Some(relay) if peer.relay_given() && !peer.remote_relays().contains(&relay) => {
                    let said = format!("the agent has no address on the relay {relay}");
                    match (tcp, peer.path_via()) {
                        (Some(_), _) => {
                            self.start_checked = true;
                            lines.push(format!("{said}: it is asked to gather with it"));
                            self.gather_again(lines);
                        }
                        (None, Some(PathVia::Relay(through))) if through == relay => {
                            self.start_checked = true;
                            lines.push(format!("{said}, but the path goes through it: no restart"));
                        }
                        (None, Some(PathVia::Direct)) => {
                            self.start_checked = true;
                            lines.push(format!("{said}, but the path is direct: no restart"));
                        }
                        (None, Some(PathVia::Relay(through))) => {
                            self.start_checked = true;
                            lines.push(format!(
                                "{said} (the path goes through {through}): it is asked to gather with it"
                            ));
                            self.follow_relay(peer);
                        }
                        (None, None) if now >= since + START_WAIT => {
                            self.start_checked = true;
                            lines.push(format!(
                                "{said} and nothing connected in {} s: it is asked to gather with it",
                                START_WAIT.as_secs()
                            ));
                            self.follow_relay(peer);
                        }
                        (None, None) => {}
                    }
                }
                _ => self.start_checked = true,
            }
        }
        if self.again && self.stage == Stage::Idle {
            self.again = false;
            self.changed = true;
        }
        // Gathering on the new network needs the server connection (its address, the relays' credentials).
        if let Stage::Gathering(began) = self.stage
            && now >= began + GATHER_WAIT
        {
            lines.push("gathering again brought nothing: again".into());
            self.stage = Stage::Idle;
        }
        let online = signal.online();
        if online != self.online {
            self.online = online;
            lines.push(if online {
                "the server connection is back".into()
            } else {
                "the server connection is lost: it is being made again".into()
            });
        }
        // The server connection moved to another network: this side gathers there (module notes).
        if online && let Ok(ip) = signal.local_ip() {
            match self.gathered_on {
                None => self.gathered_on = Some(ip),
                Some(before) if before != ip && self.stage == Stage::Idle && !self.changed => {
                    self.changed = true;
                    lines.push(format!(
                        "the server connection moved to another network ({before} -> {ip}): gathering again there"
                    ));
                }
                _ => {}
            }
        }
        if let Some(current) = self.quality_check.take()
            && self.role == Role::Viewer
            && online
            && !self.busy()
            && peer.path_via() == Some(PathVia::Relay(current))
            && peer.relay_wanted().is_none()
            && self
                .last_quality_check
                .is_none_or(|last| now - last >= Duration::from_secs(60))
        {
            self.last_quality_check = Some(now);
            let (reply, response) = mpsc::channel();
            signal.ask_better_relay(current, reply);
            self.quality_pending = Some((current, response));
        }
        if let Some((current, servers)) = self.take_quality_reply(now)
            && let Some(next) = servers.turn.as_ref().map(|turn| turn.address.ip())
            && next != current
            && online
            && !self.busy()
            && peer.relay_wanted().is_none()
            && peer.path_via() == Some(PathVia::Relay(current))
            && let Ok(ip) = signal.local_ip()
            && this_pc_has(ip)
        {
            peer.regather(ip, servers);
            self.quality_follow = true;
            self.choice_changed = true;
            self.stage = Stage::Gathering(now);
            lines.push(format!("automatic relay: {current} is constrained; trying {next} after recent healthy video"));
        }
        let gathering = matches!(self.stage, Stage::Gathering(_));
        if self.changed && !gathering && online {
            let local_ip = signal.local_ip();
            if let Ok(ip) = &local_ip
                && !this_pc_has(*ip)
            {
                if !self.waiting_said {
                    self.waiting_said = true;
                    lines.push(format!(
                        "gathering again waits: {ip} is no longer this PC's (the server connection is made again)"
                    ));
                }
                return;
            }
            // The relay credentials come from the server (the chosen relay first); the session loop waits for them.
            let asked = Instant::now();
            // The agent following the viewer asks for its relay first ("": the server's order).
            // Back to the automatic choice: said outright, so that the server forgets the relay chosen before
            // (queqiao_core::account::AUTOMATIC_RELAY).
            let wanted = match self.follow.take() {
                Some(relay) if !relay.is_empty() => Some(relay),
                Some(_) => Some(queqiao_core::account::AUTOMATIC_RELAY.to_string()),
                None => peer.relay_to_ask(),
            };
            let servers = signal.ice_servers(wanted.as_deref());
            if asked.elapsed() > Duration::from_millis(100) {
                lines.push(format!(
                    "the relay credentials took {} ms (the session loop waited)",
                    asked.elapsed().as_millis()
                ));
            }
            match (local_ip, servers) {
                (Ok(ip), Ok(servers)) => {
                    self.waiting_said = false;
                    self.gathered_on = Some(ip);
                    peer.regather(ip, servers);
                    self.stage = Stage::Gathering(now);
                }
                (Err(error), _) | (_, Err(error)) => {
                    lines.push(format!("gathering again waits: {error}"));
                }
            }
        }
        match self.role {
            Role::Agent => {
                // The viewer chose a relay (or went back to the automatic choice): gather again so (the offer waits
                // for that).
                if let Some(relay) = signal.take("restart-relay")
                    && (relay == "auto" || relay.parse::<std::net::IpAddr>().is_ok())
                {
                    if relay == "auto" {
                        lines.push(
                            "the viewer went back to the automatic relay: gathering again".into(),
                        );
                        self.follow = Some(String::new());
                    } else {
                        lines.push(format!(
                            "the viewer's relay {relay}: gathering again with it first"
                        ));
                        self.follow = Some(relay);
                    }
                    self.offer_coming = true;
                    self.changed = true;
                }
                if let Some(offer) = signal.take("restart-offer") {
                    if self.changed || matches!(self.stage, Stage::Gathering(_)) {
                        self.waiting_offer = Some(offer);
                    } else {
                        self.offer_coming = false;
                        peer.accept_restart(offer);
                    }
                }
            }
            Role::Viewer => {
                // Every restart message for the viewer is taken on each pass (one left would hold up the queue it
                // waits in): a request is kept until a restart can start, an answer that is not awaited is left out.
                while let Some(body) = signal.take("restart-request") {
                    // "stalled": the agent's path went quiet (a restart under way already covers it); otherwise its
                    // network changed (it gathered anew: a restart even after one under way).
                    if body == "stalled" {
                        self.stalled = true;
                    } else {
                        self.requested = true;
                    }
                }
                // A restart under way covers a quiet path (it checks every pair afresh).
                if self.stage != Stage::Idle {
                    self.stalled = false;
                }
                let answer = signal.take("restart-answer");
                let quiet = self
                    .disconnected_since
                    .is_some_and(|since| now >= since + QUIET);
                match self.stage {
                    // A request during the ICE checks of a restart: the other side gathered again since its answer.
                    Stage::Idle | Stage::AwaitIce(_)
                        if !self.changed
                            && (self.requested
                                || (self.stage == Stage::Idle && (quiet || self.stalled))) =>
                    {
                        lines.push(if self.requested {
                            "the other side's network changed: restarting ICE".into()
                        } else if self.stalled {
                            "the path carries nothing: restarting ICE".into()
                        } else {
                            "the other side is gone: restarting ICE".into()
                        });
                        self.requested = false;
                        self.stalled = false;
                        peer.restart_offer();
                        self.stage = Stage::Offering;
                    }
                    Stage::AwaitAnswer(sent) => {
                        if let Some(answer) = answer {
                            peer.restart_answer(answer);
                            self.stage = Stage::AwaitIce(now);
                        } else if now >= sent + ANSWER_WAIT {
                            lines.push("no answer to the restart offer: again".into());
                            self.retry();
                        }
                        return;
                    }
                    Stage::AwaitIce(answered) if now >= answered + ICE_WAIT => {
                        if self.disconnected_since.is_some() {
                            lines.push(
                                "the restart did not bring the other side back: again".into(),
                            );
                            self.retry();
                        } else {
                            self.stage = Stage::Idle;
                        }
                    }
                    _ => {}
                }
                if answer.is_some() {
                    lines.push("a restart answer to no offer of this side's: left out".into());
                }
            }
        }
    }

    fn take_quality_reply(&mut self, now: Instant) -> Option<(IpAddr, crate::IceServers)> {
        let (current, response) = self.quality_pending.take()?;
        if now.duration_since(self.last_quality_check?) >= Duration::from_secs(5) {
            return None;
        }
        match response.try_recv() {
            Ok(servers) => Some((current, servers)),
            Err(TryRecvError::Empty) => {
                self.quality_pending = Some((current, response));
                None
            }
            Err(TryRecvError::Disconnected) => None,
        }
    }

    /// Again from the start, gathering first this time (the relay allocation, say, may be gone).
    fn retry(&mut self) {
        self.stage = Stage::Idle;
        self.changed = true;
    }
}

/// Whether `ip` is still one of this PC's addresses (a socket can be bound to it). The unspecified address and other
/// addresses no socket is bound to (a test's loopback) count as this PC's.
fn this_pc_has(ip: std::net::IpAddr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() {
        return true;
    }
    std::net::UdpSocket::bind((ip, 0)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fresh_reply_to_the_pending_automatic_check_is_used() {
        let start = Instant::now();
        let current = "192.0.2.1".parse().unwrap();
        let mut restarter = Restarter::new(Role::Viewer);
        let ask = |r: &mut Restarter| {
            let (tx, rx) = mpsc::channel();
            r.last_quality_check = Some(start);
            r.quality_pending = Some((current, rx));
            tx
        };
        let tx = ask(&mut restarter);
        assert!(restarter.take_quality_reply(start).is_none());
        tx.send(crate::IceServers::default()).unwrap();
        assert_eq!(restarter.take_quality_reply(start).unwrap().0, current);
        let tx = ask(&mut restarter);
        tx.send(crate::IceServers::default()).unwrap();
        assert!(
            restarter
                .take_quality_reply(start + Duration::from_secs(5))
                .is_none()
        );
        let tx = ask(&mut restarter);
        restarter.gather_again(&mut Vec::new());
        assert!(tx.send(crate::IceServers::default()).is_err());
    }

    /// Gathering waits only for an address that is gone: a documentation address (192.0.2.1, never a PC's) is not this
    /// PC's; the loopback and the unspecified address (tests, a connection as the routes say) count as its own.
    #[test]
    fn an_address_that_is_gone_is_not_gathered_on() {
        assert!(!this_pc_has("192.0.2.1".parse().unwrap()));
        assert!(this_pc_has("127.0.0.1".parse().unwrap()));
        assert!(this_pc_has("0.0.0.0".parse().unwrap()));
    }
}
