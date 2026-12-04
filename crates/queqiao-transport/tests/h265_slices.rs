//! H.265 pictures of several slices over RTP, in memory: each picture must reach the viewer whole, as one piece.
//! NVIDIA's encoder makes 4K H.265 pictures of one slice per encoder engine (two on an RTX 4070 Ti or 5080), each
//! larger than a packet. The published str0m ended a picture at the last fragment of every slice, so the viewer got
//! the first slice alone and showed only the top of the screen (third_party/str0m/QUEQIAO.md).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use str0m::change::{SdpAnswer, SdpOffer};
use str0m::media::{Direction, MediaKind, MediaTime};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, RtcConfig};

const START: [u8; 4] = [0, 0, 0, 1];
/// Pictures sent; every fifth a keyframe (parameter sets, then an IDR picture).
const PICTURES: u64 = 20;

/// A NAL unit: its two-byte header for `kind`, then `size` bytes that never hold two zeros in a row (no start code
/// inside). A slice's first byte starts with first_slice_segment_in_pic_flag.
fn nal(kind: u8, size: usize, seed: u8, first_slice: bool) -> Vec<u8> {
    let mut unit = vec![kind << 1, 0x01];
    unit.extend((0..size).map(|i| ((i as u8).wrapping_mul(29).wrapping_add(seed)) | 1));
    if size > 0 {
        unit[2] = if first_slice {
            unit[2] | 0x80
        } else {
            unit[2] & 0x7F
        };
    }
    unit
}

/// One Annex-B picture: with `key` the VPS, SPS and PPS, then `slices` slices of an IDR picture (type 19); else
/// slices of a trailing picture (type 1). Each slice is several packets long.
fn picture(index: u64, key: bool, slices: usize) -> Vec<u8> {
    let seed = index as u8;
    let mut units = Vec::new();
    if key {
        units.push(nal(32, 20, seed, false));
        units.push(nal(33, 40, seed, false));
        units.push(nal(34, 8, seed, false));
    }
    let kind = if key { 19 } else { 1 };
    for slice in 0..slices {
        units.push(nal(
            kind,
            4000 + 700 * slice,
            seed.wrapping_add(slice as u8),
            slice == 0,
        ));
    }
    let mut data = Vec::new();
    for unit in units {
        data.extend_from_slice(&START);
        data.extend_from_slice(&unit);
    }
    data
}

#[test]
fn a_picture_of_several_slices_arrives_whole() {
    str0m::crypto::from_feature_flags().install_process_default();
    let start = Instant::now();
    let build = |start| {
        RtcConfig::new()
            .clear_codecs()
            .enable_h265(true)
            .build(start)
    };
    let viewer_addr: SocketAddr = "10.0.0.1:5000".parse().unwrap();
    let agent_addr: SocketAddr = "10.0.0.2:5000".parse().unwrap();
    let mut viewer = build(start);
    let mut agent = build(start);
    viewer.add_local_candidate(Candidate::host(viewer_addr, "udp").unwrap());
    agent.add_local_candidate(Candidate::host(agent_addr, "udp").unwrap());
    let mut api = viewer.sdp_api();
    api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = api.apply().unwrap();
    let answer = agent
        .sdp_api()
        .accept_offer(SdpOffer::from_sdp_string(&offer.to_sdp_string()).unwrap())
        .unwrap();
    viewer
        .sdp_api()
        .accept_answer(
            pending,
            SdpAnswer::from_sdp_string(&answer.to_sdp_string()).unwrap(),
        )
        .unwrap();

    // (delivery time, to the viewer?, source, bytes): 5 ms each way, nothing lost.
    let mut link: Vec<(Instant, bool, SocketAddr, Vec<u8>)> = Vec::new();
    let mut mid = None;
    let mut connected = (false, false);
    // What was sent, by RTP time; what arrived, in order.
    let mut sent: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut received: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut now = start;
    let mut next_picture = start;
    let end = start + Duration::from_secs(5);
    let mut clocks = [start, start];
    // Until 300 ms after the last picture went out (all of it has arrived by then, nothing is lost).
    let mut done_at = end;
    while now < end.min(done_at) {
        clocks = [clocks[0].max(now), clocks[1].max(now)];
        link.sort_by_key(|(at, ..)| *at);
        while link.first().is_some_and(|(at, ..)| *at <= now) {
            let (_, to_viewer, source, bytes) = link.remove(0);
            let (target, destination, clock) = if to_viewer {
                (&mut viewer, viewer_addr, clocks[0])
            } else {
                (&mut agent, agent_addr, clocks[1])
            };
            let input = Input::Receive(
                clock,
                Receive {
                    proto: Protocol::Udp,
                    source,
                    destination,
                    contents: bytes.as_slice().try_into().unwrap(),
                },
            );
            target.handle_input(input).unwrap();
        }
        for to_viewer in [false, true] {
            let (rtc, clock) = if to_viewer {
                (&mut agent, &mut clocks[1])
            } else {
                (&mut viewer, &mut clocks[0])
            };
            rtc.handle_input(Input::Timeout(*clock)).unwrap();
            let mut immediate = 0;
            loop {
                match rtc.poll_output().unwrap() {
                    Output::Timeout(at)
                        if at < now + Duration::from_millis(1) && immediate < 10_000 =>
                    {
                        immediate += 1;
                        *clock = (*clock).max(at);
                        rtc.handle_input(Input::Timeout(*clock)).unwrap();
                    }
                    Output::Timeout(_) => break,
                    Output::Transmit(t) => {
                        let delivery = now + Duration::from_millis(5);
                        link.push((delivery, to_viewer, t.source, t.contents.to_vec()));
                    }
                    Output::Event(Event::Connected) => {
                        if to_viewer {
                            connected.1 = true;
                        } else {
                            connected.0 = true;
                        }
                    }
                    Output::Event(Event::MediaAdded(added)) => mid = Some(added.mid),
                    Output::Event(Event::MediaData(data)) => {
                        received.push((data.time.numer(), data.data.to_vec()));
                    }
                    Output::Event(_) => {}
                }
            }
        }
        let index = sent.len() as u64;
        if connected.0
            && connected.1
            && index < PICTURES
            && now >= next_picture
            && let Some(mid) = mid
            && let Some(writer) = agent.writer(mid)
        {
            let pt = writer.payload_params().next().map(|p| p.pt()).unwrap();
            // Two slices, as two encoder engines make; every seventh picture three.
            let slices = if index % 7 == 6 { 3 } else { 2 };
            let data = picture(index, index.is_multiple_of(5), slices);
            let time = index * 1500;
            writer
                .write(pt, clocks[1], MediaTime::from_90khz(time), data.clone())
                .unwrap();
            sent.push((time, data));
            next_picture = now + Duration::from_millis(16);
            if sent.len() as u64 == PICTURES {
                done_at = now + Duration::from_millis(300);
            }
        }
        now += Duration::from_millis(1);
    }

    assert_eq!(sent.len(), PICTURES as usize, "pictures sent");
    assert_eq!(
        received.len(),
        PICTURES as usize,
        "pieces received (one per picture): {:?}",
        received
            .iter()
            .map(|(time, data)| (*time, data.len()))
            .collect::<Vec<_>>()
    );
    for ((sent_time, sent_data), (time, data)) in sent.iter().zip(&received) {
        assert_eq!(time, sent_time, "pictures in order");
        assert!(
            data == sent_data,
            "picture at {time}: {} bytes sent, {} received",
            sent_data.len(),
            data.len()
        );
    }
}
