# Queqiao on Linux: design (draft 1, 2026-11-24)

The user, 2026-11-24: "design and invent the code for linux system ... Same function and feature as Windows", developed
on the Linux build machine (Ubuntu 22.04). This document says how: what is shared with Windows, what each platform feature becomes on
Linux, the security choices, what can be tested where, and the order of the work.

## Principle: one Queqiao, two platform layers

The session logic (accounts, signalling, the transport, bitrate control, the protocol's commands, clipboard and file
transfers, help sessions, consent, history) is the same program on both systems. Only the layer that touches the
machine differs: capture, encode, decode, showing pictures, input, sound, the clipboard's formats, windows and the
tray, the service and the installer. A Windows viewer controls a Linux PC and the other way round, with the same
protocol; nothing in it is Windows-only today (scancodes are mapped on each side, see Input).

Two programs that only look alike would drift apart, so the work is a refactor, not a copy:

- Each platform-bound crate gets `windows/` and `linux/` modules behind one API (`#[cfg(windows)]`,
  `#[cfg(target_os = "linux")]`). The Windows code moves, it does not change.
- Pictures travel as a platform `Surface`: on Windows a Direct3D 11 texture (as now); on Linux a DMA-BUF (Wayland
  capture, VA-API), a CUDA buffer (NVENC/NVDEC), or memory (X11 capture, software codecs). The session code passes
  surfaces along and never looks inside; each encoder, decoder and presenter says which kinds it takes, and a
  converter fills the gap (GPU first, CPU as the fallback, as on Windows).
- The agent's and viewer's session loops move out of their `main.rs` into shared modules that call the platform API;
  `main.rs` keeps start-up and the platform's own pieces.
- Windows is checked after every step (the test laptop: `check.ps1`, then the M4 sessions), so the refactor costs nothing
  there.

Already portable (no change, or paths only): `queqiao-server`, `queqiao-core` (protocol, STUN, invitations; paths
in `platform.rs`), `queqiao-account` (TLS, keys; DPAPI -> see Settings), `queqiao-transport` (str0m, QUIC, FEC,
flow; the interface list and one timer call are Windows), `queqiao-local`, `queqiao-update` (the feed, signatures),
`queqiao-files` (transfers; the clipboard's file list and compression flags are Windows), OpenH264 and Opus.

## Each feature on Linux

| Area | Windows | Linux |
|---|---|---|
| Screen capture | DXGI Desktop Duplication | X11: MIT-SHM (`xcb-shm`), damage from XDamage, pointer from XFixes. Wayland: GNOME's own screen cast, else the ScreenCast portal + PipeWire (DMA-BUF kept on the GPU for NVENC where the desktop gives it, else memory; the pointer as metadata where the portal offers it, else in the pictures). Without a session (sign-in screen, the service): KMS/DRM framebuffer capture (root) |
| Screens | DXGI outputs | XRandR monitors; Wayland: one portal stream per chosen monitor |
| Colour conversion | D3D11 video processor | NVENC takes RGB itself; VA-API's video processor (VPP); a Vulkan compute shader; CPU fallback |
| Encode | Media Foundation, NVENC, oneVPL, AMF, OpenH264 | NVENC on CUDA (same API as on Windows, CUDA device instead of D3D11), VA-API (Intel and AMD: H.264, H.265, AV1 where the GPU has them), OpenH264 |
| Decode | MF, NVDEC, oneVPL, AMF | NVDEC on CUDA, VA-API, OpenH264 (H.264), dav1d (AV1, software); H.265 in software is left out (patents: hardware only, as on Windows) |
| Showing pictures | D3D11 swap chain, video processor, NVDEC shader | The GPU: OpenGL 3.3 through EGL (loaded at run time) drawing the YUV planes with our shader into a child window over the picture; NVDEC's pictures fill its textures on the GPU (CUDA's OpenGL interop), the others are uploaded. Else (no EGL, a software renderer, QUEQIAO_PRESENTER=cpu) the CPU's BT.709 conversion and scaling (yuv.rs, as Windows' CPU path) into an MIT-SHM image. Next: VA-API's pictures imported as DMA-BUFs without a copy |
| Windows, forms, main window | Win32 and GDI | The session window: X11 through x11rb, a connection and window per session thread as on Windows (winit allows one event loop per process, which would not let sessions run on threads of their own); on Wayland through XWayland. Forms, the main window, prompts, the banner and the session bar: egui (eframe, OpenGL) on one GUI thread, as the agent's UI thread on Windows (same pages and texts as on Windows). Its loop is ended before the agent or the viewer exits (queqiao_display::end_windows): exiting while it drew crashed NVIDIA's EGL for Wayland (2026-12-03, GNOME 46 on an RTX 5090) |
| Tray | Shell notify icon | StatusNotifierItem (KDE, Ubuntu's GNOME with its AppIndicator extension); without one, the main window stays open instead |
| Notices | Toasts of Queqiao's own (its app ID, name and logo, a bold heading; an account notice has "Change password" and "It was me" buttons; a click opens the main window), the tray balloon when they fail | org.freedesktop.Notifications through notify-send: Queqiao's icon and name, the heading as the summary, an account notice critical |
| Input injection | SendInput | X11: XTest. Wayland: the compositor's virtual pointer and keyboard (wlroots), else the RemoteDesktop portal (GNOME, KDE: its notify calls, in the session that also gives the picture). The service and the sign-in screen: uinput (root) |
| Keys | Windows scancodes | The protocol keeps Windows scancodes; Linux maps them to and from evdev key codes (one table, tested both ways) |
| Ctrl+Alt+Del | The service's SAS | Has no meaning on Linux: the menu item is left out when that PC is Linux; lock and switch user are offered instead |
| Shortcuts to the remote (Super, Alt+Tab) | Low-level keyboard hook | X11: grab the keyboard while the window has focus. Wayland: the keyboard-shortcuts-inhibit protocol (GNOME, KDE, wlroots) |
| Game mouse | Raw input, clipped cursor | Relative pointer + pointer constraints (Wayland), XInput2 raw motion + grab (X11) |
| System sound | WASAPI loopback | PulseAudio / PipeWire: the default sink's monitor source |
| Sound out | WASAPI | PulseAudio / PipeWire |
| Mute that PC's speakers | Endpoint volume | The sound moved, not muted: a PulseAudio monitor follows its sink's mute (measured: muted, the capture got silence), so the streams (and what starts meanwhile) go to a null sink whose monitor is captured; moved back after. Moved too when the sink's own switch is on already (the person's mute, or one Queqiao left), which stays on, or goes off when the mute was Queqiao's |
| Microphone to the controlled PC | A virtual cable: VB-CABLE, which the installer puts in where none is | Queqiao makes its own: a null sink and a virtual source named "Queqiao microphone" for the session, removed after (no third-party driver) |
| Clipboard | Text, images, CF_HDROP | X11 selections / Wayland data-control (or the portal's clipboard): `text/plain;charset=utf-8`, `image/png`, `text/uri-list` (+ `x-special/gnome-copied-files`) |
| Files | Downloads\Queqiao | The XDG download folder + `/Queqiao` |
| Command lines | ConPTY + console window | A PTY with the person's login shell; on a Linux viewer the console is shown in the person's terminal program through a small bridge (as the Windows helper does) |
| Lock / restart / lock after a session | LockWorkStation, shutdown | logind over D-Bus (`LockSession`, `Reboot` through polkit) |
| Privacy screen, block local input | Magnification, low-level hooks | X11: a black override-redirect window is captured too, so the picture comes from before it (planned: capture under it with XComposite); KMS path: the monitor's plane. Local input: EVIOCGRAB on the input devices (the service). Wayland in the session: not possible without the compositor's help; said so in the menu |
| Service (sign-in, lock screens) | Windows service as SYSTEM + desktop helper | A systemd service (root): for the session on seat0 (logind) it starts the person's agent (as them, with their session's display and bus) or, at the sign-in screen, the agent for it (system user `queqiao`), and a desktop helper (root, reduced) whose KMS capture and uinput work on the sign-in and lock screens; never on the person's own desktop, which goes through the portals and their consent |
| Start at sign-in | Run key | XDG autostart entry (or the service, as on Windows) |
| Installer, uninstall | setup.exe | A .deb (Ubuntu, Debian) and an .rpm (Fedora, openSUSE, RHEL) from one build (scripts/package_linux.sh): the system user, folders and uinput module, the service enabled and started; `apt remove --purge` / `rpm -e` take everything out |
| Self-update | Signed manifest + installer | The same signed manifest (Ed25519, the same key) naming the .deb or .rpm with its SHA-256 (queqiao-update-deb.json, -rpm.json); offered to the person first ("Download and install"), downloaded by the person's agent, checked again and installed by the service (root) in a systemd unit of its own, the earlier package put back if the new one does not keep running |
| Settings secrets | DPAPI | Secret Service (GNOME Keyring, KWallet); without one, a key file readable by the person only |
| Wake-on-LAN check | powercfg, driver keys | ethtool (`SIOCETHTOOL`: WoL modes) and sysfs `power/wakeup` |
| Network interfaces | GetAdaptersAddresses | `getifaddrs` + netlink routes (uplinks, tunnels by the same rule: a tunnel holds no gateway of its own) |
| Crash reports | %APPDATA%\Queqiao\crashes | `$XDG_STATE_HOME/queqiao/crashes` |
| Languages | Windows display language | `LANG` / `LC_MESSAGES` (zh*, else English); `QUEQIAO_LANG` as on Windows |

