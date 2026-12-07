# Queqiao: design (draft 4, 2026-11-20)

Our own remote-control software for Windows, written in Rust. Users log in; every device on an account can see the
others and control them. Original code.

## Goals

- Log in with an account; see your devices with online status; connect to any of them with one click.
- Smooth, low-latency desktop streaming (target: < 50 ms glass-to-glass on LAN, 60 fps at 1080p-4K).
- Works across NAT: direct P2P when possible, relay otherwise; end-to-end encrypted either way.
- Works at the Windows login screen and on UAC prompts; Ctrl+Alt+Del; remote restart.
- Later: clipboard, file transfer, multi-monitor, audio, gamepads, virtual display.
- Runs on any Windows PC it is installed on (see the next section). It will be published.

## Runs on any PC

Queqiao is for general release, so nothing in it may depend on the machine it was developed on.

1. **Detect, never assume.** GPU vendor and model, number of GPUs, screens (count, size, refresh rate, rotation,
   DPI, HDR), CPU architecture and Windows edition are all found at runtime. Hardware probing runs in a child
   process (a driver crash must not take down the agent) and the result is cached per machine, keyed by GPU and
   driver version.
2. **Every stage has a fallback chain** that ends in a path needing no GPU at all:

   | Stage | First choice | Fallbacks, in order |
   |---|---|---|
   | Capture | DXGI Desktop Duplication on the GPU that drives the screen | Windows.Graphics.Capture, then GDI |
   | Convert | D3D11 video processor (BGRA -> NV12) | CPU (bilinear scaling, BT.709, one thread per band of rows) |
   | Encode | Hardware H.264 through Media Foundation: whichever vendor's encoder Windows offers (NVIDIA, AMD, Intel, Qualcomm) | OpenH264 on the CPU, compiled in |
   | Decode | Media Foundation hardware decoding (D3D11VA) | OpenH264's decoder on the CPU |
   | Present | D3D11 flip-model swap chain | D3D11 on WARP (Microsoft's software adapter), then GDI |
   | Network | direct UDP (ICE) | TURN over UDP, then TURN over TCP/TLS on port 443 |

3. **Sizes and rates come from the screen and the encoder.** Encode at the screen's size when the encoder accepts it,
   otherwise scaled to fit common encoder limits (4096, 4K, 1440p, 1080p, 720p boxes; aspect kept; even sizes for
   NV12). Frame rate up to the screen's refresh rate (default cap 60). Start bitrate from size x rate (about 0.1 bit
   per pixel per frame, 2-50 Mbit/s), then the network's bandwidth estimate takes over.
4. **Codecs are negotiated.** Both ends state what they can encode and decode (in the SDP). H.264 is the common
   ground; H.265 and AV1 only when both ends have hardware for them.
5. **Platforms:** Windows 10 (1809 and later) and Windows 11, on x64 and ARM64. The programs link the C runtime
   statically (no Visual C++ Redistributable needed). Windows "N" editions ship without Media Foundation unless
   the Media Feature Pack is installed; OpenH264 does not need it, but the programs still import Media Foundation
   at start-up today, so it must become a delayed (runtime) load before release.
   The agent runs at normal priority and opts out of Windows power throttling (EcoQoS): a windowless process is
   otherwise put on slow efficiency cores. Measured on a 12th-gen Intel laptop: OpenH264 2.7x slower throttled.
   When nothing changes on screen, or the display is off (lid closed, monitor asleep), desktop duplication delivers
   no frames at all: the agent must still produce a first picture (force a repaint, wake the display, or capture
   by another path) and, for machines without a monitor, a virtual display.
6. **Vendor SDKs are optional extras.** Direct NVENC, AMF or oneVPL paths may be added later behind the same
   interface for lower latency, never as a requirement and never as the only path.
7. **Every path is tested.** Each fallback can be forced with a setting (for example
   `QUEQIAO_FORCE=encode:software`), so all paths run on any test machine; the test PC also runs on WARP to stand
   in for a machine without a GPU. A release is checked on several real machines (NVIDIA, AMD, Intel, a virtual
   machine, an ARM64 laptop).
8. **Licences (to confirm before release).** OpenH264's code is BSD-licensed (x264 was ruled out: GPL). H.264 itself
   is patent-licensed: the hardware encoders and decoders that come with Windows or the GPU driver carry their own
   licence, but an OpenH264 compiled into Queqiao makes the H.264 patent licence the publisher's (the patent pool
   has a free tier for small volumes). The alternative is Cisco's prebuilt OpenH264, which Cisco's licence covers
   when each PC downloads it from Cisco. **Decided by the user (2026-11-20): OpenH264 is built in;
   the publisher takes the H.264 patent licence.**
