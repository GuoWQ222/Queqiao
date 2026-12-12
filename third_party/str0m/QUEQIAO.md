# str0m 0.25.0, patched for Queqiao

The published crate (crates.io, MIT OR Apache-2.0: LICENSE-MIT.txt here, LICENSE-APACHE.txt in src/packet), source
unchanged but for:

- `src/packet/h265.rs`, `H265Depacketizer::is_partition_tail`: an H.265 picture ends with the packet that carries
  the RTP marker bit (RFC 7798, 4.1), for every packet type, as H.264's does. The published crate also ended a
  picture at the last fragment (E flag) of any fragmentation unit. NVIDIA's encoder splits 4K H.265 pictures into
  one slice per encoder engine on GPUs with several (an RTX 4070 Ti, 5080 or 5090: two slices, the second from the
  middle); each slice is larger than a packet, so each came out as a picture of its own with the same time, and the
  decoders showed only the first: the top half of the screen, the rest grey. Its unit test
  (`test_h265_is_partition_tail`) follows. The sending side (`H265Packetizer::is_marker`) already set the marker on
  a picture's last packet only.
- `src/session.rs` and `src/stats.rs` expose cumulative non-probe RTP bytes newly acknowledged in TWCC feedback for the sender’s delivery measurements.
- TWCC send history retains up to one second above its ordinary 1000 packets, capped at 8192 entries,
  so feedback delayed by a full network queue can still be matched at desktop video rates.
- During delay-based overuse, two complete low-throughput arrival windows can lower the rate
  estimate promptly. Idle periods, reordered feedback and small samples clear that evidence.
- `src/bwe/api.rs`, `src/session.rs` and `src/pacer/leaky.rs` expose an optional ceiling on paced RTP traffic.
  It bounds queue draining. The probe controller uses the capped rate both to plan a probe and
  to decide whether its feedback warrants another. Lowering the ceiling drops oversized pending
  probes and their feedback. Changes in congestion state reach the controller even at a steady rate.
- `Cargo.toml`: the test, example and bench targets removed (the tests, examples and benches folders are not
  copied).

Used through `[patch.crates-io]` in the workspace's Cargo.toml. To drop it: remove that entry and this folder (the
published crate still had the same code in 0.26.0).
- `src/change/direct.rs` exposes the existing ICE agent's checklist limit and check interval. Several local sockets
  paired with multiple public addresses per peer can otherwise displace the last relay pair.