## Security (as on Windows: security first)

- uinput lets whoever opens it type as anyone, so `/dev/uinput` is never opened up: only the root service holds it,
  and it takes input only from the session's agent over a local socket whose peer it checks (`SO_PEERCRED`).
- On Wayland, capture and input go through the portals: the person grants them once; the restore token is kept
  readable by them only. Unattended control of a Wayland session without that grant is the service's job (KMS +
  uinput), as the Windows service handles the secure desktop.
- The service reduces what it starts itself, not through its unit: systemd's sandboxing options would bind every process
  of the unit, the person's agent too (a command line from a viewer runs their programs, sudo included). The desktop
  helper keeps only CAP_SYS_ADMIN (a framebuffer's buffer) and CAP_DAC_OVERRIDE (another user's display, for the notice)
  in its bounding set, with no new privileges; the agent for the sign-in screen runs as the system user `queqiao`
  with no new privileges; the person's agent runs as them, never as root, closed to their other programs
  (PR_SET_DUMPABLE 0, as the agent at High integrity on Windows). Each inherits only its channel's pipes and an
  environment made by the service (the display, bus and locale names from a fixed list, read from the session's own
  programs).
- The helper never captures the person's own unlocked desktop (that goes through the person's own session: GNOME's
  interfaces or the portal, X11): only the sign-in and lock screens, during a session. Input it injects only there too.
- On screens where no notice can be shown (GNOME's sign-in and lock screens show no other program), the session goes
  on and the person is told afterwards: the person's choice (2026-11-25), within the same limits as on Windows (the
  account's own devices only, after that PC's password; helpers from other accounts never get these screens).
- Everything else (accounts, pinning, consent, help codes, no files for helpers) is the shared code, unchanged.

## Where it is tested