9. **Encoders: Media Foundation and direct vendor SDKs, compared** (user decision 2026-11-20): direct NVENC,
   AMF and oneVPL paths are built beside Media Foundation and measured against it on the same machines; AMD
   cannot be tested on the current machines.
   NVENC (direct, `QUEQIAO_FORCE=encode:nvenc`) is built against two API versions, the same session code for each
   (nvenc_session.rs): 12.0 where the driver has it (R522 on Windows, R520 on Linux, late 2022), which adds AV1, and
   11.1 for drivers from R470 (2021), which make H.264 and H.265 as before; never the newest header, which needs the
   newest driver (13.1 was refused by a March 2026 driver that supports 13.0). `QUEQIAO_NVENC_API=11` keeps a newer
   driver on 11.1, to test that path. Measured on the RTX 5080 PC,
   2560x1440 at 60 fps, live screen: Media Foundation 2.99 ms per frame (p95 3.12), NVENC P1 2.45 ms (p95
   2.61), NVENC P4 3.68 ms (p95 3.77); round-trip luma PSNR at about the same data rate: Media Foundation
   70-76 dB, NVENC P4 66-68 dB, P1 61-63 dB (NVENC with a one-frame VBV; keyframes may use 8x a frame's bits,
   2x gave a 19 dB first picture). So on NVIDIA the direct path saves about 0.5 ms only with the fastest,
   lowest-quality preset; Media Foundation stays the default. What the direct SDK adds is control Media
   Foundation does not expose (bitrate changes without a keyframe, intra refresh, 4:4:4 for sharp text).
   **Since 2026-12-04 direct NVENC is the default for H.264 on NVIDIA GPUs too** (user decision: "use direct NVENC
   for every viewer"): under fast motion (a window flung round the 2560x1440 screen, on a shaped link) NVIDIA's Media
   Foundation encoder went far over its bitrate (frames of 54 kB at 4 to 10 Mbit/s), the send queue filled, about 50
   frames a second were held back and the estimate fell to 3 Mbit/s: 7 to 10 frames a second shown, freezes up to
   6 s; direct NVENC kept to its bitrate and to 60 frames a second, 22 to 23 shown on an 8 Mbit/s link losing 2 %
   and on a 30 Mbit/s link losing 8 %, and with recovery frames (long-term references, which Media Foundation cannot
   keep) 39 to 42 on the latter. `QUEQIAO_FORCE=encode:mf` still forces Media Foundation's encoder.
   Its preset (2026-12-05, the user's choice): P4 up to 60 frames a second, P1 above. Measured at the same actual data
   rate (codec_probe, H.264 2560x1440, a scrolling page, median luma PSNR; the rates came out well under the targets,
   so each encoder was swept over 2 to 16 Mbit/s and compared where the curves meet): normal scrolling at 1.6 / 2.5 /
   4.0 / 5.5 Mbit/s, Media Foundation 37.6 / 48.7 / 55.3 / 60.1 dB, P1 31.2 / 39.2 / 48.8 / 55.0, P4 34.9 / 44.5 /
   55.2 / 61.7, P5 37.4 / 47.1 / 57.2 / -; slow scrolling P4 within 0.1 to 2.6 dB of Media Foundation. Encode time
   for a 1080p frame (encode_probe, median / p95): Media Foundation 2.26 / 3.26 ms, P1 1.85 / 2.57, P3 2.34 / 3.47,
   P4 2.69 / 3.69, P5 3.22 / 4.13; above 60 frames a second (a 240 Hz screen leaves 4.2 ms a frame) P1 stays.
   Replaced the same day (the user's choice, after a sweep of 1080p, 1440p and 4K at 30 to 240 fps, P1 to P4 and Media
   Foundation, at the same actual data rate): the sharpest of P4, P3 and P2 whose encode time (95th percentile) fits in
   75 % of a frame's time, judged from the encode times the agent measures (nvenc_preset.rs, the agent's preset.rs);
   never P1, as fast as P2 there and about 10 % more data than P2 for the same picture (P2 21 %, P3 4 % more than P4).
   The RTX 5080's p95 times (1080p / 1440p / 4K): P2 1.6 / 3.5 / 6.6 ms, P3 2.4 / 4.0 / 9.4, P4 3.1 / 5.1 / 10.8, so
   1080p takes P4 up to 240 fps, 1440p P4 up to 144, P3 at 165, P2 at 240, 4K P4 at 60 and P2 from 90. A session
   starts from those times scaled by how slow this PC's GPU measured before (kept in nvenc_speed.txt), steps to a
   faster preset after two 2 s spans over the budget and to a sharper one after 10 s with room (at most once a minute),
   each step a new encoder and a keyframe.
   **AV1 is the default where both ends can (user decision 2026-11-25: "AV1 encoding as the default, the existing
   encoding as fallback"):** with the viewer's codec on Automatic (its default) the agent makes AV1 when the viewer's
   GPU decodes it and the agent has an AV1 encoder: NVENC directly (API 12; Windows and Linux), else on Windows the
   GPU's AV1 encoder through Media Foundation (Intel Arc, AMD, NVIDIA with an older driver); otherwise H.265 where
   both GPUs do it (since 2026-11-26: on the test laptop's Iris Xe about 8 dB more than H.264 at 5 Mbit/s, docs/PARITY.md),
   then H.264. NVENC's AV1 is 8-bit 4:2:0 from NV12; 4:4:4 and 10 bits stay H.265. **Since 2026-11-28 H.265 4:4:4
   comes before AV1:** the viewer asks for 4:4:4 by default wherever its GPU decodes H.265 4:4:4 (the control
   center's switch turns it off), and Automatic then takes H.265 4:4:4 when this PC's encoder makes it too
   (`automatic_codec`): in 4:2:0 text drawn with ClearType came out yellow on the user's laptop. So between two PCs
   that both do H.265 4:4:4 (the RTX 5080 PC and the Iris Xe laptop) the picture is H.265 4:4:4, and AV1 is taken
   only where 4:4:4 is not possible at both ends; 10 bits stays a switch, off by default. NVENC does not apply
   the keyframe scale to AV1 (its first picture got one frame's bits: 41 kB, 20.5 dB on the 5080 at 12.4 Mbit/s), so
   the buffer is 8 frames for each AV1 keyframe alone (165 kB, 35.6 dB; H.264 with the scale 255 kB, 33.7 dB) and one
   frame again right after (a larger buffer for every frame let P-frames reach 2.4x their share). Tested: the PC (RTX
   5080) makes AV1 through NVENC for the M4 viewer, explicitly and by default; with `QUEQIAO_NVENC_API=11` NVIDIA's
   AV1 Media Foundation encoder takes over; Linux (RTX 4090) makes AV1 and its viewer decodes it with NVDEC
   (run_m3_linux.sh av1, av1_api11 falls back to H.264). Between two machines (the PC and an Intel Iris Xe laptop,
   direct over the internet, 2026-11-25): the laptop's agent has no AV1 encoder and sends H.264 through Quick Sync;
   the PC's agent sends AV1 through NVENC, which the laptop's viewer decodes on its GPU (419 of 420 frames AV1).
10. **Build requirements:** Rust, Visual Studio Build Tools (C++), and NASM on the PATH: without NASM, OpenH264
   builds silently without its assembly and runs about 5x slower (measured 35 ms instead of 6.6 ms per 1080p
   frame); `scripts\check.ps1` warns when NASM is missing.
11. **Antivirus must not block it.** A remote-control agent looks like a remote-access trojan to antivirus
   heuristics: an unknown program that captures the screen, injects input and talks to a server. Seen on
   2026-11-20: Kaspersky Endpoint Security on the test laptop locked the M3 agent as `VHO:Trojan.Win32.Agent.gen`
   (cloud heuristic) minutes after it arrived, so it could not start; the M2 agent had run there. Before release:
   Authenticode signing of every binary (a code-signing certificate; EV builds reputation fastest), version
   information in each executable, the visible session indicator on the controlled PC (tray icon and banner),
   and false-positive submissions to the vendors common on Chinese PCs (Kaspersky, Huorong, Tencent PC Manager,
   360). Test machines exclude their test folders instead; never rename or pack a
   binary to get past a scanner. Seen again on 2026-11-30: the same Kaspersky (its host intrusion prevention) let
   only trusted programs record audio, so the PC's sound never came; the agent now says so to the viewer (PARITY.md,
   Sound) and the person adds Queqiao to the trusted applications until it is trusted by itself.
12. **A feature that fails falls back; a session ends only when nothing is left** (the user, 2026-12-07: "if a
   feature fails, first check whether there's a fallback path available. Only report the error and terminate the
   session if no fallback is available"). Found on an AMD laptop (Radeon 780M): H.265 10-bit failed at its first
   frame ("0x80070057" from Direct3D, not from AMF: most likely the video processor's BGRA to P010), the agent ended
   the session, and the viewer, which keeps 10-bit for that PC, asked for it at every connect: no session started
   again. Now (`fallback.rs`): an encoder that fails is made again when it had worked; else the size before a size
   still on trial, the same codec with less (8 bits, 4:2:0), the setup before a codec or format still on trial (each
   session's codec is: it starts in H.264), H.264, the CPU's H.264; the viewer is told what replaced what.
   What failed at its first frame is not tried again until Queqiao starts again. When nothing is left, the reason
   goes to the viewer right before the agent's Leave (shown by the desktop viewer and the phones as why it ended).
   The desktop viewer keeps a change to the picture's choices (codec, colour, size, that PC's resolution and screen)
   only once pictures came with it (`PictureTrial`), so a choice that PC cannot make is not asked for again.
   Test switch `QUEQIAO_FORCE=encode_fail:<what>`; `scripts/run_encode_fallback_probe.sh` (Linux, the mobile core).

## Components

| Component | Runs on | Job |
|---|---|---|
| `queqiao-server` | server (the PC for testing) | Accounts, devices, presence, session tokens, WebSocket signaling (offer/answer/candidates), STUN + TURN relay. HTTPS API + WebSocket + UDP. SQLite. |
| `queqiao-service` | each controlled PC, Windows service (LocalSystem), no network | In the console session it keeps two processes running with a private channel between them: its desktop helper (SYSTEM, the only account that may see and use the sign-in, lock, Ctrl+Alt+Del and UAC screens) and `queqiao-agent` as the person signed in; starts both again when the session at the screen changes, either ends, or the agent asks (restarting Queqiao); Ctrl+Alt+Del (SendSAS). |
| `queqiao-agent` | controlled PC, user session | Keeps the presence connection; on a session: capture -> encode -> send, receive input -> inject, clipboard, files. Tray icon + banner whenever someone is connected. |
| `queqiao-viewer` | controlling PC | Login, device list, viewer window: receive -> decode -> present; local input capture (Raw Input, cursor lock) -> send. |
| `queqiao-core` crates | shared | Protocol, crypto/identity, transport, capture, codec, input. |

The controlled and controlling roles live in one installed app: every device can be both.

## Media pipeline (controlled side)

1. Capture: DXGI Desktop Duplication on a D3D11 device created on the GPU that drives the screen (frames stay on
   the GPU; dirty rects + cursor shape from the API). The first frame after starting can be an empty mouse-only
   update; use frames with a present time. Fallbacks as above. Follow the input desktop (login screen / UAC) by
   re-creating the duplication after desktop switches.
2. Convert: BGRA -> NV12 on the GPU with the D3D11 video processor (BT.709, limited range; scales when the encode
   size is smaller than the screen).
3. Encode: H.264 first (every GPU and Windows can decode it), H.265/AV1 later. Hardware path through Media
   Foundation's asynchronous hardware encoders: one code path for every vendor; the first encoder that accepts our
   D3D11 device wins (this also picks the right GPU on multi-GPU laptops). Low-latency settings: low-latency mode,
   constant bitrate, no B-frames, long GOP with on-demand IDR. Settings an encoder refuses are reported, not fatal.
4. Packetise: RTP (H.264 packetisation mode 1) through `str0m`; NACK/RTX for lost packets.
5. Rate control: the bandwidth estimate from `str0m` drives encoder bitrate (reconfigure without a new keyframe)
   and frame rate; the viewer asks for an IDR (PLI) when a frame can't be recovered. The encoders give each frame
   its share of their bitrate at the frame rate they were made for, and a screen changes fewer times a second (30
   to 40 while a window is dragged), so they sent about 60 % of their target and the estimate, which follows what is
   sent, sank with it (to 0.5 Mbit/s over the test laptop's LTE, a picture too blurred to read). The agent raises the
   target by the rate the encoder was made for over the frames it really made in the last second, at most three
   times (`RateFit`, 2026-11-27): the same fast drag over LTE then kept the estimate at 5 to 10 Mbit/s and sent 4 to
   7.7 (before: 0.4 to 2.5).

Encoder probing runs in a separate child process (a driver crash must not kill the agent); results are cached per GPU.

The first picture of a session comes from a GDI screenshot (desktop duplication only delivers changes). Frames
are encoded at most once per frame time; on the M1 loop that wait is up to one frame (median 1 ms, p95 14 ms at
60 fps), so encoding right when a change arrives, when the rate allows, is the next latency gain. CPU paths
(OpenH264, CPU conversion, no GPU) must adapt size and rate to the measured encode time: on a 12th-gen Intel
laptop they do not hold 1080p30 on busy content.

## Viewer side

Receive -> reassemble/FEC -> decode (Windows' H.264 decoder with D3D11 video on any GPU, OpenH264 otherwise) ->
present through a D3D11 swap chain (flip model, blit model before Windows 10): the GPU video processor converts
and scales NV12 straight into the window's buffer, the CPU does it on devices without one. Cursor drawn locally
from the sent shape for lower perceived latency.
Input: Raw Input for mouse and keyboard (scancodes), optional cursor lock for games; sent on a reliable stream.

## Transport (revised)

Queqiao builds on WebRTC's standard pieces, in Rust:

- **WebRTC via `str0m`** (pure-Rust, sans-IO WebRTC): ICE with STUN for hole punching, DTLS-SRTP encryption,
  RTP/RTCP with transport-wide congestion control and a GCC-style bandwidth estimator, NACK/RTX, SCTP data
  channels. Sans-IO means we own the sockets and threads, which suits a low-latency engine.
- **As built in M4:** STUN and TURN over UDP are our own code (`queqiao-core::stun`, a sans-IO TURN client in
  queqiao-transport, a tokio TURN server in queqiao-server); no third-party TURN crate. Before the offer or answer each
  side gathers its host candidate, its public address (from the allocation, or a STUN Binding) and a relayed
  address, within 1.5 s. Relay credentials are issued over the account connection only, per device, valid an hour
  for new allocations (username "<expiry>:<account>:<device>:<program>", password HMAC-SHA1 with a secret made at
  each server start); a logout, a removed device or a new password revokes them and ends their allocations.
  The server relays only to peers with a permission, never to loopback, link-local, multicast or reserved addresses
  or to this machine's own addresses and services, to private and 100.64/10 addresses only with `--relay-private`;
  on its own public address a permission is for one relayed address, not the whole IP; 4 allocations per device
  (16 per account); every request after the
  Allocate is checked against the allocation's key. str0m's controlled ICE side asks for its first timeout years away
  until it is given time, which deadlocks behind a TURN permission: the network thread starts with a timeout and
  waits at most 50 ms until connected (tests/relay_ice.rs reproduces both). `QUEQIAO_FORCE=network:relay` (or
  `--force network:relay`) offers only the relayed candidate, and `relay:<name or IP>` asks for that relay first. The
  viewer's control center does the same for people (2026-11-29, its Network group: "Always through a relay server",
  the relay server by name from the account's list, `Welcome::named_relays`), kept in viewer_settings.json; a change
  during a session gathers again and restarts ICE (`Restarter::gather_again`). The agent follows (2026-12-01: a
  person in Nanjing chose the Hong Kong relay for a PC in Hong Kong and nothing changed, the path staying through the
  agent's relay in Beijing): the restart offer comes after a "restart-relay" naming the viewer's relay, or "auto" when
  it went back to the automatic choice, and the agent gathers again with that relay first before it answers.
- **Which relay (2026-11-26, measured again 2026-12-01).** Each program measures its round trip to every relay (STUN,
  over TCP for a relay that wants it) at login, again 30 s later and every 10 minutes with the server's current list
  (`GetRelays`, `features::RELAY_LIST`), and tells the server (`RelayRtts`). The server ranks the relays for a session
  by both ends' round trips together and their load; a relay one end did not measure counts as 300 ms, except when that
  end has measured nothing yet, when the other end's round trip counts twice. The first session after a login waits
  for that program's first measurement (at most 2.5 s). Measured once at login before, a program that logged in while
  relays were rejoining kept gaps for hours, and the ranking took the relays it had not measured for far away (two PCs
  in Beijing were given Hong Kong). The server's log has one line per session's relays with both ends' round trips.
- **Relay: TURN.** `queqiao-server` includes a TURN server (our own, see "As built in M4" above); both sides get relay candidates from it, so ICE
  falls back to the relay automatically when direct UDP fails. Later: TURN over TLS for networks that block UDP.
- **TURN over TCP, and relays that prefer it (2026-12-01).** One relay's provider sent its UDP to mainland China by a
  slower route once a datagram was 64 bytes or more (30-60 ms more, so every picture packet), while TCP, small UDP and
  everything coming in took the fast one.
  - Every TURN server (`serve` and `relay`) also takes TURN over TCP on its TURN port (RFC 8656 section 12.5: STUN
    messages and ChannelData back to back on the stream, ChannelData padded to 4 bytes; `stun::TcpFrames`). Each
    connection is a client of its own, never sharing an allocation with a UDP client of the same address. Relayed
    addresses stay UDP.
  - Bounds: at most 64 connections per address and 1024 in all; a connection without an allocation 20 s after it was
    made closes, however much it sends; one whose client does not read for 10 s closes; a stream that is not STUN or
    TURN, or a frame over 8 kB from a client, closes it at once; an allocation ends with its connection.
  - What an allocation sends to another relayed address of the same server goes straight to that allocation's client
    (`TurnConfig::inside`), not out of one relay port and into the other.
  - `relay --prefer-tcp`: the relay tells the account server (`relay_load.tcp`). The account server marks it
    (`TurnAccess::tcp`, `NamedRelay::tcp`) and gives it only to sessions whose two programs reach relays over TCP
    (`RelayRtts::tcp`, `GetIceServers::tcp`). When one end chose it, the other end, asking within a minute, gets it
    first too.
  - Such a relay relays only between its own allocations (anything else: 403). Both ends of a session use it over TCP
    and ICE can only pair relay with relay there, so none of its traffic leaves it as UDP. Direct paths are offered and
    preferred as always.
  - During a session the agent follows the viewer to such a relay ("restart-relay", above), also when the viewer did
    not choose it, since the relay relays only between its own allocations.
  - Client: a relay marked TCP is reached through a shim (`turn_tcp.rs`). Two threads hold the TCP connection, which
    leaves from the session socket's address, and a UDP socket on this machine connected to the session socket. The
    TURN client sends to the shim's address as it would to the relay, so gathering and the network thread are
    unchanged. The relay's round trips are measured over TCP (connect, then Binding requests on the connection). The
    session's path reads "relayed through <relay> over TCP (<name>) to ...".
  - Compatibility: every new field is optional (serde defaults). Older programs never get such a relay; older relays
    and account servers read the new messages as before.
  - `scripts/run_turn_tcp_linux.sh` runs it end to end: a relay that prefers TCP and one over UDP; a pair that can,
    and a pair with a program that cannot (`--force tcp:off`).
- **Direct paths past ICE (2026-11-27, `queqiao-transport` `punch.rs`, our own design).** ICE fails directly when one side is behind a
  symmetric NAT (a phone carrier's) and the other's firewall lets in only answers to its own sends (Windows' own, in
  front of a public address): the PC controlling the test laptop on its mobile network went through the relay.
  - Each IPv4 socket asks up to three servers (the relay's allocation, then a STUN Binding to the next relays, 25 ms
    apart) and classifies its NAT: none, one mapping for every destination, a new port per destination counting by a
    fixed step, or at random; the SDP carries it (`a=x-queqiao-nat:<socket> <kind> <public> [<other public addresses>]`).
  - For each pair of sockets a plan (`punch::plan`): always packets to the other's public address; a predictable NAT:
    its next 50 ports; a random one: every 32nd port of its address while it sends from 150 new sockets (one of their
    mappings is met with 99 % odds); predictable on both sides: 30 sockets each to the port the other's 30th gets; the
    predictions get the many-sockets method after 1.5 s, the other side sweeping every 128th port (the test laptop's carrier
    counts per destination, so the ports it gave towards the PC were never the predicted ones, but the 150 sockets get
    a block in a row there, which a 128-port stride meets for certain); one mapping on both sides and ICE still not
    direct after 10 s: the sides take turns.
  - Order matters: the many sockets send their first round all at once and the sweep starts 1 s later. On the test laptop's
    carrier a packet that reaches the NAT at a port before the mapping is made there breaks that port for it (its
    packets still come out, nothing gets in): with the sweep and the sockets starting together, four sessions of four
    found only such a one-way path; with the sweep a second later, five of five went direct.
  - A NAT with a pool of public addresses (2026-12-04, a user's tablet behind a NAT with random ports): each
    destination gets one of them, so the address STUN saw last is not always the one its packets to the other side
    come from (one towards the STUN servers, another towards the relay). A sweep of that one address alone found a
    direct path in one session of fifteen. The NAT line now names up to two other addresses it was seen at, and the
    other side adds the addresses of its server-reflexive candidates (so a line from an older Queqiao, naming one,
    still brings them); the sweep covers every 32nd port of each address in turn, at the same packet rate (three
    addresses: 12 s a pass, the list going round again until the round ends).
  - Packets: 28 bytes (`0xFA 'Q' 'P'`, request or answer, an 8-byte nonce, a 16-byte HMAC-SHA256 tag with a key from
    both sides' ICE passwords): only the two ends make or accept them. Lists are paced (a round of the targets at most
    every 100 ms, 1 to 5 packets per 10 ms tick), at most 300 new sockets a round.
  - A packet that arrives, or its answer, names a working path: the other side's address goes to str0m as a candidate,
    and a new socket that found it becomes one of the session's (host candidate, receiving thread). The controlling
    side nominates the best succeeded pair, so the session moves from the relay to the direct pair; punching waits
    when the path is direct. `QUEQIAO_FORCE=punch:off` leaves it out (tests).
  - Rounds: a round lasts 30 s (its plans afresh: new
    sockets, new sweep offsets); while the session stays relayed a new round follows every minute, after five minutes
    every five, the roles of the last resort (both sides one mapping) swapped from one round to the next; punching waits
    while the session is direct, and a direct path that stops (the session relayed again) brings a new round at once.
  - Windows: the agent and the viewer listen on every address for a moment at start (accepting nothing) so the
    firewall's own "Allow access" dialog asks the person once per program;
    allowed, ICE alone goes direct to this PC from behind any NAT. Shipping builds only; test builds with
    `QUEQIAO_FORCE=firewall:ask`.
- **A session through a network change (2026-11-27, `queqiao-transport` `restart.rs`):** Wi-Fi
  to a phone's mobile data, a new address, a lost uplink, or the other side's: ICE starts again inside the session and
  the DTLS session goes on (nothing is set up again; the picture waits, then resumes).
  - The network thread sees the change: its address is no longer one of the PC's (checked every 2 s), or the main
    socket fails (`QUEQIAO_FORCE=move:<s>` acts one out in tests). A disconnected ICE no longer ends the session: it
    waits up to 40 s for a restart (`RESTART_LIMIT`).
  - The account's server connection is made again in the background during a session (saved refresh token; 1, 2, 4,
    then every 8 s), its address taken in; trust holds for 60 s without it, a refused login ends it
    (`QUEQIAO_FORCE=account-drop:<s>` in tests).
  - The side whose network changed gathers on the new one once its server connection is back (new sockets, relay
    allocation, NAT classification; the old candidates leave ICE, the old allocation is given back). The viewer always
    makes the restart offer (signed "restart-offer" through the account, as the first offer), so both never offer at
    once; the agent asks for one ("restart-request") and answers ("restart-answer"). The viewer also restarts when
    ICE has been without the other side for 3 s; no answer in 8 s, or nothing back 10 s after it, tries again
    (gathering first). Punching starts again with the new descriptions' key and NATs.
  - A selected path that went quiet (2026-11-27): ICE says "disconnected" only once no pair is left, and keeps a dead
    pair for about 20 s (15 of them for the other side's last check, then 9 unanswered checks), so a direct path that
    died stood still that long while the relay pairs were alive. The network thread watches the pair media leaves
    by: nothing from the other side on it for `STALL_AFTER` (5 s; ICE checks every pair at least every 3 s and the
    other side answers, so a working path is never that quiet) gives `PeerEvent::Stalled`: the viewer restarts at
    once, the agent asks ("restart-request" with the body "stalled"; a viewer already restarting leaves it out). The
    restart checks every pair afresh and the first that works carries on. `QUEQIAO_FORCE=cut:<from>-<to>` cuts the
    direct paths (both ways, the relays stay) for that window of the session in tests.
  - **Two networks at once (2026-11-27, the user: "Do as you suggest"):** the test laptop on its mobile data, then Wi-Fi
    switched on (the session stayed on mobile data at 100 ms), then mobile data off: frozen, ended after 40 s.
    - The cause: the agent's server connection was still on the mobile data, which had gone away. A dead connection
      was noticed only after 60 s of silence, so each restart gathered on the vanished address and signalled through
      a connection that reached no one, until `RESTART_LIMIT`.
    - Now the account's server connection follows the PC's best network (`Account::watch_network`, once a second,
      in sessions and between them). Its address gone: closed at once, and made again on the network left. A network
      the system routes before it has been up for 3 s (Windows puts Wi-Fi and Ethernet before mobile data, Linux's
      NetworkManager too): a new connection is made there, and the server closes the older one when it logs in. At
      most one move in 30 s, so a Wi-Fi coming and going does not toss it back and forth.
    - A session follows the server connection's address (`Restarter`): when it changes, the side gathers there again
      and restarts. str0m ranks a side's candidates by the order they are added, and the server connection's
      address goes first, so ICE takes the new network's pairs when they work. The other uplinks' candidates stay
      in, as the way back. Gathering never runs on an address that is gone.
    - The control channel (mouse, keyboard, control messages) is reliable and in order, so after a network went
      away everything on it waited for the retransmission of what was lost. SCTP's longest wait between
      retransmissions is now 1 s (3 s before; `SCTP_RTO_MS`). Measured on the test laptop, the same build and test with
      `QUEQIAO_FORCE=sctp_rto_max:3000` against the new 1 s: input reached the agent 1.76 s after the new path was up,
      now 0.42 s; the whole gap from Wi-Fi off was 4.4 s, now 3.4 s, most of it making the new path. Both sides note
      a pause on the control channel ("data again after ... ms"). The picture, on RTP, never waits for it.
    - The policy: use every network; prefer one not paid by the byte (Wi-Fi, a cable) when it works, as the system's
      route order does; move only after it has stayed up a while; keep the other as the fallback; react to the
      system's own sign that a network went.
  - Sessions on threads of their own (the device list's) signal through the list's account by a link
    (`queqiao-viewer` `link.rs`); the phone engine keeps its session's restart messages for its restarter. The
    viewer's UI test (`--ui-test`) runs its session the same way since 2026-11-27 (before, on the list's own thread,
    so no test passed through the link).
- **Punching set by the server, and anonymous path statistics (2026-11-27):** a server with `features::PUNCH` sends its operator's `PunchSettings` with each
  session's relays (`IceServers::punch`): punching on or off, the most rounds a relayed session punches, and whether
  it collects path reports (`queqiao-server punch [on|off] [--rounds <n>] [--reports on|off]`, read by the running
  server at each session; until set: on, no limit, reports on). A change needs no new program.
  - The viewer reports each session's path once (`ClientMessage::PathReport`): its first direct path, or relayed after
    a minute. A report holds only the two NAT kinds ("open", "cone", "linear", "random", "unknown", "none"), how it
    went direct ("ice", "punch": an address punching found, "punch-socket": one of punching's own sockets, or
    "relay") and the time to direct; no address, port, device, account or time of day. The agent sends none (each
    session would count twice).
  - The server takes a report only for a session it gave the relays of with reports on (a credit per `IceServers`, at
    most 4 per connection) and only in those words; it keeps counts by day, NAT kinds, method and a step of the time
    to direct (under 1 s, 1-3 s, 3-5 s, 5-10 s, 10-30 s, longer), never who sent one, for 90 days.
    `queqiao-server path-stats [--days 30]` sums them. The settings are not copied to standby servers (a standby made
    the account server punches with the defaults until set there).
- **Data channels:** `control` (reliable, ordered: session control, clipboard), `input` (unordered, low latency),
  `files` (reliable, flow-controlled).
- **Identity and encryption:** each device has its own DTLS certificate (key protected with DPAPI). The account
  server publishes each device's certificate fingerprint to the other devices on the account; the signed SDP carries
  it and peers check it. The TURN relay only forwards encrypted packets.
- **Signaling:** our own WebSocket protocol on `queqiao-server` (JSON or protobuf messages: offer, answer, candidate,
  restart-ice, leave), authorised with the account token. Compressed SDP is optional.
- **Desktop tuning:** high start bitrate (about 8 Mbps), no encoder frame dropping, render
  immediately (no jitter-buffer delay), no probing bursts, don't treat random loss as congestion, keyframes at most
  every ~600 ms on loss, reset the estimate when the path changes, keep gathering ICE candidates after connecting.
- **Later, if needed:** FEC for lossy links (Reed-Solomon over RTP), a QUIC data channel for file transfer.

Alternatives considered: our own QUIC transport (`quinn`): full control, but hole punching, relay and real-time
rate control would all be ours to build and debug; Google libwebrtc via LiveKit's Rust bindings: the most complete
congestion control and FEC, but a large prebuilt C++ dependency and hard to feed with our own GPU textures.

## Accounts and security

- Passwords hashed with Argon2id; short-lived access tokens + refresh tokens; per-device revocation.
  As built in M3: each program (agent, viewer) keeps one TLS WebSocket to the server and logs in on it once,
  with the password or its refresh token, so no separate access token is needed. Refresh tokens are random 256-bit
  values, stored on the server only as SHA-256, valid for one device and one program, 90 days, and revoked by
  logging out; on the device they are encrypted with DPAPI for the Windows user. A failed login is answered
  after 1 s.
- The server's certificate: a self-hosted server makes its own on first start and prints its SHA-256
  fingerprint; clients pin it (no CA needed, and no other certificate is accepted). A server with a CA-issued
  certificate can be used the same way; CA checking for the public server comes with the installer (M7).
- A device joins an account after login; new devices are shown to the account's other devices.
- Rule: only devices on the same account can control each other (checked by the server when it issues a session
  token, and again by the controlled agent against its pinned list).
- The controlled PC always shows that a session is active (tray icon; a banner for 3 s as it starts) and can end it
  (the tray menu).

## Security first

The user, 2026-11-20: "security is also the most important thing". Remote control hands a PC to another device,
so a security gap outranks any feature or speed gain, and the milestones below wait for it.

What is to be prevented: someone controlling a PC that is not theirs; someone watching or changing a session;
a stolen password, token or device; a compromised or impersonated server; malware using the agent.

Built so far (M2-M3): video and input encrypted end to end (WebRTC DTLS-SRTP); the server's certificate pinned
by the clients; passwords stored with Argon2id; refresh tokens random, stored as hashes, per device and program,
revocable, DPAPI-encrypted on the device; signals only between devices of one account (checked by the server,
tested from outside by `account_probe`); failed logins slowed to one per second per connection; message sizes
capped.

Open, in this order, all before any release:
1. **Peers must prove who they are, not only the server.** **Done 2026-11-21:** every device has an Ed25519 key
   (DPAPI-protected, `device_key.json`), registered with the server (a password login may register a new key, a
   saved-login resume may not) and published in the device list; every signal (hello, offer, answer) is signed over
   session, kind, sender, receiver and body, and the receiving device checks it against the key it pinned at first
   contact (`known_devices.json`); a changed key is refused until confirmed (`--trust-new-key <device id>`).
   The agent and the viewer share that file and change it one at a time under `known_devices.lock`, each starting
   from what the other wrote (the security review of 2026-11-22: pins kept in memory were lost to the other's
   write, and the next contact pinned again on the server's word).
   Checked from outside by `account_probe` (keys in the list, signature checks out, a forged one is refused).
   Was: Today the DTLS fingerprints in the offer and answer
   pass through the server, so a compromised server could sit in the middle of a session. Each device gets its
   own long-lived key (DPAPI-protected) at its first login; the account's devices learn each other's public keys
   and pin them (a changed key is refused until the user confirms it on a device they trust); the DTLS
   fingerprint in every offer and answer is signed with the device key and checked by the other side.
2. **Nothing happens unseen on the controlled PC.** **Done 2026-11-21 (except the device password):** a tray
   icon whenever the agent runs (re-added when Explorer restarts; menu: end the session, let this account's devices
   control the PC, ask before each session, quit); a banner on top of the screen when every session starts, naming
   who controls the PC, for 3 s (no buttons since 2026-12-05: it covered the person's work; the tray menu ends the
   session; a session whose banner cannot be shown is refused); an Allow / Deny prompt before each session when asking is on
   (Deny is the default button; denied after 25 s); every session in `sessions.log`. The
   account's own devices connect without a prompt by default (unattended access to your own PCs), and the person at
   the PC can turn that off or turn the prompt on; the separate device password belongs to helping devices of other
   accounts (planned). Tested by `run_m4_local.ps1` (allowed, declined, ended at the PC).
   Was: A tray icon whenever the agent runs, a banner during every
   session with a one-click end, and a list of past sessions. A session needs consent on the controlled PC
   (Allow / Deny) unless its owner turned on unattended access for that device, which then needs a separate
   device password.
3. **Logins:** **Done 2026-11-21 except TOTP:** 20 failed logins per address in 10 minutes, 5 wrong passwords per
   account name in 15 minutes (names that do not exist count the same, so a lockout tells nothing; saved logins
   keep working; a wrong current password in a password change counts too); a new device is announced to the
   account's other devices (connected then: a notification with "Change password"); removing a device ends its saved logins and disconnects it; a password change needs
   the current one (checked first on its own, also counted as a try, so a wrong one is told before the new
   one is asked for), revokes every saved login of the account and closes the other connections. Checked from
   outside by `account_probe` (41 checks). Still open: optional two-factor codes, and leaving the test-only
   `--password` option out of release builds. Was: limits per account and per address with lockout, optional two-factor codes (TOTP), a notice to
   the account's devices when a new device logs in, removing a device revokes its tokens, a password change
   revokes all of them. Test-only options (`--password` on the command line) are left out of release builds.
4. **The agent accepts only what it must:** no listening ports; input only from the session the server
   introduced and the device key confirmed; with the service (M5), the SYSTEM part stays minimal and talks to
   the user-session agent only through an authenticated local channel.
   *Done 2026-11-21 for the person signed in:* the SYSTEM part (`queqiao-service.exe`, the service and its desktop
   helper) has no network; everything from the network is read by the agent, as the person. The channels are
   anonymous pipes the service creates and hands to exactly one process each when it starts it
   (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`): nothing else can open them. The helper checks every message as strictly as
   network input (fixed sizes, a picture exactly width x height x 4, short texts; robustness test), ends at the
   first one it does not know, injects input only during a session and never on the person's own desktop (there
   the agent injects with the person's rights). The agent's process is created with a descriptor that lets its
   own user only wait for it and end it: other programs of that person cannot copy its handles (the channel to
   the helper), write into it or start threads in it (checked by `run_m5_service.ps1` with a program of the same
   user without debug rights). It runs at High integrity (the security review of 2026-11-22: threads it made later
   could be opened, and a global window hook could load code into it): programs at the person's ordinary level
   (Medium) can neither hook it nor send its windows messages, except its tray icon's (`run_m5_service.ps1` with
   a Medium program), nor open its later threads; what it starts (the viewer, Explorer, command lines) runs at
   Medium again. An administrator's full token is High already: there the protection is the descriptor alone. The programs are copied to `%ProgramFiles%\Queqiao` (administrators only) and the
   log folder `%ProgramData%\Queqiao` is set so that only SYSTEM and administrators may change it.
   What remains: threads the agent starts later get the person's default descriptor (the person's programs at
   High could open them, Medium ones no longer); an administrator's elevated programs have debug rights and may open any process anyway; and Microsoft
   does not count UAC as a security boundary for administrators. For a standard user, a UAC prompt asks for an
   administrator's password, which input alone cannot give.
5. **The code and the release:** `cargo audit` / `cargo deny` on every build, fuzzing of everything that parses
   network input (the data-channel protocol, the server's JSON), signed binaries and signed updates (see also
   point 11 of "Runs on any PC"), and a review of all of the above before the first public build.
   *Partly done (2026-11-21):* every decoder of the other side's bytes (the session protocol, STUN and
   ChannelData, file and command-line messages) has a robustness test: 200 000 random and mutated inputs each,
   which must never panic, and whatever is accepted must encode back to the same message. The receiving side of
   file transfer gets random streams of offers, chunks and endings and must leave nothing outside its folder and
   no part files. They found two faults, both fixed: a frame delay that was NaN or infinite was accepted (now
   refused), and a second offer under a number still on its way replaced the first and left its part file
   behind (now refused). The receiver also refuses more than 16 files at once and files larger than the free
   disk space less 1 GB. Still to do: `cargo audit` / `cargo deny` (installing them on the build PC is the
   user's call), coverage-guided fuzzing, signed binaries.

**Security review, 2026-11-22.** Four reviews of the whole code (server and accounts, the service's privilege
boundary, installing and updating, a session in both directions) found about 35 weaknesses; they are fixed in order
of severity. The user's decisions: the account's own devices still connect without a prompt, but every
PC shows when a device joins the account or a device's key changes; Help stays the only way in from another account
(help ID and code, or an invitation, and the person's Allow each time); someone helping can never operate UAC prompts
or the Ctrl+Alt+Del screen, and cannot copy files out.

- **Test builds and shipping builds.** The options the tests need (`--connect` / `--listen` without any account,
  `--answer allow`, a login on the command line, `--report`, `--send-file`, the update feed in the registry, the
  service's stored agent options ...) exist only with the `test-switches` features: `cargo build-test`,
  `clippy-test` and `run-tests` (.cargo\config.toml) are what `scripts\check.ps1` and the test scripts use. A shipping
  build is a plain `cargo build`: the agent reads only what the service passes, the viewer only a queqiao: link.
  `scripts\package.ps1 -Ship` makes it in target\ship and checks that each program refuses those options;
  `check.ps1` lints and unit-tests the shipping configuration too. `--logon` (the agent for the sign-in screen,
  which shows nothing on the screen) is refused unless the agent runs as LocalService, as only the service can start it.
- **queqiao: links** take exactly the one value after `--invite`: a link with a quote in it cannot add options.
- **The service's folders.** Users may make folders in %ProgramData% and own them, so `%ProgramData%\Queqiao` is
  never taken over: `install` removes whatever is at the path (links as themselves) and creates it anew with its
  final security in one step; each update's installer gets a new folder for SYSTEM and administrators only.
  Program Files and ProgramData come from HKLM, not from environment variables an elevated program inherits.
- **The administrator's step of an install.** The installer carries its programs as a resource of its own image
  (not appended to the file), so what it reads as an administrator or as SYSTEM is what Windows checked when it
  started. The installer itself runs as an administrator (`--install-service`; the service is part of every
  installation since 2026-11-27, see M7): the
  service and agent go from its own files into a new folder in Program Files, and `queqiao-service install` runs
  from there; nothing comes from the person's folder (`%LOCALAPPDATA%\Programs\Queqiao`), which any program of
  theirs may change. Every program is linked with `/DEPENDENTLOADFLAG:0x800` (imports from System32 only: a
  WTSAPI32.dll put next to the installer was loaded before), and the installer and the service load DLLs by name
  only from System32 (`SetDefaultDllDirectories`).
- **Logins.** Each password or saved-login try is counted before it is checked, under one lock, and forgiven after
  when it was right or no guess: tries at once on many connections count as many (before, all passed the check and
  were counted after). New accounts per address the same way. User names are one account in any case. Changing the
  password counts as a try too (a saved login could otherwise guess it without limit).
- **The server's resources.** At most 4 MB waits to go out to one connection, and each write has 10 s: a client
  that stops reading is closed, not fed. Connections not logged in yet: 32 per address, 2048 in all. An error from
  accepting a connection or from one UDP datagram is logged; it no longer ends the server.

**Security review, 2026-11-27** (the user: "safety and security ... our first priority"): the code, the pipeline, the
servers and the machines. Fixed in the code:

- **The person's update ran raised.** With the service, the agent runs at High integrity. It started the downloaded
  installer at High, from the person's own `%LOCALAPPDATA%\Queqiao\updates`, and that installer started the new
  agent from the person's installation. Both folders are open to any program of theirs at Medium, which could swap a
  file between the check and the start and gain High integrity. A High program can, for example, type into elevated
  windows. The installer now starts through the lowered token, as the agent's other programs do
  (`platform::run_program_and_wait`), and the agent waits for its exit code (5 minutes at most).
- **An install folder of another user.** A folder made by another account on the PC (C:\Queqiao, say) passed the
  install's checks. Its owner could restore its permissions after ours and swap the programs. The install now takes
  only a folder whose owner is the person, SYSTEM or the Administrators.
- **CI.** Every step of the Android and iOS workflows had a token that could write to the repository, and the
  third-party actions they ran were named by tags their owners can move. Now the token is read-only, each action is
  pinned to a commit, and checkout does not keep the token. A separate job pushes the results branch: it holds the
  only write access and runs no third-party code, in a new git folder.

- **The update key.** The key every shipping build trusted lay on the build PC, encrypted only for its Windows user
  (DPAPI), so any program running as that user could have signed an update that every Queqiao's service installs as
  SYSTEM. Now a shipping build trusts `RELEASE_KEY` alone, made with `queqiao-setup release-key` and sealed with its
  publisher's passphrase (PBKDF2-HMAC-SHA256, 1,000,000 rounds; AES-256-GCM over the PKCS#8 document, the header
  authenticated), entered in Windows' password dialog and kept away from the build PC. Test builds (`test-switches`
  -> `queqiao-update/test-key`) trust `TEST_KEY`, whose DPAPI-encrypted private half stays on the build PC for the
  update tests; the packaging scripts fail if a shipping program holds it.

Checked and sound: all 199 commits hold no keys, tokens or passwords; the pin is mandatory (an empty pin matches no
certificate, and nothing is trusted on first use); sign-up and logins are limited per address; an update can never
go back to an older version. Open items concern the machines and are the user's to decide: SSH by password on the
relays and on a test PC, the test release key on an always-on PC, private keys without a passphrase, passwords in
text files.

## Milestones

| # | Result | Check |
|---|---|---|
| M0 | Toolchain, Cargo workspace, empty crates build | `cargo build` passes |
| M1 | Local loop on one PC: capture -> encode -> decode -> window, with the software fallbacks | latency and fps measured; every fallback forced and tested. **Done 2026-11-20**: RTX 5080 PC 4/4 paths pass (hardware: 12 ms median screen change -> shown); Intel Iris Xe laptop 3/4 (hardware 20 ms; no-GPU path 55 ms, needs adaptive size) |
| M2 | LAN: agent + viewer by IP, video + mouse/keyboard | control the PC from a second process / PC. **Done 2026-11-20**: one PC (611/611 frames, input 7/7) and PC viewer -> Intel laptop agent over Tailscale (direct, 5 ms ping): 17 ms median / 29 ms p95 screen change -> shown, input checked 7/7, 2 frames lost in 20 s and recovered by keyframe requests |
| M3 | `queqiao-server`: accounts, devices, presence; device list in the viewer | log in, see devices, connect by click. **Done on one PC 2026-11-20** (`scripts\run_m3_local.ps1`): account probe 17/17 (pinned certificate, wrong password answered after 1 s, tokens per device and program, logout revokes, live presence, other accounts cannot see or reach a device); viewer through the login form and device list controls the PC through the server (connected in 107-137 ms, all frames shown, input 7/7); saved login, logout. Across machines the same day (server and viewer on the PC, agent on the Intel laptop over Tailscale, after the laptop's Kaspersky was told to allow the test folder): connected in 467 ms, first picture 603 ms, 746/746 frames shown (4 after a loss, repaired by keyframe requests), screen change -> shown median 33 ms / p95 40 ms at a 29 ms round trip, Intel Quick Sync at 2240x1400 60 fps, input 7/7 |
| M4 | NAT traversal + relay | connect across networks, forced-relay test. **Relay done 2026-11-21**: one PC (`scripts\run_m4_local.ps1`): probe 27/27 incl. 10 relay checks (no credentials / wrong password / forged expiry refused, no relaying to loopback or the server's services, unsigned requests refused, quota, relaying works); a normal session goes direct, a forced one through TURN (connected in 396 ms, all frames, input 7/7). PC viewer -> Intel laptop agent over Tailscale: direct 599 ms to connect, 36 ms median / 43 p95 screen change -> shown; forced relay 793 ms, 34 / 42 ms; input 7/7 both. **Over the internet 2026-11-21** (tools\m4_remote.ps1 -PcAddress 1.2.3.4 -Public: the server on the PC's public address, inbound open only to the laptop's addresses; the laptop on campus Wi-Fi behind a proxy in TUN mode): direct through the laptop's Wi-Fi socket, first picture 0.44 s after connecting, 567 of 568 frames shown, 20 ms median screen change -> shown, input 7/7; forced relay 238 ms (the laptop's TURN socket goes through its proxy), input 7/7. Found on the way: the agent finished connecting about 3 s before the viewer, its first keyframe was dropped and no loss told it to send another (first picture after 19 s): the viewer now asks for a keyframe for every frame before its first picture that is not one. Connecting took 3.4 to 6 s: the viewer's first ClientHello reached the agent's Wi-Fi socket before the agent's ICE had a pair and was dropped (rtc.accepts, used on the extra sockets), so DTLS waited for resends; without it the whole handshake takes 30 ms after ICE: connected after 2.0 s (viewer) and 1.65 s (agent), first picture 2.2 s, 730 of 730 frames, 7 ms round trip, 20.7 ms median, input 7/7; relayed 3.3 s, 238 ms. Open: TURN over TCP/TLS for networks without UDP. Host candidates on every uplink: done 2026-11-21 (the first internet attempt between the PC and the laptop failed because both run a proxy in TUN mode holding the default route: UDP on "any" left through the tunnel and the answers came back from the proxy's exit, found with pktmon; every socket is now bound to its interface's address, and the server's to its public address). Loss on the laptop's Wi-Fi (66 frames after a loss in 20 s, keyframes as unpaced bursts) led to pacing and adaptive bitrate (2026-11-21): str0m's bandwidth estimation and pacer (it paces at 1.1x the estimate), the encoder at 85 % of the estimate (Media Foundation, NVENC and OpenH264 change bitrate without a keyframe), starting at 8 Mbit/s. Two root causes found on the way with an in-memory bottleneck test (tests/loss_recovery.rs: 20 Mbit/s, 50 ms queue, 0.5 % loss): str0m's pacer releases one packet per timer input and asks again a fraction of a millisecond later, so a loop that sleeps at least 1 ms capped paced video near 10 Mbit/s (deadlines under 1 ms away are now served at once, never more than 1 ms ahead of real time); measured there: defaults 2 frames with gaps, median 38 ms; tuned 0 gaps, median 34 ms, p95 81 ms. The laptop re-test waits for its antivirus (each new build is flagged again) |
| M5 | `queqiao-service`: login screen, UAC, Ctrl+Alt+Del, restart | control at the lock screen. **Part 1 done 2026-11-21** (`scripts\run_m5_service.ps1`, on the PC): the service installed from `%ProgramFiles%\Queqiao` starts the desktop helper (SYSTEM) and the agent (as the console user) in session 1; Ctrl+Alt+Del through the service (SendSAS); the agent's capture loses the desktop, the helper's pictures go out instead (the viewer showed 12 of that screen), Escape injected by the helper closes it (the person's desktop back 2.1 s after Ctrl+Alt+Del, 0.1 s after Escape; on its own that screen closed after 4.8 s), the agent captures itself again; "Restart Queqiao" ends and starts both; the agent's process protection (point 4). The lock screen and UAC prompts take the same path (the Winlogon desktop) but were not tried: unlocking the PC needs its password, and the PC's account (the built-in Administrator) gets no UAC prompts. **Part 2 done 2026-11-21** (`scripts\run_m5_logon.ps1` on the PC: the console session disconnected through the WTS API, the agent for the sign-in screen as LocalService in session 0 with the device handed over, a viewer got 28 pictures of the sign-in screen through the helper, the banner shown there, Ctrl+Alt+Del and Escape injected, the session connected again and the person's agent back; found on the way: every process of a job must be in the job's session, so the helper and the agent have a job each): with nobody signed in at the screen, the service starts the helper and the agent for the sign-in screen, `queqiao-agent --logon` as LocalService in session 0 on a window station of its own, given this device over its channel (the person's agent hands it to the service while they allow control without asking; kept DPAPI-encrypted for SYSTEM in a file only SYSTEM may open). It shows nothing, takes only the account's own devices, nothing that needs someone signed in, and works the screen through the helper, which also shows the session banner (3 s, since 2026-12-05 without End) on every desktop that is not the person's. `scripts\run_m5_logon.ps1` tests it on a test PC (the console session disconnected and connected again through the WTS API). On the laptop the antivirus (a centrally managed Kaspersky Endpoint Security) holds the service's process before its first instruction (the same program runs at once by hand): an exclusion for `%ProgramFiles%\Queqiao` is the user's call. |
| M6 | Clipboard, file transfer, multi-monitor, audio | each feature end to end |
| M7 | Adaptive bitrate, optional vendor fast paths, installer, auto-update | quality under packet loss / low bandwidth. **Installer done 2026-11-21** (`crates/queqiao-setup`, `scripts\package.ps1`, tested with `scripts\run_m7_setup.ps1` on the PC): one file, the installer with the signed programs appended (name, size, SHA-256 and bytes each; a footer says where they start) and signed after that, so its signature covers them; each file is checked against its SHA-256 again before it is written, and only plain file names are accepted. It installs for the person using the PC: `%LOCALAPPDATA%\Programs\Queqiao`, a Start menu shortcut to the device list, an entry under Settings > Apps that uninstalls, and the service (Windows asks for an administrator once; `queqiao-service install` copies its programs to `%ProgramFiles%\Queqiao`, where only administrators may write). **The service is not a choice since 2026-11-27** (the user: "Mandatory install service"): without it nothing may capture the sign-in, lock or UAC screens, and a UAC prompt ended the session ("the desktop switched ... cannot be captured: access denied" on the test laptop). It also starts the agent at each sign-in, so there is no Run entry any more; declined, nothing is installed (or the earlier version stays). Test builds (`queqiao-setup/test-switches`) keep `--no-service [--autostart]` for the update tests. **The installer is a wizard since 2026-11-27** (the user: "make it like other software's installer and make it beautiful"; `queqiao-display` `setup_wizard.rs`): the steps (welcome, where to install, installing with each step listed, done) drawn as Queqiao's other windows (a blue side panel with the magpie, the name and the steps; white pages; rounded buttons). The folder is the person's choice (`install::check_folder`: a fixed drive, writable without an administrator, empty or an earlier Queqiao, room for it; a folder outside their profile gets permissions for them, SYSTEM and the administrators only), the room needed and free shown; desktop and Start menu shortcuts; an installed Queqiao keeps its folder. The install runs on a thread of its own and reports each step; a refused administrator's prompt is explained in the person's language. `--ui-picture <file>` draws every page (nothing installed), `--ui-auto` goes through them by itself (tests). Every program carries version information (publisher, description, version, copyright; `assets\icon\embed.rs`, 2026-11-27): Windows showed them with an unknown publisher, and Defender's machine learning took the agent and viewer on the test laptop for `Trojan:Win32/Bearfoos.A!ml` and quarantined them mid-session (a signature from a real certificate is the other half; the user's call). An update ends the programs running from the earlier installation, keeps it as `Queqiao.old` until the new one is in place, and puts it back if anything fails. Uninstalling removes all of it, the service too (one UAC prompt). Found by its test: the agent ended at once when it had no login or could not reach its server; it now stays in the tray, offers "Log in..." and tries again in the background (`scripts\run_m7_agent_login.ps1`). **Self-update done 2026-11-22** (`crates/queqiao-update`, tested with `scripts\run_m7_update.ps1`): the feed is two small files next to the newest installer in the latest GitHub release, `queqiao-update.json` (version, installer name, size, SHA-256) and its Ed25519 signature by the release key; every build carries the key's public half and refuses anything else, and the installer must have the manifest's size and SHA-256; only later versions are taken. Downloads use WinHTTP (system proxy and certificates, never HTTPS to HTTP, size and time limits). The agent of a per-person installation looks 2 minutes after it starts and daily (or when asked from the tray), downloads into `%LOCALAPPDATA%\Queqiao\updates`, and between sessions starts the installer with `--update` and leaves; the installer keeps the person's choices, waits for any other installer of the session, starts the new agent and watches it for 8 s (exit code 0 or 4, "left on purpose" and "another agent runs", count as started), and otherwise puts the earlier version back and starts it; the agent notes the version it installs and skips it while it is still older (no retry loop). The release key: made with `queqiao-setup release-key` (DPAPI-encrypted for the publisher, never in this repository), `queqiao-setup release` writes the signed feed. For now a test key on the build PC. With the service (its agent runs from `%ProgramFiles%\Queqiao`, where only administrators may write), the agent updates the person's own installation, then hands the manifest, its signature and the installer's bytes (not a path) to the service over its channel; the service checks all of it again with its own built-in key (signature, SHA-256, a later version than itself), writes the installer under `%ProgramData%\Queqiao\updates` (SYSTEM and administrators only) and starts it as SYSTEM with `--service-update`: the service stopped, `Queqiao` kept as `Queqiao.old`, the new programs in place, the service started, and its new agent must appear within 30 s and keep running 8 s, else the earlier programs go back (tested with `scripts\run_m7_service_update.ps1`: 0.1.0 -> 0.1.1 through the service, then a broken 0.1.2 put back). The sign-in screen's agent may not ask for updates. Still to do: a release key and code-signing certificate for real releases (the user's call), publishing releases. |
| M8 | Release checks on several real machines (NVIDIA, AMD, Intel, virtual machine, ARM64) | the full test list passes on each |
