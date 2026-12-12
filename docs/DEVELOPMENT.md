# Developing Queqiao

How the repository is laid out, how to build and check it, how the packages are made and how it is tested. For what
Queqiao does and how to use it, see the [README](../README.md); for the design, [DESIGN.md](DESIGN.md) (Windows),
[LINUX.md](LINUX.md) and [MOBILE.md](MOBILE.md); for the feature list, [PARITY.md](PARITY.md).

## Repository layout

| Folder | Contents |
|---|---|
| `crates/queqiao-core` | Shared: the viewer-agent protocol, the device-server messages, the texts in English and Chinese, test switches, process set-up |
| `crates/queqiao-capture` | Screen capture: DXGI desktop duplication on Windows; MIT-SHM on X11, the ScreenCast portal or wlroots on Wayland |
| `crates/queqiao-codec` | Colour conversion and the video encoders and decoders: NVIDIA NVENC/NVDEC, Intel oneVPL, AMD AMF, Media Foundation, OpenH264 as the fallback on the CPU; H.264, H.265 (4:2:0 and 4:4:4, 8 and 10 bits), AV1 |
| `crates/queqiao-display` | Everything on screen: the session window and presenter, the main window, the login window, the control center, the file transfer window, dialogs, the tray icon, banner and consent prompt, the privacy screen (Win32 on Windows, egui and X11/Wayland on Linux) |
| `crates/queqiao-transport` | WebRTC through str0m: ICE (with our own TURN client), DTLS-SRTP, video and Opus over RTP, a control channel and streams with flow control; the signalling interface and the server's name lookup |
| `crates/queqiao-audio` | Sound: WASAPI (Windows) or PulseAudio (Linux) capture and playback, Opus, the speakers' mute |
| `crates/queqiao-files` | File and folder transfer (offers, pieces, SHA-256, safe names), browsing the other side, the transfer list, clipboard images |
| `crates/queqiao-terminal` | Remote command lines: ConPTY or a pseudo terminal on the controlled side, a terminal window per command line on the controlling side |
| `crates/queqiao-input` | Injects the viewer's mouse and keyboard on the controlled side (SendInput; XTest, wlroots virtual devices or the RemoteDesktop portal); the clipboard |
| `crates/queqiao-portal` | The Wayland desktop portal session shared by capture and input (GNOME, KDE) |
| `crates/queqiao-account` | Client side of queqiao-server: TLS WebSocket with a pinned certificate, login (and sign-up), device list, session signalling; the saved login (DPAPI on Windows, the Secret Service on Linux) |
| `crates/queqiao-server` | Accounts (Argon2id), devices, presence and signalling over TLS WebSockets, SQLite; the STUN/TURN relay; relay servers that join it (choosing the relay per session) and a standby's live copy of the accounts |
| `crates/queqiao-service` | The optional service on a controlled computer: keeps the agent running for whoever is signed in, and one for the sign-in, lock, Ctrl+Alt+Del and UAC screens; applies updates (Windows); systemd with KMS, uinput and PAM (Linux) |
| `crates/queqiao-local` | The private channels between the service, its desktop helper and the agent |
| `crates/queqiao-setup` | The Windows installer (one signed file carrying the signed programs), uninstall, updates, and the release tools (`pack`, `release-key`, `release`) |
| `crates/queqiao-update` | The update feed: a manifest signed with the release key (Ed25519), downloads |
| `crates/queqiao-mobile` | The core of the Android and iOS apps (account, sessions, input), called through a small C interface |
| `crates/queqiao-agent` | The controlled side (the person's session) |
| `crates/queqiao-viewer` | The controlling side (the session window) |
| `drivers/queqiao-idd` | The Windows virtual display driver for Super Screen (a UMDF 2 indirect display driver in C++, its INF, the test tool `qqidd`, and `scripts/build.ps1`) |
| `mobile/android`, `mobile/ios` | The phone apps: Jetpack Compose and SwiftUI on the shared core |
| `packaging/linux` | What goes into the .deb and .rpm (files.txt), the systemd units, PAM files, desktop entries |
| `scripts` | Build, package and test scripts |
| `docs` | Design notes; `docs/images` the README's pictures |
| `research` | Design-level notes on other products and the tools that made them; no third-party code or text |

## Building

**Windows:** Rust 1.85 or later, Visual Studio Build Tools with the C++ workload and its CMake (libopus is built from
source; `scripts\check.ps1` finds Visual Studio's CMake by itself), and [NASM](https://www.nasm.us) on the PATH
(OpenH264's assembly; without it the software encoder is about 5x slower). The programs link the C runtime statically,
so they need no Visual C++ Redistributable. The virtual display driver (`drivers/queqiao-idd`) also needs the [Windows
Driver Kit](https://learn.microsoft.com/windows-hardware/drivers/download-the-wdk) of the installed SDK;
`drivers\queqiao-idd\scripts\build.ps1` builds it with cl and link alone (no WDK Visual Studio integration) into
`target\queqiao-idd`, signed with the programs' certificate. Its INF must need nothing that only newer Windows has: it
names Windows' UMDF reflector (WUDFRd) as the device's service itself, because Windows 10 has no `WUDFRD.inf` to
include (until 2026-12-04 the driver included it, and every install on Windows 10 failed with 0xE0000219 while every
test PC ran Windows 11). A test checks this (`cargo test -p queqiao-vdisplay`); try a driver or installer change on a
newly installed Windows 10 too: it has no Visual C++ runtime and no TrustedPublisher certificate store of its own yet,
and until 2026-12-04 each of them broke the first install there.

**Linux:** Rust, a C toolchain with clang, CMake, NASM and pkg-config, and the X11, Wayland, PipeWire, PulseAudio,
D-Bus and OpenSSL development packages (on Ubuntu: `tools/linux/cc4_setup.sh` lists them).

```sh
cargo build --workspace
```

Full check (formatting, clippy with warnings as errors, build, tests, every program's `--version`):

```sh
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check.ps1   # Windows
scripts/check.sh                                                        # Linux
```

The phone apps are built by GitHub Actions (`.github/workflows/android.yml`, `ios.yml`): `scripts/build_mobile_core.sh`
and `scripts/build_android.sh` for Android, `scripts/build_ios_core.sh` and Xcode for iOS. Their test results are
pushed to the branches `ci-results-android` and `ci-results-ios`.

## Packages

- **Windows:** `scripts\package.ps1 -Ship (-Server <host:port> -Pin <sha256> | -NoServer)` makes a shipping build
  (without the tests' options), signs the programs (a test certificate for now), packs them into
  `target\package\queqiao-setup-<version>.exe` and signs that. `-Server`/`-Pin` build in the account server: the login
  and sign-up pages then show no server fields. They are given at build time, not kept in this repository. Without
  them every new person is asked for a server and its SHA-256 (the v0.1.0 release's Windows installer was, until
  2026-11-30), so `-Ship` refuses to build without them unless `-NoServer` says that is meant (a self-hosted server);
  `scripts/package_linux.sh` (`--no-server`) and a release APK (`QUEQIAO_NO_SERVER=1`) do the same. The installer installs for the person
  running it into `%LOCALAPPDATA%\Programs\Queqiao` (Start menu, Settings > Apps, start with Windows), and the service
  if chosen (one UAC prompt): `--quiet [--autostart] [--service]`, `--uninstall [--quiet]`. The installer also carries
  the virtual display driver (built by `package.ps1` from `drivers/queqiao-idd`, `-NoDriver` to leave it out) and the
  certificate's public part: with the service it trusts that certificate on the machine (Trusted Root and Trusted
  Publishers: Windows refuses a driver package signed with our own certificate otherwise) and installs the driver;
  uninstalling removes both. `--install-display-driver` and `--remove-display-driver` do that step alone (as an
  administrator). It also carries the official setup of ViGEmBus, the virtual game controller bus a phone's
  controllers are played on (`packaging/windows/vigembus.txt` pins it; `package.ps1` downloads it into
  `target\third-party` once, checks its SHA-256 and signature and packs it unchanged, `-NoGamepadDriver` to leave it
  out): with the service it runs that setup silently where no such bus runs (one that runs, another program's, is used
  as it is). Uninstalling Queqiao leaves it in (Apps & features lists it on its own). `--install-gamepad-driver` does
  that step alone. And it carries VB-CABLE's package, the virtual audio cable a viewer's microphone is heard through
  (`packaging/windows/vbcable.txt` pins it; `package.ps1` downloads it into `target\third-party` once, checks its
  SHA-256 and the signatures of its setup and driver catalog, and packs the zip unchanged, always): with the service
  it unpacks it into a folder of Program Files and runs its setup silently where no virtual cable is (one that is
  there is used as it is), then puts back Windows' default playback and recording devices, which Windows moves onto
  the new cable. It notes that it put it in (`HKLM\SOFTWARE\Queqiao`, `VirtualCable`): uninstalling Queqiao removes
  it then, and an update does not put back one the person removed. `--install-virtual-cable` does that step alone.
  VB-CABLE is VB-Audio's (www.vb-cable.com), a donationware: its licence allows the package as is in an installer,
  installed silently, where the person can tell it is VB-Audio's (the installer's welcome page says so).
- **Linux:** `scripts/package_linux.sh (--server <host:port> --pin <sha256> | --no-server)` makes a .deb and an .rpm
  (`--test` for the tests' build needs neither).
- **Updates (Windows):** `queqiao-setup release-key --output <file>` makes the release key once, sealed with a
  passphrase asked twice in Windows' password dialog (PBKDF2-SHA256, AES-256-GCM; keep the file away from the build
  PC, never in this repository); its public half, printed and saved as `<file>.pub`, goes into
  `queqiao_update::RELEASE_KEY`, the only key shipping builds trust. `queqiao-setup release --key <file> --installer
  <file> --version <x.y.z> --output <folder>` asks for the passphrase and writes the signed manifest
  (`release-package` the same for a .deb, an .rpm or an .apk). Signed with the release key, a manifest names its
  installer's download address on the release, `releases/download/v<x.y.z>/<file>` (`--url` sets another, `--url ""`
  beside the manifest). `queqiao-setup release-all --key <file> --version <x.y.z> --installers <folder> --url
  <address> --output <folder> [--notes-file <file>]` signs every installer of the version found in the folder
  (`queqiao-setup-<x.y.z>.exe`, the .deb, the .rpm, `queqiao-<x.y.z>.apk`) after one passphrase, each manifest naming
  `<address><file>`. Test builds trust `TEST_KEY` instead (`release-key --dpapi`, kept on the build PC for the update tests);
  `scripts\package.ps1` and `package_linux.sh` fail if a shipping program holds it.
- **The update feed** (2026-12-05) is the shared `update` folder of the Queqiao library on the cloud drive releases are
  published to (Seafile; `queqiao_update::FEED`). Each version's installers go in a folder of their own named after it
  (`/<x.y.z>`), shared; a shared folder's file downloads at `<share>/files/?dl=1&p=/<file>`. To publish a version:
  upload its installers to `/<x.y.z>` and share that folder; `release-all` with `--url <share>/files/?dl=1&p=/`; put
  the manifests and their `.sig` files in `/update` (replacing the last version's) and in `/<x.y.z>`; then download
  each manifest and installer from the feed without logging in and compare their SHA-256. The drive answers a file it
  does not have with a web page (HTTP 200): the programs say so ("a web page came instead") rather than call it a bad
  signature. "Check for updates" opens the update window (the magpies' bridge fills as the installer comes down) and
  installs a later version by itself; the daily look installs only when updates may install by themselves. When the
  feed cannot be reached the programs ask the account server, which keeps the same files in `<data>/update/` (copy
  them there too; the programs check the signature themselves). Builds from 2026-11-29 to 2026-12-05 read the
  repository's `update/` folder (`GITHUB_FEED`) and builds before them the latest release's files: the first release
  on the cloud drive also puts its manifests there, naming the cloud drive's downloads, so they move over.
- **Android** (not the Google Play build, which Google Play updates): "Check for updates" in the device list's menu
  reads `queqiao-update-apk.json` from the same feed (`Updates.kt`), has the core check it (`queqiao-mobile`
  `update.rs`: the release key, not older than the newest seen, a later version, an .apk over HTTPS), downloads the APK,
  checks its size and SHA-256 and hands it to Android's installer, which asks the person to confirm. Its version is
  the workspace's (`versionCode` major * 10000 + minor * 100 + patch). Android installs an APK over the app only when
  both are signed with the same key. From 0.3.0 a release APK is built unsigned (`QUEQIAO_UNSIGNED=1
  scripts/build_android.sh release`, `-Pqueqiao.unsigned=true`) and signed with `apksigner` where the release key is,
  out of this repository and off the build machine: APK Signature Scheme v3 by the release keystore, with a lineage from
  the debug key that signed the releases before it (`apksigner rotate`, then `sign --lineage ...
  --rotation-min-sdk-version 28`), and v1/v2 by that debug key. So the apps installed before 0.3.0 update in place on
  every Android the app runs on (8.0 and later: 9 and later follow the lineage to the release key, 8.x takes the old
  key's v2 signature); keep signing this way, the keystore, the old key and the lineage together.

## The server

`queqiao-server init --name <its address>` makes the data folder, certificate and key and prints the certificate's
fingerprint; `queqiao-server add-user <name>` adds a user (the password on standard input) and `remove-user`,
`remove-device` take things away; `queqiao-server serve --name <its address>` runs it: accounts on TCP 47100, STUN/TURN
on UDP and TCP 3478, relayed addresses on UDP 47200-47399 (`--listen`, `--turn-port`, `--relay-ports`, `--public-ip`;
`--relay-private` also relays to private addresses, for servers on a LAN only; `--allow-signup` lets people make
accounts from the login window, at most 3 an hour from one address; `--capacity-mbps` is what the server may send in
all, 100 by default).

### Several relays and a standby

One server holds the accounts (the account server); the relayed traffic, the only heavy traffic, is spread over relay
servers that join it:

```sh
# On the account server: let relay "shanghai" join (prints its key once)
queqiao-server add-relay shanghai --data <folder> | ssh shanghai 'queqiao-server relay-key --data <its folder>'

# On the relay server: STUN/TURN only, linked to the account server (its certificate pinned)
queqiao-server relay --central <account server>:47100 --pin <its fingerprint> --public-ip <this server's address> \
    --capacity-mbps 100 --data <its folder> [--standby]
```

- Each device measures its round trip to every relay after logging in. Each session gets the relay nearest to both of
  its devices that has room, with the next two as backups: a relay that does not answer while the session is set up
  is left for the next one. Relays report their load every 2 s, and one nearly full shares its capacity fairly
  between its sessions. `remove-relay <name>` takes one out at once; `relays` lists them.
- A relay checks the relay passwords itself (the account server makes them with that relay's key) and is told of every
  password that was revoked (a logout, a removed device, a new account password).
- `--prefer-tcp` is for a relay whose provider sends UDP from it by a slower route than TCP. Its sessions' programs
  reach it over TCP (TCP 3478 must be open), both ends on it, and it relays only between its own allocations, so none
  of its traffic leaves as UDP. It goes only to sessions whose two programs can do so (programs from 2026-12-01 on).
- On the standby, run `queqiao-server init --data <its folder>` and verify its certificate fingerprint through the
  administrative connection. On the account server, run
  `queqiao-server approve-standby <relay-name> <IP:accounts-port> <certificate-SHA-256> --data <primary folder>`.
  This grants access to account replication and publishes that exact fallback address and certificate to clients.
  Upgrade the standbys and account server, then explicitly approve each intended standby. Old relay advertisements
  have no administrative approval. Confirm a complete synchronized copy before relying on automatic takeover.
  Reissuing a relay key clears approval. Reapprove the new key after verifying the node and its certificate.
  `queqiao-server revoke-standby <relay-name> --data <primary folder>` stops new replication batches and removes
  the address from subsequent primary welcomes. A batch already in flight and previously copied data can remain.
  When retiring a standby, also stop its candidate service and remove its address and pin from all witness relays'
  `--central` configurations. A disconnected witness or candidate retains its last local configuration.
- `--standby` also keeps a live copy of the accounts in its folder: a full copy first, then each change as it is made
  (a change log written by triggers, so the command-line tools' changes are in it too; the operator's settings too).
  The programs are told of the standby and keep it with their login. To make it the account server by hand: stop its
  relay (and the old account server, if it still runs) and run `queqiao-server serve` on its folder. Saved logins work
  there as before; relays given it as a second `--central`/`--pin` link to it.
- Automatic failover (`queqiao-server failover on [--voters <name,name...>]` on the account server, off until set;
  `crates/queqiao-server/src/failover.rs`): the relay servers are the witnesses. Each is linked to one account server
  at a time, the first of its `--central` list that takes it (every relay lists them in the same order; a standby
  skips itself), and while linked to a later one it tries the earlier ones again every 15 s. A standby takes relays on
  its accounts port (programs fail there in the TLS handshake while it does not serve). The account server serves
  while a majority of the voters (every relay by default) was linked to it within the last 60 s; without, it is fenced:
  it closes the programs' connections and refuses new ones (they try the standbys), until it has held a majority again
  for 90 s. A standby with a full copy that has held a majority for 150 s asks those relays to promise it the next
  term, and with a majority of promises takes over: it keeps the term, the relays keep it too (they link to no server
  of a lower term after), and it runs `serve` on its copy with its relay options, its accounts port, and
  `--allow-signup` / `--relay-name` when given to its `relay` command; it starts so from then on. A relay counts only
  once its link has held 15 s, so none counts at two servers at once. The old account server, when it is back, hears
  of the new term from a majority of the current voters. Each report is authenticated with the current relay key and
  both handshake nonces. Older relays can still carry traffic but do not provide these reports. Upgrade a majority of
  the voting relays before enabling automatic failover. A superseded primary never serves again (make it a standby
  of the new one). Copy the account server's
  `update` folder to each standby's folder, so a standby that takes over hands out updates. `failover on` checks that a
  majority of the voters is linked with this version (`--force`: anyway). Without `--voters`, every relay of the server
  votes, so `add-relay` and `remove-relay` change how many are needed.
- `queqiao-server status [--hours <n>]` (account server or standby): what it wrote the last minute (`status.json`; a
  line a minute in `status.log`, about two weeks): programs online, logins in the last minute (with a password,
  resumed, new accounts, refused), CPU and memory of the server and of each relay (relays send theirs with their
  load), each relay's rate, and alerts (CPU over 70 % for 5 minutes, under 15 % memory free, a relay over 70 % of its
  capacity, silent for a minute or not linked, failover not serving), logged as `ALERT:` when one starts.
- `queqiao-server own-relay last` puts the account server's own relay after every other with room (its bandwidth kept
  for the accounts and the signalling); `normal` (the default) ranks it as any other.

## Tests

Programs that capture the screen or show windows must run in the signed-in person's session, not over SSH:
`scripts\run_in_session.ps1 -Exe <full path> -Arguments '<arguments>'`.

| Script | What it runs |
|---|---|
| `scripts\run_m2_local.ps1`, `scripts/run_m2_linux.sh` | A viewer and an agent by IP address, with the input test (`queqiao-viewer --listen <ip:port>`, `queqiao-agent --connect <ip:port>`) |
| `scripts\run_tabs_local.ps1` | The session window's screen tabs on one Windows PC with Queqiao's display driver: a virtual screen added, shown, put in a window of its own (its floating bar there seen on top; its own control center opened there, an opacity of its own chosen, a session setting chosen there coming back checked; that screen's resolution changed there and back; the session's picture size 720p reaching that window; full screen on and off), back, and taken away (`queqiao-viewer --screen-tabs-test`). With `-ActualSize`: the window made smaller than the picture, actual size (1:1) chosen (the picture cropped, scroll bars beside it), the bottom bar's thumb dragged and its track clicked (the part shown moves, nothing goes to that PC), then fitted again (`queqiao-viewer --actual-size-test`) |
| `scripts\run_gamepad_local.ps1` | Game controllers end to end on one Windows PC with ViGEmBus: the viewer plays the controller test (`--gamepad-test`) to an agent by IP address, and `examples/gamepad_probe --watch` checks that XInput shows each state as sent (`gamepad_probe` alone plays two controllers through the agent's code and reads them back) |
| `scripts\run_m3_local.ps1`, `scripts/run_m3_linux.sh` | The account mode with a server of its own: sessions, consent, the login window and device list, the main window, codecs |
| `scripts\run_m4_local.ps1` | Adds a session forced through the relay (`--force network:relay`), helping (a code, a link, a fixed code), two sessions at once, a new account |
| `scripts\run_m5_service.ps1`, `scripts\run_m5_logon.ps1` | The service and the sign-in screen (on a test PC) |
| `scripts\run_m7_setup.ps1`, `run_m7_update.ps1`, `run_m7_service_update.ps1`, `run_m7_agent_login.ps1` | The installer, updates, the login from the tray |
| `scripts/run_login_linux.sh` | The one login form: a new name makes the account, a wrong password is refused, the right one logs in |
| `scripts/run_takeover_linux.sh`, `scripts\run_takeover_windows.ps1` | One device controls a computer at a time: busy, Take Control, Disconnect |
| `scripts/run_relays_linux.sh` | Two relay servers joined to an account server: a wrong key and an unknown relay refused, both ends of a session on the same relay, the next one when it does not answer, a relay taken out |
| `scripts/run_turn_tcp_linux.sh` | TURN over TCP and the choice of relay: a relay that prefers TCP and relays over UDP; both ends on the TCP relay over TCP, relaying inside it; a pair with a program that cannot (`tcp:off`) goes over UDP; the viewer's switches during a session (to the TCP relay, to a UDP relay that joined after the agent logged in, back to automatic), the agent following; the round trips measured again and ranked with |
| `scripts/run_standby_linux.sh` | A standby's copy of the accounts: a full copy, then a new user as a change; the standby made the account server, and logins falling back to it |
| `scripts/run_failover_linux.sh` | Automatic failover with an account server, a standby and three relays (about 10 minutes, the real times): `failover on` once the voters are linked; two relays stop, the account server is fenced (no login anywhere) and serves again when they are back; it stops, the standby takes over in term 1 and a user added just before logs in through it; started again, the old one is superseded and never serves |
| `scripts/run_android_e2e.sh`, `scripts/run_ios_simulator_smoke.sh` | The phone apps against a server and an agent (in CI) |

Checks of one machine's capture and encoders (release builds in `target\release\examples`): `scripts\run_probes.ps1`,
`scripts\run_codec_probes.ps1` (encode/decode round trips, also over SSH), `scripts\run_loopbacks.ps1` (the whole loop
in a window, with each stage's delay). Fallback paths can be forced with `QUEQIAO_FORCE`, for example
`encode:software`, `convert:cpu`, `adapter:warp` (probes take `force=...`).