The Linux build machine is a container: Ubuntu 22.04, root, 4 x RTX 4090 with NVIDIA's encode/decode/CUDA libraries, no systemd, no
`/dev/uinput`, no sound card, no monitor. There: the build, the unit tests, X11 sessions on Xvfb (capture, XTest,
the X11 clipboard), Wayland on headless compositors (sway + xdg-desktop-portal-wlr: the ScreenCast portal and
PipeWire; GNOME's mutter: its own remote desktop and screen cast, and with xdg-desktop-portal-gnome the RemoteDesktop
portal and its dialog; the same with GNOME 46
in an Ubuntu 24.04 root entered with proot, scripts/noble_root_linux.sh; KDE's KWin 5.27 + xdg-desktop-portal-kde in
that root: the portal session and input, not its pictures), PulseAudio with null sinks, NVENC/NVDEC on the 4090s, Linux
agent and viewer against each other. In a virtual machine on the Linux build machine (scripts/vm_linux.sh: QEMU, Ubuntu 24.04 with GNOME
and GDM): systemd and logind, GNOME Shell, the service on the real sign-in and lock screens, uinput, KMS capture
(virtio-gpu), the .deb and .rpm installed and removed, updates. Not there (a real Linux PC is needed): KDE's screen-cast
pictures (KWin's virtual backend records none), VA-API on Intel/AMD, a real GPU's tiled framebuffers (the Linux build machine's NVIDIA
driver exports none: modeset off), real sound devices. Windows <-> Linux sessions need both on one network (or a reachable test server).

## Where it stands (2026-11-24)

Steps 1 to 3 are in for X11: the capture, input, encoders (OpenH264, NVENC on CUDA), the OpenH264 decoder, sound
(PulseAudio), the clipboard (X11 selections), files, command lines on the controlled side, and the agent's and
viewer's sessions, shared with Windows. `scripts/run_m2_linux.sh` runs a Linux agent against a Linux viewer (video,
input, clipboard, files, commands, sound with the speakers muted) and passes on the Linux build machine.

Step 5 so far: the GUI (egui on one GUI thread; every window a viewport): the tray icon (StatusNotifierItem, the menu
shared with Windows in tray.rs; without a tray the main window opens instead), the main window (Devices, Help,
Transfers, Settings), the session banner and the consent prompt, the help window, the login form, the device list,
the "help someone" form, the session's password form, the small dialogs and menus, the session bar and card of figures on the viewer (child windows
of the session window, drawn on the CPU), and pictures of these windows for tests. The session's control center (the bar's
"Control center", 2026-11-25) and file transfer window are windows of the GUI
thread too, with the Windows windows' contents (panel.rs, model.rs). The control center is laid out as Windows' (from
2026-12-06): at first only the column of groups, under the bar's Control center button; a group pointed at opens its
choices on a card beside the column, level with its row, and a group inside it (Screen's "Other resolutions") a third
card beside that; the pointer may cross other rows on its way to the open card; the arrow keys, Enter and Esc work as
on Windows. One transparent window holds the cards, cut to them on X11 (SHAPE), so the screen shows around them and
clicks there go through; on Wayland the compositor places that window. It closes on a choice, Esc or a click
elsewhere. `examples/linux_control_center_probe` drives it with xdotool on a test X server. The account mode is
shared with Windows (the agent's and the viewer's account.rs): login, online, the device list, help requests,
Wake-on-LAN (the cards from /sys/class/net; the check from sysfs and ethtool), start at sign-in (an XDG autostart
entry), one agent per user (a lock in a private runtime folder; opened again, it shows the running one's window).
`scripts/run_m3_linux.sh` runs both with a queqiao-server of their own on 127.0.0.1: direct (with the clipboard),
allowed and declined (the consent prompt; the banner and prompt pictured), ui (the viewer through its login form and
device list, with pictures), main (the agent's main window, each page pictured), and the transfer list and password
form (examples/linux_forms_probe), and passes on the Linux build machine. Updates come with the system's packages (step 6), not from Queqiao.

Command lines on the viewer side open in the desktop's terminal emulator (x-terminal-emulator, else GNOME Terminal,
Konsole, Xfce's, xterm) running the viewer's helper over a Unix socket in the private runtime folder (this user only,
with a one-time token); --terminal-test passes in run_m3_linux.sh.

The viewer decodes on NVIDIA GPUs with NVDEC (CUDA): H.264, and H.265 4:2:0 and 4:4:4 at 8 and 10 bits as the GPU
decodes them, each picture copied on the GPU into memory of its own as NVDEC lays it out (NV12, P016, three planes for
4:4:4); else OpenH264. The session window draws them with OpenGL 3.3 through EGL (linux/gl.rs): CUDA fills its textures
from NVDEC's pictures (registered with CUDA's OpenGL interop), the others are uploaded from memory, and one shader turns
the planes into RGB (BT.709 limited range, bilinear, the aspect kept: as yuv.rs and macOS' Metal shader). It draws in a
child window of the session window, under its bar and overlays, that takes no input (the session window gets it as
before), and does not wait for the screen's refresh. Without EGL and OpenGL 3.3, with a software renderer (llvmpipe:
slower than yuv.rs), with OpenGL on another GPU than CUDA's (then only the upload), or with QUEQIAO_PRESENTER=cpu, the
CPU converter Windows uses when its GPU cannot (yuv.rs) draws instead; NVDEC's pictures are copied into memory for it.
NVIDIA's EGL works on X11 (Xorg or XWayland) only with its X11 platform library (egl-x11: libnvidia-egl-xcb.so.1 and
libnvidia-egl-xlib.so.1 with their 20_nvidia_*.json in /usr/share/egl/egl_external_platform.d), which NVIDIA's drivers
560 and newer install; a container given the driver's libraries may lack it (then EGL falls back to Mesa's llvmpipe and
the CPU draws). Measured 2026-12-03 on an RTX 5090 (examples/linux_present_probe on a test GNOME's XWayland, which
compares the window's picture with yuv.rs': at most 1 apart a channel): a 2560x1440 picture shown in 0.3 ms from NVDEC's
memory in every format, 1.7 ms uploaded as NV12, 3.0 ms as 8-bit 4:4:4, 5.1 ms as 10-bit 4:4:4; the CPU 7.6-10 ms. In a
session from a Windows PC sending H.265 4:4:4 at 240 frames a second through a relay: decode 1.5 ms (6.2 ms with the
copy into memory before), 236-240 pictures shown a second, 1.9 ms from a frame's arrival to its picture shown.

