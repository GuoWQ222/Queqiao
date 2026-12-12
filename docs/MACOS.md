# Queqiao on macOS: design (draft 1, 2026-11-30)

The user, 2026-11-30: bring Queqiao to macOS with the same functions as Windows and Linux. A Mac can be controlled (the
agent) and can control other computers (the viewer). This document says how, as docs/LINUX.md does for Linux: what is
shared, what each feature becomes on macOS, the permissions, the process layout, packaging and testing. Each part of
the port fills in its own section; parts marked *(to come)* are written by the part that builds them.

## Principle: one Queqiao, one more platform layer

The same as on Linux: the session logic (accounts, signalling, the transport, bitrate control, the protocol, clipboard
and file transfers, help sessions, consent, the lock screen's password gate, history) is shared; only the layer that
touches the machine differs. Each platform-bound crate gets `#[cfg(target_os = "macos")]` modules beside the Linux ones,
with the Linux module's public API (the contract the shared code compiles against). A Windows or Linux viewer controls
a Mac and the other way round with the same protocol (keys are mapped on each side: the macOS key-code table in
queqiao-input's scancode.rs).

Targets: macOS 12.3 or later for everything (ScreenCaptureKit), down to macOS 11 where a fallback is cheap; Apple silicon
and Intel (`aarch64-apple-darwin`, `x86_64-apple-darwin`), one universal package. Bindings: the objc2 crates (objc2 0.6,
the framework crates 0.3) and libc; Apple's private interfaces (the lock, virtual displays, display modes) are looked
up at run time and a feature that cannot find them says why instead of failing.

AppKit wants the program's main thread: on macOS the agent's and the viewer's `main()` hand the main thread to the
event loop (queqiao-display's main loop) and run the program on a thread of their own.

## Each feature on macOS

| Area | Windows | Linux | macOS |
|---|---|---|---|
| Screen capture | DXGI Desktop Duplication | X11 / the ScreenCast portal / KMS | ScreenCaptureKit (12.3+), CGDisplayStream before it *(to come: media)* |
| Encode, decode, show | MF, NVENC, oneVPL, AMF, OpenH264; D3D11 | NVENC, VA-API, OpenH264; CPU drawing | VideoToolbox (H.264, H.265), Metal *(to come: media, viewer)* |
| Input injection | SendInput | XTest, the portals, uinput | CGEvent posted to the system's input stream (Accessibility) *(to come: input)* |
| Sound, microphone to the controlled PC | WASAPI; a virtual cable | PulseAudio / PipeWire; a null sink | ScreenCaptureKit's audio; Core Audio; Queqiao's own virtual microphone (an AudioServerPlugIn the service installs) *(to come: input/sound)* |
| Clipboard | text, images, CF_HDROP | X11 selections, data-control | NSPasteboard *(to come: input)* |
| Windows, tray, notices | Win32, GDI | egui, StatusNotifierItem | AppKit main loop, a menu bar icon *(to come: viewer)* |
| Super Screen, virtual screens, resolution, privacy screen | the display driver | GNOME's virtual monitor | CGVirtualDisplay, CG display configuration *(to come: displays)*. Super Screen's scale: 100 % and 200 % (HiDPI) at the viewer's size; a scale between (or above) as macOS' scaled resolutions: a HiDPI mode of the points that scale gives, drawn at twice them (150 % of 3840 x 2034: 2560 x 1356 points at 5120 x 2712) and captured at the viewer's size. Tested from a 4K viewer at 150 % (2026-12-06) |
| Files | Downloads\Queqiao | XDG download folder + /Queqiao | `~/Downloads/Queqiao`; received files carry the system's own download mark (`com.apple.quarantine`), as Windows' Internet zone: Gatekeeper checks a received program before it first runs. Delete protection covers macOS' own folders (/System, /Library, /Applications, /private, /Volumes) and mounted drives |
| Command lines | ConPTY | a PTY with the login shell | a PTY with the account's login shell (zsh by default), started as a login shell as Terminal.app starts it (launchd's PATH lacks the person's). A Mac viewer shows each in Terminal.app, through a one-time `.command` file in the private runtime folder (no permission to control Terminal needed) |
| Lock now | LockWorkStation | logind | the system's own lock (`SACLockScreenImmediate` in the private login framework, looked up when needed) |
| Lock state | WTS session flags | logind's LockedHint | the window server's session (`CGSessionCopyCurrentDictionary`, `CGSSessionScreenIsLocked`); changes heard from the `com.apple.screenIsLocked` / `screenIsUnlocked` distributed notifications |
| The lock screen's gate | Windows' password (LogonUserW) | PAM | Open Directory (`ODRecordVerifyPassword`, the authentication node): by the service where it runs (it counts wrong ones for all agents), else by the agent for its own account; the account's own devices are not asked: they see the lock screen and type the password there ("The lock screen", below) |
| Restart | InitiateSystemShutdownEx | systemd | the service (root): `shutdown -r` after the same 10 s; shutting down the same way (the protocol has no command for it yet) |
| Keep awake | Super Screen keeps the display on | | during a session a power assertion (no idle sleep); at its start the display is woken as by a person (`IOPMAssertionDeclareUserActivity`). The setting "keep this Mac awake: never / always / on the power adapter" is the system's sleep timer, set by the service with pmset (and put back) |
| Start at sign-in | Run key | XDG autostart | the package's LaunchAgent (every account, and the login window); the person's choice is a mark in their Queqiao folder that launchd's start obeys. Without the package: a LaunchAgent of their own |
| Service, sign-in screen | Windows service (SYSTEM) + desktop helper | systemd service + desktop helper (KMS, uinput) | a LaunchDaemon (root) for what needs root; the agent itself at the login window (a LaunchAgent for the LoginWindow session runs as root there). No desktop helper: the agent captures and controls the lock screen and the login window itself |
| Settings secrets | DPAPI | Secret Service | the login keychain (through the system's `security` tool: below), else a key file readable by the person only |
| Paths | %APPDATA%\Queqiao | ~/.config/queqiao | `~/Library/Application Support/Queqiao` (settings, logins), `~/Library/Logs/Queqiao/crashes`, the user's private temporary folder for the lock and sockets, `~/Library/Caches/Queqiao/updates` |
| Languages | Windows' display language | LANG | the first of the person's preferred languages (System Settings) |
| Wake-on-LAN check | powercfg, driver keys | ethtool, sysfs | "Wake for network access" (pmset's `womp`) and the Ethernet ports networksetup lists; the cards' MAC addresses from getifaddrs |
| Security software | named when it blocks the sound | none | none |
| Self-update | signed manifest + installer | the .deb / .rpm by the service | the .pkg (`queqiao-update-pkg.json`, the same release key): offered to the person first ("Download and install"), the person's agent downloads and checks it, the service checks it again and installs it with `installer -pkg` in a session of its own, and puts the earlier package back if the new service does not run. Tested on a Mac with macOS 27 on 2026-12-06: 0.2.9 to 0.3.0 from a feed on the Mac, signed by the release key; offered two minutes after the agent started, running 4 s after "Download and install", the permissions kept (the same certificate), one copy of the package left (the one kept for putting back). Then 0.3.0 to a 0.3.1 whose service ends at once: three minutes later 0.3.0 was put back and ran, and 0.3.1 was not offered again |

The session window's "Actual size (1:1)" shows the picture at its own pixels in the window as it is, with scroll bars
drawn by the presenter (Metal, or the CPU) in the same pass as the picture; a thumb dragged, a click on a track and the
wheel or a trackpad over a bar move the part shown, and nothing of that goes to the remote PC.
`scripts/run_macos_viewer_smoke.sh` checks it on GitHub's runner: `queqiao-viewer --actual-size-test` with Metal and
with the CPU; the test must pass and the saved window pictures must show the bars.

The Metal presenter draws from the session's thread, which has no run loop, so it commits its changes to the layer
by hand (`CATransaction::flush` after a new drawable size and after each picture). Without that, every picture was
drawn and presented and the window still stayed black on a real Mac (macOS 27, 2026-12-06): the first change to the
layer opened an implicit Core Animation transaction on that thread that nothing ever committed. The smoke test's
"not black" check now looks at the middle of the window only, because the title bar's text alone had passed it.

The Mac viewer sends the Mac's own game controllers as the Windows viewer sends XInput's: the GameController
framework's extended gamepads (up to 4, each keeping its slot while connected) read about 250 times a second while the viewer is
the active app; another app in front lets go of everything on the remote PC.

A trackpad's pinch in the Mac viewer goes to the remote PC as Windows' touchpads send theirs to the programs there:
Ctrl held while it goes on and a wheel notch for each 15 % of growth or shrinking (mac_keys.rs `Pinch`); browsers,
Office and the like zoom. Ctrl is not pressed again where the person holds Control already.

A phone's "Screen touch" works on a Mac as its mouse and trackpad would (a Mac has no touch screen):
`queqiao-input` touch_gestures.rs turns the fingers into actions and touch_mac.rs posts them through the injector. One
finger is the pointer (a tap clicks, a move drags, held still 0.7 s the right button); two fingers moved together are a
trackpad's continuous scroll (pixels, with its began/changed/ended phases, the content following the fingers), spread
or pinched the magnify gesture, turned the rotate gesture (Quartz gesture events: type 29 with the HID type, value and
phase fields, which are not in the public headers; WebKit's test tools name them), each with the pointer moved between
the fingers first; a quick two-finger tap clicks the right button. `scripts/run_macos_e2e.sh` has the phone core send a
scroll, a pinch and a turn and checks the test window's log for them (MACOS_TOUCH_PASS; not deciding the run until it
has passed on GitHub's runner).

## Permissions (TCC)

macOS asks the person before a program may record the screen, control the mouse and keyboard, use the microphone or
read the person's folders. Queqiao checks each before use and says precisely what is missing:

- **Screen Recording** ("Screen & System Audio Recording"): required to be controlled. The agent checks it
  (`CGPreflightScreenCaptureAccess`) and asks once with the system's prompt (`CGRequestScreenCaptureAccess`). A grant
  takes effect only in a process started after it, so the agent also asks a fresh copy of itself
  (`queqiao-agent --permission-probe`): granted there but not here means "granted, not in effect yet", and the agent
  that launchd keeps alive restarts itself between sessions (exit code 5) to put it in effect.
- **Accessibility**: the viewer's mouse and keyboard (`AXIsProcessTrustedWithOptions` with the prompt); in effect at
  once. Without it the session still shows the screen.
- **Microphone** (the viewer sends it), **Input Monitoring** (the viewer's system shortcuts), **Files and Folders /
  Full Disk Access** (file transfer without a question each time): *(to come: viewer, input)*.

What each viewer is told, instead of a session that just fails:

- the session is refused with "Queqiao may not record that Mac's screen: allow it there in System Settings > Privacy &
  Security > Screen & System Audio Recording", or "allowed but not in effect yet: Queqiao restarts there now, connect
  again in a few seconds" (or "quit Queqiao there and open it again" where launchd does not keep it), or "no display is
  connected to that Mac";
- "control by this account's devices is turned off on that PC" (shared with the other systems);
- a session without Accessibility starts with the notice "Queqiao may not control that Mac's mouse and keyboard: allow
  it there in System Settings > Privacy & Security > Accessibility".

macOS ties these permissions to the program's signature. Signed ad hoc, each build is a new program and they must be
granted again after every update; `scripts/package_macos.sh --sign <identity> [--keychain <file>]` signs every
program with one certificate instead (its designated requirement: the identifier and that certificate's leaf), so an
update signed by the same certificate keeps them. A self-signed code-signing certificate is enough for that (the Mac
that builds the packages keeps one in a keychain of its own, never in the repository); a Developer ID would also spare
the first opening's warning. After a change of signature (the first build signed with the certificate after ad hoc
ones, or any ad hoc rebuild) the old entries stay in the lists, switched on, but macOS no longer counts them for the
new program (tccd: "Failed to match existing code requirement") and turning them on again does nothing: the agent
notes its designated requirement at each start (`signature.txt` in its folder) and, when it changed, resets Queqiao's
own entries once (`tccutil reset All com.queqiao.mac`) so that the checklist puts fresh ones in the lists.

The main window's **Settings > System permissions** is the checklist: each permission with its signal (a pill with a
coloured dot and word: green allowed, red needed and not allowed, amber optional and not allowed, grey where macOS
does not say) and, while not allowed, "Open...", which asks the system and opens its list in System Settings (each
button has an egui id of its own: with their words as the id, only the last one could be clicked), and **Allow all...**,
which opens the lists still missing one after the other (Accessibility, Input Monitoring, Microphone, then Screen
Recording; Full Disk Access is optional) and goes on to the next once Queqiao is on in the one open (read every 2 s).
While Screen Recording or Accessibility is missing the agent opens the checklist by itself at start, instead of the
system's prompts one after another (the user, 2026-12-06: "dealing with them one by one is exhausting"). Screen
Recording takes effect only in a new process: while the checklist shows it missing, the agent asks a fresh copy of
itself every 2 s, and once it is allowed there the agent restarts (launchd starts it again; nobody is controlling,
since sessions run in its loop) and opens the checklist again, every line ticked.

## Process layout

| Piece | Runs as | Started by | Does |
|---|---|---|---|
| `Queqiao.app/Contents/MacOS/queqiao-agent` (the app's program) | the person, in their session | launchd: `/Library/LaunchAgents/com.queqiao.agent.plist`, LimitLoadToSessionType Aqua and LoginWindow, KeepAlive unless it quits with 0 | the menu bar icon and main window, the account, sessions: capture, input, sound, clipboard, files, command lines; connects to the service's socket |
| the same, at the login window | root | the same LaunchAgent in the LoginWindow session | the agent for the login window: the device the person handed over comes from the service; asks the password of the one who set it up; leaves a notice for the next person to sign in |
| `queqiao-viewer` | the person | the agent's main window, a `queqiao://help/...` link | controlling other computers |
| `queqiao-service run` | root | launchd: `/Library/LaunchDaemons/com.queqiao.service.plist`, KeepAlive, AbandonProcessGroup | restart and shutdown, "keep this Mac awake" (pmset), the virtual microphone (copied into `/Library/Audio/Plug-Ins/HAL`, Core Audio restarted), updates (`installer -pkg`), password checks (Open Directory, at most 10 wrong in 15 minutes for all agents), the device for the login window |

The agents and the service talk over a Unix socket, `/var/run/queqiao/service.sock`, in a folder only root may change
(crate queqiao-local, `socket_unix.rs`, with the pipes' framing and messages). Each side learns who the other is from the
system, never from what it says: the agent checks that the socket's other end is root; the service checks the peer's
process (`LOCAL_PEERPID`, its program by `proc_pidpath`: it must be the agent beside the service in the app, which only
root may change) and user (`getpeereid`), and whether that user is the console's owner (the person at the Mac's screen)
or root at the login window. Restart, shutdown and the sleep setting are for the person at the screen; the device for
the login window is handed over or taken back by the person who set it up only (as on Windows and Linux); a password
is checked for the peer's own account, or at the login window for the one who set it up. No setuid helpers.

## The lock screen

As on Windows and Linux (2026-12-06, the user: "keep capturing a locked Mac and let the viewer click there"), a device
of the account sees a locked Mac's lock screen and the login window as any screen and works them with its mouse and
keyboard: no Queqiao password first. The agent runs in the person's own session, where the lock screen is drawn, so its
capture goes on; on macOS 13 and earlier it captures through CGDisplayStream while the Mac is locked (ScreenCaptureKit
before macOS 14 may not show the lock screen) and through ScreenCaptureKit again once it is unlocked (queqiao-capture's
`set_screen_locked`, from the window server's lock state). Input goes as at any time: Quartz events posted at the HID
level, which reach the lock screen's password field. Someone helping from another account still waits for the person
at the Mac (the gate, `PasswordReason::OnlyTheOwner`). Queqiao no longer types or fills in a Mac's password for the
viewer (the user, 2026-12-06: the person types it at the lock screen they see).

Tried on a real Mac (2026-12-06, macOS 27 on Apple silicon, ScreenCaptureKit) with `LOCK_TEST=1
scripts/run_macos_e2e.sh` started from Terminal (which had Screen Recording and Accessibility): after "lock now" the
pictures went on (621 frames in 13 s; the lock screen's moving wallpaper), they showed the lock screen with its
password field, three letters typed by the viewer showed as three dots there and three Backspaces took them back. Not
yet tried: macOS 13 and earlier (CGDisplayStream while locked), the login window.

## Packaging

`scripts/package_macos.sh` (on a Mac; CI runs it): one release build per architecture (macOS 11 as the deployment
target; OpenSSL built by the script from the source the openssl-src crate carries, with /usr/local as its prefix and no
engines or modules, linked into the programs: a Mac has none of its own), made universal with lipo, into `Queqiao.app`:
the agent (the bundle's executable, a menu bar app: LSUIElement), the viewer and the service in Contents/MacOS
(ScreenCaptureKit linked weakly, checked: they start on macOS 11); Info.plist with the usage descriptions (microphone,
Downloads, Desktop, Documents), the `queqiao` URL scheme for help invitations, game controllers; the icon (Queqiao.icns
from assets/queqiao.ico); the virtual microphone (`QueqiaoMicrophone.driver` from
drivers/queqiao-mac-mic/scripts/build.sh, `--microphone`), which the service checks (its signature) and copies into
`/Library/Audio/Plug-Ins/HAL` when a viewer first sends its microphone; `uninstall.sh`. Everything is signed ad hoc with
the hardened runtime and the microphone entitlement (packaging/macos/entitlements.plist). pkgbuild makes the component
(the app not relocatable), productbuild the package for both architectures and macOS 11 or later:
`Queqiao-<version>.pkg`. Its scripts stop the running Queqiao (the service, each signed-in person's agent, the viewers)
before the files change, then bootstrap the service in the system domain and the agent in the console user's gui domain,
and open the app for that person (they see what to allow).

As on Windows and Linux, a package for people has the account server built in (`--server HOST:PORT --pin SHA256`), or
says it is meant without one (`--no-server`); `--test` builds the tests' package. The script checks that the shipping
programs hold nothing of the build machine, hold the release key and not the test key, and have the server asked for.

`sudo /Applications/Queqiao.app/Contents/Resources/uninstall.sh` removes everything the package and the service put in
place (the launchd jobs, the app, the microphone, the service's state and logs, the sleep settings put back, the
receipt); each person's own settings stay unless `--all`.

## Testing

There is no Mac to log in to; GitHub's macOS runners (Apple silicon) test it (`.github/workflows/macos.yml`; results,
logs and pictures on the branch `ci-results-macos`, readable without a token):

- **check**: formatting, clippy with warnings as errors (the shipping programs; the whole workspace with the test
  options), the unit tests, every program's `--version`, for `aarch64-apple-darwin`;
- **package**: the universal package (the `x86_64-apple-darwin` build included) without a server (the runner's only),
  installed on the runner, then checked: the service runs (launchd, its socket and status), the agent runs in the
  runner's session and has connected to the service, the programs are universal and signed with the hardened runtime
  and the entitlement; then `uninstall.sh`, after which nothing is left (`scripts/run_macos_pkg_test.sh`);
- **probes**: each part's own probes on the runner, not failing the run yet: media (scripts/run_media_probes_macos.sh),
  input (`mac_input_probe --require`), sound (`mac_sound_probe`), virtual screens and Super Screen
  (`mac_vdisplay_probe --super`), the virtual microphone built, installed and heard (`cable_probe auto`), the viewer's
  smoke test (scripts/run_macos_viewer_smoke.sh);
- **e2e**: a queqiao-server, the macOS agent logged in to it capturing the runner's screen, and the mobile core's
  viewer probe: pictures arrive (one decoded into an image), a click and typing reach a test window
  (scripts/macos_test_window.swift), files go both ways, sound packets are counted; where the macOS viewer builds, it
  runs against the agent by address (the input test, the clipboard both ways, a picture of its session window)
  (`scripts/run_macos_e2e.sh`).

Permissions on the runners: GitHub's macOS images grant Screen Recording, Accessibility and others in the system's TCC
database to their own tools, among them the runner's agent (`/opt/hca/hosted-compute-agent`), and pre-approve its screen
capture for macOS 15's recurring "bypass the private window picker" alert (the runner-images repository,
images/macos/scripts/build/configure-tccdb-macos.sh). macOS asks for the *responsible* process, which for everything a
job's shell starts is that agent: the Queqiao agent started by the test has both. The images also keep System Integrity
Protection off with the system TCC database writable; the test adds rows for the agent's and the viewer's own paths
the same way, for when the program is its own responsible process (a launchd job), and prints what the agent itself
sees (`--permission-probe`).

Not tested there: the login window (the runner's account signs in by itself), the lock screen, Intel
Macs (the x86_64 build is only built), real sound devices, macOS before 15.

## Play a remote controller on the Mac

Queqiao uses the signed OpenJoystickDriver app to publish up to four virtual Xbox controllers. On macOS 13 or later
(Intel or Apple silicon), get the notarized DMG from the [OpenJoystickDriver releases](https://gitlab.com/xte/openjoystickdriver/OpenJoystickDriver/-/releases),
put OpenJoystickDriver 0.7.1 or later in `/Applications`, open it, complete its setup and enable virtual gamepad output.
Reconnect the viewer. A button or stick movement on the viewer creates a controller on the Mac. Disconnecting the
controller or closing the session removes it. Rumble is not forwarded. The iPad session's Peripherals page shows
whether the Mac can accept controllers and links to the driver when setup is needed.

On a Mac with the driver running, `cargo run -p queqiao-input --example gamepad_probe` creates a controller through
Queqiao and reads its buttons, sticks, trigger, release and removal through Apple's GameController framework.
The last line is `GAMEPAD_PASS` when all checks succeed.

The host uses OpenJoystickDriver's bundled `ojd` command-line interface. The app holds the virtual HID entitlement.
Queqiao needs neither an extra command-line tool symlink nor a change to macOS security settings.

## What only a real Mac or Apple can settle

- The lock screen (above): shown and typed into on macOS 27 (2026-12-06); macOS 13 and earlier (CGDisplayStream while
  locked) not yet. The CI runners cannot try it (their account never locks): `LOCK_TEST=1` is for a Mac someone
  unlocks afterwards.
- ScreenCaptureKit is used from macOS 12.3; on 12.3 to 13 it may be worth capturing with CGDisplayStream at all times
  (IOSurface frames; no windows left out of the picture then), keeping ScreenCaptureKit for 14 and later, should those
  versions show stalls.

## Order of the work

1. The platform layers compile on macOS behind the Linux API; the agent and service (this part), media, input and
   sound, the viewer and main loop, displays, each in its area; CI as above.
2. The e2e test passes on the runners: pictures, input, files, clipboard, sound.
3. On a real Mac: the permissions flow, the lock screen, the login window, updates, the virtual
   microphone, Super Screen.
4. A Developer ID signature and notarization (permissions kept across updates, no Gatekeeper warning on first open).
