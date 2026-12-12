//! Two real WebRTC sessions. Route their outputs in memory only. Direct v4 is
//! filtered until the viewer has checked the agent's real peer-facing mapping.
use super::*;
use crate::direct::Direct;

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

#[test]
fn late_public_mapping_replaces_the_selected_relay() {
    verify(false, false);
}

#[test]
fn ipv6_checks_do_not_wait_for_failed_ipv4() {
    verify(true, false);
}

#[test]
fn multi_exit_peers_retain_the_relay_when_the_checklist_is_large() {
    verify(false, true);
}

fn verify(v6: bool, crowded: bool) {
    str0m::crypto::from_feature_flags().install_process_default();
    let start = Instant::now();
    let mut rtc = [0, 1].map(|_| {
        RtcConfig::new()
            .set_stats_interval(Some(Duration::from_millis(100)))
            .build(start)
    });
    let hosts = [addr("10.0.0.1:41001"), addr("10.1.0.1:42002")];
    let public = [addr("9.9.0.1:41001"), addr("7.7.0.1:42002")];
    let initial = [public[0], addr("6.6.0.1:42002")];
    let v6addr = [addr("[2001:db8:1::1]:41001"), addr("[2001:db8:2::1]:42002")];
    let relays = [addr("192.0.2.1:45001"), addr("192.0.2.1:45002")];
    let candidates = [0, 1].map(|i| {
        let mut cs = vec![
            Candidate::host(hosts[i], "udp").unwrap(),
            Candidate::server_reflexive(initial[i], hosts[i], "udp").unwrap(),
            Candidate::relayed(relays[i], hosts[i], "udp").unwrap(),
        ];
        if v6 {
            cs.push(Candidate::host(v6addr[i], "udp").unwrap());
        }
        if crowded {
            for index in 1..=4 {
                let mut base = hosts[i];
                base.set_port(base.port() + index);
                cs.push(Candidate::host(base, "udp").unwrap());
                for last in 1..=4 {
                    let mapped = SocketAddr::from(([198, 51, 100, last], base.port()));
                    cs.push(Candidate::server_reflexive(mapped, base, "udp").unwrap());
                }
            }
        }
        configure_checklist(&mut rtc[i], &cs);
        for c in &cs {
            rtc[i].add_local_candidate(c.clone());
        }
        cs
    });
    let mut api = rtc[0].sdp_api();
    api.add_channel("control".into());
    let (offer, pending) = api.apply().unwrap();
    let offer = offered(&offer.to_sdp_string(), false);
    let (right, first_offer) = Direct::prepare(false, &offer, &candidates[1], start);
    let answer = rtc[1]
        .sdp_api()
        .accept_offer(SdpOffer::from_sdp_string(&first_offer).unwrap())
        .unwrap();
    let answer = offered(&answer.to_sdp_string(), false);
    let (left, first_answer) = Direct::prepare(false, &answer, &candidates[0], start);
    rtc[0]
        .sdp_api()
        .accept_answer(pending, SdpAnswer::from_sdp_string(&first_answer).unwrap())
        .unwrap();
    let mut direct = [left, right];
    let mut tick = [start; 2];
    let mut sent = [false; 2];
    let mut opened = [false; 2];
    let mut picked = [None, None];
    let mut first_v6 = None;
    let mut notes = Vec::new();
    let mut queue = VecDeque::<(usize, usize, SocketAddr, SocketAddr, Vec<u8>)>::new();
    for ms in 0..8000 {
        let now = start + Duration::from_millis(ms as u64);
        if ms == 1800 && !v6 {
            assert_eq!(opened, [true, true]);
            assert_eq!(picked, [Some(relays[1]), Some(relays[0])]);
            // This mapping is visible only at a node in the wider UDP
            // directory. Exercise the actual probe/reply path in memory.
            use queqiao_core::stun::{Class, Message, attr};
            let extra_server = addr("9.9.0.2:3478");
            let config = IceServers {
                carrier_stun: vec![addr("5.5.0.1:3478")],
                supplementary_stun: vec![extra_server],
                ..Default::default()
            };
            let request = direct[1]
                .due(now, &config)
                .iter()
                .find(|p| p.local == hosts[1] && p.server == extra_server)
                .unwrap()
                .packet();
            let reply = Message::decode(&request)
                .unwrap()
                .reply(Class::Success)
                .with_address(attr::XOR_MAPPED_ADDRESS, public[1])
                .encode(None, true);
            let mapped = direct[1]
                .mapped(hosts[1], extra_server, &reply, now)
                .unwrap();
            assert!(direct[1].publish(mapped));
            let generation = rtc[1].direct_api().local_ice_credentials().ufrag;
            rtc[1]
                .add_local_candidate(Candidate::server_reflexive(mapped, hosts[1], "udp").unwrap());
            let extra = direct[0]
                .remote_candidate(&format!("{generation}\n{mapped}"), &initial)
                .unwrap();
            rtc[0].add_remote_candidate(extra);
        }
        while queue.front().is_some_and(|p| p.0 <= ms) {
            let (_, j, source, destination, data) = queue.pop_front().unwrap();
            if destination == hosts[j] && !sent[j] {
                continue;
            }
            if let Some(line) = direct[j].observe(false, destination, source, &data) {
                notes.push(line);
            }
            let contents = data.as_slice().try_into().unwrap();
            rtc[j]
                .handle_input(Input::Receive(
                    now,
                    Receive {
                        proto: Protocol::Udp,
                        source,
                        destination,
                        contents,
                    },
                ))
                .unwrap();
        }
        for i in 0..2 {
            let j = 1 - i;
            if let Some(c) = direct[i].release_one(now) {
                rtc[i].add_remote_candidate(c);
            }
            if now >= tick[i] {
                rtc[i].handle_input(Input::Timeout(now)).unwrap();
            }
            loop {
                match rtc[i].poll_output().unwrap() {
                    Output::Timeout(at) => {
                        tick[i] = at;
                        break;
                    }
                    Output::Event(Event::ChannelOpen(..)) => opened[i] = true,
                    Output::Event(Event::PeerStats(stats)) => {
                        if let Some(pair) = stats.selected_candidate_pair {
                            if picked[i] != Some(pair.remote.addr) {
                                println!("peer {i} selected {} at {ms} ms", pair.remote.addr);
                            }
                            picked[i] = Some(pair.remote.addr);
                        }
                    }
                    Output::Event(_) => {}
                    Output::Transmit(t) => {
                        let (src, dst) = if t.source == relays[i] && t.destination == relays[j] {
                            (relays[i], relays[j])
                        } else if v6 && t.source == v6addr[i] && t.destination == v6addr[j] {
                            first_v6.get_or_insert(ms);
                            (v6addr[i], v6addr[j])
                        } else if !v6 && t.source == hosts[i] && t.destination == public[j] {
                            sent[i] = true;
                            (public[i], hosts[j])
                        } else {
                            continue;
                        };
                        if let Some(line) =
                            direct[i].observe(true, t.source, t.destination, &t.contents)
                        {
                            notes.push(line);
                        }
                        queue.push_back((ms + 20, j, src, dst, t.contents.to_vec()));
                    }
                }
            }
        }
    }
    assert_eq!(opened, [true, true]);
    if v6 {
        assert!(first_v6.is_some_and(|at| at < 500), "{first_v6:?}");
        assert_eq!(picked, [Some(v6addr[1]), Some(v6addr[0])]);
    } else {
        assert_eq!(picked, [Some(public[1]), Some(public[0])]);
    }
    assert!(
        notes
            .iter()
            .any(|n| n.contains("sent=true answered_peer=true reply_seen=true")),
        "{notes:?}"
    );
}