The viewer shows only the newest picture when it is behind: every frame is decoded (the next are made from it), but a
picture is not shown while newer frames already wait (the transport counts them: Peer::videos_waiting), one at least
every 100 ms. Before, a viewer showing slower than the frames came fell further behind for the whole session (the CPU
drawing 2560x1440 4:4:4 at about 125 a second, 240 coming: 11 s behind after a minute); now it stays within a frame or
two (the same case: 9 ms from a frame's arrival to its picture, about half the pictures not shown). The agent's NVENC (CUDA, fed from memory)
makes H.265 at 8 and 10 bits: 4:2:0 10-bit from the CPU converter's P010 (BT.709 limited range in 10 bits, 64-940 /
64-960, the same bilinear scaling as NV12), 4:4:4 10-bit from the screen's pixels widened to R10G10B10A2 (v << 2 | v >> 6,
red in the lowest bits: NVENC's ABGR10), which NVENC turns into YUV itself, as at 8 bits (with the pictures on the
GPU, below, both are drawn there instead). run_m3_linux.sh's h265,
h265_10 and h265_444 sessions have NVENC make each and NVDEC show it, and check colours: five windows (red, green,
blue, grey, orange) on the agent's screen against the viewer's picture (at most 12 apart a channel; 8-bit 4:2:0 shows
1, the 10-bit ones 0; red and blue swapped in the 4:4:4 packing fails it with 255). AV1 (docs/DESIGN.md, item 9): the
agent makes it with NVENC API 12 where the driver has it (8-bit 4:2:0), the viewer decodes it with NVDEC where the GPU
does, and the viewer's default (Automatic) gets AV1 when both can, else H.265 when both can, else H.264; run_m3_linux.sh's av1 session checks
it (colours too), av1_api11 the agent on API 11.1 (an older driver): H.264.

AV1 on the CPU (2026-12-02): a PC whose GPU encodes nothing (no NVIDIA GPU, or one whose driver refuses NVENC) sent
H.264 from OpenH264, which starts within 1080p at 30 frames: a 2560x1440 screen came out scaled and blurry. Such an
agent now encodes AV1 with SVT-AV1 4.2.0 (crate queqiao-svtav1, built from its source with CMake and NASM: a static
library behind a small C shim) at the screen's own size: real-time mode, one picture in and its packet out (low delay,
no look-ahead), constant bitrate changed with the estimate between pictures, screen-content tools (palette, intra block
copy) on, key frames only when asked for, each with its sequence header; BT.709 limited range from the CPU converter's
NV12, split into three planes. It is offered only with 8 or more CPU threads, with preset 10 (up to 1080p) or 11
(above) and SVT-AV1's level of parallelism 4, or 5 from 24 threads (not all of a big machine's cores). The viewer's
Automatic takes it after every GPU encoder (hardware AV1, H.265 and H.265 4:4:4 first) and before OpenH264, when the
viewer decodes AV1; AV1 chosen by name takes it too. examples/linux_av1_probe captures the screen, encodes it this
way and writes an IVF file a decoder can check: 2560x1440 at 60 frames took 9.5 ms a frame to encode (median; 95th
percentile 17.6 ms) plus 5.2 ms to convert and split, and every frame decoded (dav1d).

Intel and AMD encoders through VA-API (2026-12-03; written without such a GPU, not yet tried on one): after NVENC and
before the CPU encoders, the agent opens libva (loaded at run time, as CUDA is) on each render node but NVIDIA's
(`QUEQIAO_VAAPI_DEVICE` names one for tests; `QUEQIAO_FORCE=encode:vaapi` skips NVENC) and makes H.264 (High, else
Main, else Constrained Baseline) or H.265 Main or Main 10 (va_encode.rs). The driver's best: the low-power entry point
(the fixed-function encoder) before the other, VBR with peaks of 1.5x the target (as oneVPL on Windows), else CBR, else
a fixed QP 26; the buffer is 4 frames at the target; speed preset the fastest for H.264 and the middle for H.265; H.265's
block sizes and tools (AMP, SAO, temporal motion vectors) as the driver says, and P pictures as B pictures with both
lists alike where the driver wants that (Intel's low-power H.265). Each picture is predicted from the one before, IDR
pictures come when asked for, and the bitrate changes between pictures (a rate-control reset, no keyframe). The
parameter sets and slice headers are written by Queqiao where the driver takes them (va_bits.rs: BT.709 limited range,
timing, no reordering; the parameter sets with each IDR picture). Input: the CPU converter's NV12 or P010 copied into
the driver's surface (mapped where it can be, else through an image of the driver's); pictures captured on the GPU are
read back into memory first for now. Checked without the hardware: the structures' sizes and offsets against libva
2.22's headers as a C compiler lays them out; OpenH264 decodes a stream of these H.264 headers with plain slice data
(I_PCM and skipped macroblocks, cropped size); FFmpeg's trace_headers reads the H.264 and H.265 parameter sets and slice
headers back field by field.

Intel and AMD decoders through VA-API (2026-12-03; likewise written without such a GPU): the viewer tries NVDEC, then
VA-API, then OpenH264 (`QUEQIAO_FORCE=decode:vaapi` asks for it alone). VA-API decodes what its driver says it can,
H.264 (Constrained Baseline, Main, High: progressive 8-bit 4:2:0, P slices, as every encoder sends) and H.265 Main and
Main 10, and takes only the headers from Queqiao: libva's drivers decode the slice data but leave the rest to the
program. va_h264.rs and va_hevc.rs read the parameter sets and slice headers (va_parse.rs: emulation prevention bytes out,
Exp-Golomb), keep the reference pictures as the standards say (H.264: frame_num and its gaps, the three order count
types, the sliding window and the marking operations, list 0 built and changed as the slice says; H.265: the order count,
reference picture sets short- and long-term, both lists with their changes, RASL pictures left out after a CRA it starts
at) and fill VA-API's picture, matrix and slice parameters; each slice goes to the driver whole (its NAL header on,
where its data starts given in bits or bytes as the codec wants). The session (config, surfaces for the references plus
two, context) is made at a keyframe and again only at one whose size, profile or depth changes. The picture comes back
into memory through an image of our format (NV12, or P010 at 10 bits; the driver's own image where it gives none) and
is drawn as NVDEC's. Left out, as no encoder sends them: B slices, fields, scaling matrices, 4:4:4, and H.265 pictures
out of decoding order. An error resets the decoder to wait for the next keyframe; an H.264 keyframe VA-API cannot
decode moves the session to OpenH264. Checked without the hardware: the readers on the headers our encoder writes
(300 pictures each: frame_num and POC wraps, the list each P picture gets) and on headers written for the tests
(weights, list changes, marking operations, predicted reference picture sets, long-term pictures).

GNOME through its own interfaces (2026-11-28 as an opt-in; the way every session goes on GNOME since 2026-12-02):
sessions open GNOME's own interfaces instead of the portal, org.gnome.Mutter.RemoteDesktop (the keyboard and pointer)
and a linked org.gnome.Mutter.ScreenCast session, whose PipeWire nodes are read through the person's own PipeWire
socket (crate queqiao-portal, mutter.rs). No dialog of GNOME's comes: who may connect is Queqiao's own decision, as on
Windows and X11 (the account's devices by the PC's settings, someone helping from another account by Queqiao's own
question unless the PC takes the code alone). The screens are GNOME's logical monitors from
org.gnome.Mutter.DisplayConfig GetCurrentState (each at its place and its size in the layout's units, counted from
the left; the X11 list where GNOME gives none), and each monitor is recorded on a stream of its own, when it is first
shown (RecordMonitor on its connector): the first starts the session, a later one starts by itself (Stream.Start) in
the session that runs, so the input session stays the same, and a screen shown before goes on from its stream. The
pointer is placed with NotifyPointerMotionAbsolute on the stream of the screen it is on (that screen's own places).
The pointer's shape comes on a second recording of the monitor (cursor-mode metadata) beside the pictures' own, which
leaves the pointer out (2026-12-03). On a stream that carries the pointer, mutter records a buffer with the pointer
alone at each frame prepared on any monitor or change of the pointer's shape (GNOME 46: whether it moved or not; 48:
when it changed), and that buffer counts against the stream's frame rate like a picture: the picture that comes just
after is "too early" and waits, and at the next frame the pointer goes first again. With two monitors a second screen
got 3 pictures and then none for seconds (MUTTER_DEBUG=screen-cast: 60 pointer buffers a second, thousands of pictures
"too early"). The pictures' stream without the pointer has nothing taking its turn; the pointer's stream is read for
its metadata alone (its pictures never copied) and asks for at most 20 buffers a second, which bounds what mutter
records into it when the screen changes (it records pictures there too) and how long a new shape waits. Super Screen
keeps the one stream: its virtual monitor is the only one then.
The pictures record the monitor's area of the stage (RecordArea at the place and size of the monitor's own recording,
cursor-mode hidden; 2026-12-03), the monitor's own recording carrying the pointer and naming the screen for the
pointer's places. Mutter skips a change that comes within its frame interval of the last picture and records it by a
follow-up: a monitor's follow-up asks for a redraw of the monitor and records once it is painted, and on Ubuntu's
GNOME 46 that redraw of the second monitor sometimes never came (Ubuntu's triple-buffering change to the frame clock:
with MUTTER_DEBUG_TRIPLE_BUFFERING=never the second monitor painted about 10 ms after each follow-up and no frame was
lost), so a window's last change reached the viewer only with the screen's next one, seconds later. An area's
follow-up records the area as it is, with no redraw waited for. In shared memory mutter draws a monitor's picture for
the recording just as an area's (the stage painted into the buffer: the same work); into a DMA-BUF (below) a monitor's
picture is copied from the monitor's own and an area's is drawn, both on the GPU. Where RecordArea fails, the monitor's
own recording without the pointer takes the pictures as before, and so it does for a monitor faster than 60 Hz: mutter
(46) records an area at most 60 times a second (its area recording's frame rate, whatever the monitors show), a monitor
at the monitor's refresh rate. The screen's refresh rate comes from GNOME's display settings (the monitor's current
mode), so a session there offers up to that rate (at most 240 frames a second); the portal's screens count as 60 Hz.

Pictures on the GPU (2026-12-03): where NVIDIA's encoder is there (libnvidia-encode, software encoding not forced) and
EGL has NVIDIA's device with DMA-BUF import, each pictures' stream offers BGRx and BGRA as DMA-BUFs in the layouts the
GPU imports (eglQueryDmaBufModifiersEXT: the modifier an enumeration, mandatory, left to the screen's side to fix)
before the same formats in memory (pipewire.rs). The screen's side fixes a layout (mutter: NVIDIA's block-linear one)
and records into buffers it makes on its GPU; the capture holds the newest buffer until the encoder takes it and the
one taken until the next is, and gives the others back at once. gpu.rs (one OpenGL ES 3 context a process, on NVIDIA's
EGL device and the CUDA device it names) imports the picture as an EGL image and draws it into a texture of its own;
for NVENC it draws the encoder's input there, NV12 by the same BT.709 limited-range bilinear arithmetic as
cpu_convert.rs or the pixels as they are for 4:4:4, and CUDA copies that into NVENC's input (OpenGL interop:
cuGraphicsGLRegisterImage, NVENC opened on that same GPU). For 10 bits it draws P010 or the R10G10B10A2 words as
integers (GLSL ES 3.00 into R16UI and RG16UI, or R32UI textures, which CUDA maps; cpu_convert.rs's formulas, the
samples rounded to 0-255 first as the CPU's are integers). Read back into memory for an encoder on the CPU and for
snapshots. 10 bits were read back and made on the CPU until 2026-12-03: 18 ms a frame at 2560x1440, so with gears
turning and 240 frames a second asked, 55 came (a window dragged: 60); drawn on the GPU, 4.0 ms and 176 frames a
second, the agent's CPU time 9 s against 40 s in 20 s, the viewer's pictures as memory's (mean difference 0.27 of 255,
4:4:4 and 4:2:0). Where the GPU fails (an import, a draw, a copy), the stream asks for memory again: the formats in
memory alone, and buffers in memory (PipeWire keeps a param until it is given anew: buffers of DMA-BUFs left asked for
failed to be made, "error alloc buffers"); no capture of the process tries DMA-BUF again, and the report names why.
QUEQIAO_FORCE capture:shm keeps the pictures in memory, capture:dmabuf-fails tests the way back. The shaders run at high
precision, which OpenGL ES 3 always has: NVIDIA's driver leaves GL_FRAGMENT_PRECISION_HIGH undefined for GLSL ES 1.00
shaders, and at medium precision the chroma's sample places were up to a texel off at 1920 wide (U and V blurred: a
[1,3,3,1] filter where the 2x2 average was meant). Mutter 46 hands a DMA-BUF over after a flush, with no fence: with a
box moving 60 times a second over a test picture (linux_encode_probe) every captured picture of 600 held the whole box
in one colour, as in memory. Mutter needs a GPU of its own for this: in a container without udev, mutter 46 found no
GPU (its udev enumeration of card* needs the "seat" tag) and drew without one ("Created surfaceless renderer without
GPU"), offering no DMA-BUF: the capture then gets memory as before. Tested on an RTX 5090 (driver 595, GNOME 46
headless) against memory, back to back: the viewer's pictures the same (mean difference 0.1 of 255 for H.264, 720p and
10 bits; 4:4:4 alike but for the overview's own layout); 20 s with glxgears turning, about 52 frames a second: the
agent's CPU time 4.7 s against 56 s (H.264) and 5.2 s against 9.1 s (4:4:4, which NVENC converted already), GNOME
Shell's about 1 s less; per frame, keeping it 1.0 ms against 2.0, converting and encoding 1.7 ms against 9.1, a change
seen to its frame encoded 15 ms against 25 (median).
Where mutter's interfaces are not there, the portal as below (the report says why). The screen's resolution for a
session goes through DisplayConfig (ApplyMonitorsConfig, "temporary": never saved), X11's through RandR (crate
queqiao-capture, display_mode.rs). Tested with GNOME 42 and 46 on the build machine (scripts/run_wayland_linux.sh with
DESKTOP=gnome: the picture, all input, the pointer's shapes, and no dialog; with WAYLAND_SIZE2 and SCREEN=1 a second
monitor, shown from the start on a second stream).

Super Screen on Linux (2026-11-28): GNOME on Wayland, through its own interfaces (where a session went through the
portal, GNOME would ask the person at the PC first; a portal "virtual" source type exists on some desktops: a later
step). A mutter session of its own records a virtual monitor (org.gnome.Mutter.ScreenCast RecordVirtual, cursor as metadata,
"is-platform" from API 3: a monitor of the platform, not a shared screen); mutter makes the monitor at the size the
PipeWire stream agrees on, so the capture asks for exactly that size and refresh rate (a plain rectangle and
maxFramerate in its EnumFormat, pipewire.rs), and once mutter lists it the agent makes it the only monitor
(DisplayConfig ApplyMonitorsConfig, "temporary"): windows move to it, the PC's own screens go dark. The session that
recorded the PC's own monitor stops before that: mutter 42 crashed when a monitor still recorded went off. Input goes
through the virtual session's remote desktop (NotifyPointerMotionAbsolute on its stream). Off, or at the session's end
(also if the agent dies: mutter ends its sessions with its bus connection), the session stops, mutter removes the
monitor and falls back to the PC's own layout, the layout seen before is put back where it differs, and the capture
records the primary monitor again (crate queqiao-portal, super_screen.rs; the agent's linux/super_screen.rs). Not on
KDE (KWin's zkde_screencast virtual output) or sway (wlroots' headless outputs) yet, nor on X11 (no general way: the X
server's dummy driver or a kernel module): the viewer is told why. Tested with GNOME 42 and 46 on the build machine:
run_wayland_linux.sh with DESKTOP=gnome SUPER=2560x1440 (the viewer's --super-screen-test, held 10 s: the session picture
and the input test on the virtual monitor, then off and the PC's own screen and layout back); both versions take the
virtual monitor as the only one. The Ubuntu 24.04 root (GNOME 46) encodes in software only (no NVENC under proot),
which takes at most 1920x1080: there 2560x1440 is captured but sent scaled, so its full pass is SUPER=1600x900.
NVIDIA's driver there
crashed (libnvcuvid.so.1, on a driver thread) a few seconds after the first NVENC session of the process was closed
while a later one ran, as when the encoder is replaced at a new size: the first session is now held open until the
later ones close (nvenc_cuda.rs).

Wayland (2026-11-25): the agent captures through the ScreenCast portal (xdg-desktop-portal, which GNOME, KDE and the
wlroots desktops answer) and its PipeWire stream (libpipewire loaded at run time, as CUDA and PulseAudio are; only its
stable C API, the format pods written by hand: it builds without PipeWire's headers and runs with any PipeWire 0.3 or
later), and injects input through the wlroots compositors' virtual pointer and virtual keyboard (the keymap the seat
uses, else libxkbcommon's default). Where the compositor has no virtual devices (GNOME, KDE), the agent opens one
RemoteDesktop portal session for both, the screen and the keyboard and pointer (crate queqiao-portal; the person
answers one dialog, which must allow remote interaction), and injects through its notify calls. GNOME adds that
session's pointer and keyboard to the seat only with their first event, and on a PC without a keyboard or mouse of its
own (a server, a virtual machine) programs learn of them after it: the first key would reach none. So the agent brings
them in when the session opens: a move by nothing, and KEY_UNKNOWN pressed (no symbol in the keymaps: nothing acts on
it). On wlroots, xdg-desktop-portal-wlr (0.5, Ubuntu 22.04) asks for every frame "with damage", the first too, and
may give the first change to a capture of an earlier session: on a still screen a session got no picture and ended
after 5 s. The capture now waits only for the format PipeWire agrees on, and until its first picture commits a 1 x 1
fully transparent overlay surface (the layer shell; no input) every 250 ms: the screen counts as changed, nothing
shows (wayland_nudge.rs; the sway test checks it with two captures of a still screen in a row). The session's first
picture (its snapshot, taken right after the capture opens) waits up to 5 s with the same pokes: KWin also sends none
for a still screen. The GUI runs natively
on Wayland (its hidden root window is a 4 x 4 transparent window there: Wayland hides no
window; mutter refuses smaller); the session window runs through XWayland and shows its last picture again where it
was uncovered or resized (the X server keeps none, and a still remote screen sends no new one: the session bar left a
black strip after tucking away). Tested on the Linux build machine on virtual Wayland displays (the user, 2026-11-25: passing on the Linux build machine's
virtual screens is enough): scripts/wayland_display_linux.sh starts, as the user qqtest, headless sway (DESKTOP=sway,
the default) or GNOME's mutter (DESKTOP=gnome, with a system bus) with XWayland, PipeWire, WirePlumber and the portals;
scripts/run_wayland_linux.sh runs a session against it: the viewer's picture against the Wayland screen (grim on
sway; on GNOME the test window's white), and the input test (five pointer places, a click, F24) as a native Wayland
window sees it: wev on sway, scripts/wayland_test_window.py (GTK 4, its Wayland protocol log for keys GTK drops) on
GNOME, where scripts/portal_approve.py answers the portal's dialog through AT-SPI as the person would (only the tests
do; Queqiao never goes round it), or, through mutter's own interfaces, checks that none comes. The person's answer is kept where the portal can keep it (RemoteDesktop 2,
xdg-desktop-portal 1.17 or later, and a desktop backend that keeps it): the agent asks for that ("until revoked"),
keeps the restore token for the user only (0600) and offers it the next time, and the desktop starts the session
without asking until the person revokes it in its settings; elsewhere the desktop asks each session (Ubuntu 22.04:
1.14). Tested with GNOME 46 (Ubuntu 24.04, its dialog's "Remember This Selection" ticked by default): the first session
asks, the next starts with no dialog, picture and input as in the first (run_wayland_linux.sh DESKTOP=gnome NOBLE=1
PORTAL=1, then KEPT=1 too; PORTAL is the agent's --portal-only, a test switch: on GNOME, sessions go through mutter's
own interfaces).
That root (Ubuntu 24.04 on the Linux build machine, a container without mount rights or user namespaces) runs under proot 5.5 (22.04's
5.1 does not know statx), its programs as the test user from the start (proot cannot follow a change of user), with a
system bus that keeps its user, and a library in PipeWire alone answering its sandbox check (/proc/<pid>/root, which
proot cannot open) with "permission denied", which PipeWire takes for "not sandboxed": all for the test bench only.
KDE (Plasma 5.27, Ubuntu 24.04, in the same root; run_wayland_linux.sh DESKTOP=kde NOBLE=1): the RemoteDesktop portal
session opens and input reaches a window (five places, a click, F24). Plasma 5.27 shows no dialog to a program that is
not sandboxed and keeps no answer (KDE bug 479013; Plasma 6 asks, and 6.3 can pre-authorize): Queqiao's own consent
(the account's devices allowed, "ask before a session") and its banner are what the person sees there. KWin's virtual
backend records no frames for screen casts (its buffers are made, the stream runs, nothing comes whatever changes on
screen), so KDE's pictures are untested here; the session's own check (the probe) stands in for the agent there.
The KEY_UNKNOWN press that brings in the keyboard reaches the focused program on KDE (it has a keyboard already):
nothing acts on it.

The pointer on Wayland, as on Windows and X11 where the portal allows it: the agent asks for the pointer as metadata
(GNOME, KDE; xdg-desktop-portal-wlr 0.5 offers only the pointer in the pictures, where it stays; GNOME's own
interfaces: on a stream of its own, above). The pictures then have no pointer; the stream's buffers carry its bitmap and hot spot (spa_meta_cursor), sent to the viewer as the
pointer's shape, which draws it at its own mouse, and a bitmap of no size hides it. The screen's side offers room for
its bitmap at one size (mutter: 384 x 384) that must fall in the range asked for (up to 1024 x 1024), or no pointer meta
comes at all; shapes over 256 x 256 are passed over. A buffer that carries only the pointer is no frame. Tested: GNOME
42 and 46 send the shapes (the test checks at least one), GNOME 42 with a cursor theme sends the arrow (the Linux build machine had none:
mutter then sends a grey square), KDE gives the pointer apart (no frames there, so no shapes). Not yet on Wayland:
KDE's pictures (a real KDE desktop), the banner at the top (Wayland programs cannot place themselves: it floats where
the compositor puts it).

The Queqiao service (step 6, 2026-11-25), as on Windows: `queqiao-service run` under systemd follows the session on
seat0 as logind gives it and keeps a desktop helper and an agent running for it, with private pipes between them
(crates/queqiao-service/src/linux). A person's desktop gets their agent, as them, with the display, bus and locale its
own programs have (the service reads those names from them); the sign-in screen (logind's greeter) gets the agent for
it, as the system user `queqiao`, with the device the person handed over (only while they let the account's devices in
without asking; only they may take it back). The helper says which screen takes input (logind: the person's own, its
lock screen by LockedHint, the sign-in screen), sends pictures of the sign-in and lock screens as the display hardware
shows them (KMS: the framebuffer each lit CRTC scans out, with the pointer's plane drawn in; a linear one read where it
lies, one in a GPU's tiled layout imported by the GPU through EGL with its modifier and drawn into a plain texture) and
types and points there through uinput. It wakes a screen the desktop switched
off. A session that starts on the lock screen goes to the helper at once, and back to the agent's own capture when the
person's desktop is unlocked. The lock gate asks that PC's password as on Windows: PAM checks it (`/etc/pam.d/queqiao`,
the system's common checks), by the service for the account it decides (the person signed in, or the one who set up
the sign-in screen), at most 10 wrong ones in 15 minutes for all agents together. On screens where no notice can be
shown, a notice afterwards: the person's agent when the session is unlocked or ends; at the sign-in screen, the service
keeps it for whoever signs in next. Where an X11 screen lets it, the helper shows the session banner there.

Packages and updates: scripts/package_linux.sh makes the .deb and the .rpm (packaging/linux: the unit, the system user,
folders, uinput, PAM, desktop entries, icons from assets/queqiao.ico). The packages for people are built in an Ubuntu
20.04 root (scripts/focal_root_linux.sh setup, then `scripts/focal_root_linux.sh package --server ... --pin ...`), so the
programs need glibc 2.31 at most and run on Ubuntu 20.04, Debian 11, Fedora 32 and every later one; OpenSSL is built
into them (no libssl of the system's). The package script checks both and writes the glibc the programs need into the
.deb's and the .rpm's dependencies (2026-12-01: packages built on 22.04 needed glibc 2.35 and OpenSSL 3, and Ubuntu
20.04 could neither install nor run them). On 20.04 the person's desktop is captured on X11 (its default session);
Wayland there would need PipeWire 0.3, which 20.04 does not have. An installed Queqiao updates through the service: the
person's agent finds the manifest for its kind of package on the feed and offers the version (it is installed only when
the person chooses "Download and install"), downloads and checks it, and hands it to the service, which checks it again
(the release key, size and SHA-256, a later version, the system's kind of package and Queqiao's name), installs it from
a systemd unit of its own (installing restarts the service) and puts back the package an earlier update installed if the
new service or its agent does not keep running. `queqiao-setup release-package` signs a package's manifest from its
name, size and SHA-256 where the release key is.

Tested in a virtual machine on the Linux build machine (scripts/vm_linux.sh: Ubuntu 24.04, GNOME and GDM on Wayland, systemd, uinput,
virtio-gpu's KMS; QEMU without KVM) by scripts/run_service_vm_linux.sh, with the server and viewer on the Linux build machine: the .deb
installs and the service starts qq's agent, which hands the device over (install); qq's session locked, the viewer gives
the password (a wrong one refused), sees the lock screen through the helper and unlocks it by typing, and qq is told
(lock); qq signed out, the agent for the sign-in screen serves, the viewer gives qq's password, sees GDM and signs qq in
by typing, and qq's agent is handed the notice (signin); 0.1.0 updates itself to 0.1.1 from a signed feed (update);
0.1.2, broken on purpose, is put back to 0.1.1 (rollback); the .rpm installs and starts under the same systemd and
leaves nothing after `rpm -e` (rpm); `apt remove --purge` leaves nothing (purge). scripts/rpm_deps_linux.sh installs
the .rpm in Fedora 43 with dnf (its dependencies from Fedora's repositories), runs the programs there and removes it.
The GPU's reading was tested on the machine's own framebuffers, forced through EGL (kms_probe <folder> gpu: Mesa there,
the lock screen read right with its pointer). Not tested: framebuffers in a real GPU's tiled layout (no such machine:
the Linux build machine's NVIDIA driver has nvidia-drm's modeset off, so it exports nothing; `kms_probe gpu-self-test` checks it where
it does), GDM or LightDM on X11 (the banner there), several screens at the sign-in screen (the pointer's range covers all
of them).

Not yet on Linux: the privacy screen and input block. VA-API (encoding and decoding) is untried on Intel or AMD
hardware.

## Order of the work

1. Foundation: the workspace builds on Linux (Windows parts behind `cfg`), the portable crates' tests pass there,
   `scripts/check.sh` (fmt, clippy, tests) beside `check.ps1`; Windows unchanged.
2. The platform API (Surface, capture, encode, decode, present, input, sound, clipboard) with the Windows
   implementation moved behind it; the session loops shared. Windows M4 must pass unchanged.
3. Linux agent on X11: capture, OpenH264 + NVENC, XTest, sound, clipboard, files; Linux viewer: window, decode
   (OpenH264, NVDEC), input, sound, clipboard, file drop. `scripts/run_m4_local.sh` on the Linux build machine.
4. Wayland (portal capture, libei input), VA-API, dav1d, H.265 / 4:4:4 / 10-bit where the hardware has them.
5. The main window, forms, tray, settings, transfers, languages (egui), the session bar; then accounts (the agent's
   and viewer's account modes shared as the sessions are). Next, before step 4.
6. The service (greeter, lock screen: KMS + uinput), autostart, .deb, self-update, power, Wake-on-LAN check,
   command lines, privacy screen and input block where Linux allows them, crash reports.
7. Windows <-> Linux sessions both ways, and a Linux column in PARITY.md, on real Linux PCs.
