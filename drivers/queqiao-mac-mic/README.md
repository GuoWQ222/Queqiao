# Queqiao virtual microphone for macOS

An AudioServerPlugIn that coreaudiod loads: it gives a Mac being controlled a microphone, **Queqiao Microphone**,
that programs (calls, recorders) can use, carrying the viewer's microphone.

## How it works

The bundle holds two devices on one clock:

| Device | UID | Seen by |
|---|---|---|
| Queqiao Microphone (input) | `QueqiaoMicrophone` | every program, like any microphone; it can be the default input |
| Queqiao Microphone Feed (output) | `QueqiaoMicrophoneFeed` | nobody: hidden (`kAudioDevicePropertyIsHidden`), never the default output |

What is played into the feed comes out of the microphone (src/driver.c says how). The agent finds the feed by its
UID and plays the viewer's microphone into it with `queqiao_audio::Player`, as into any output:
`queqiao_audio::virtual_microphone()` returns `{ speaker: "QueqiaoMicrophoneFeed", microphone: "Queqiao Microphone" }`
once the driver is installed, so the agent's microphone code is the same on every system.

Why not shared memory between the agent and the plug-in: coreaudiod runs plug-ins in a sandbox, where shared memory
needs a Mach service in the system domain (a root daemon, declared in the plug-in's Info.plist) to hand it over. The
HAL already moves audio between programs and plug-ins through its own shared IO buffers, so a hidden output device
gives the same path with nothing for the sandbox to allow and nothing more for the service to run.

Why C: the plug-in interface is a C table of functions; the compiler checks it against Apple's own header on the
Mac that builds it, and coreaudiod's real-time threads get no runtime of ours (no allocation, no unwinding).

## Build

On a Mac with Xcode's command line tools: `drivers/queqiao-mac-mic/scripts/build.sh [output folder] [version]`.
It builds `QueqiaoMicrophone.driver` for Apple silicon and Intel, signed ad hoc (or with `QUEQIAO_SIGN_IDENTITY`).
The packaging puts the bundle in the app, for example `Queqiao.app/Contents/Resources/QueqiaoMicrophone.driver`.

## Install (the service, as root)

1. Check the bundle in the app first (its code signature: `codesign --verify --strict`), so nothing else is put into
   coreaudiod.
2. Copy it to `/Library/Audio/Plug-Ins/HAL/QueqiaoMicrophone.driver`, owned by root:wheel (folders and the
   executable 755, other files 644). Replace an older one whole (remove, then copy).
3. Restart coreaudiod: `launchctl kickstart -k system/com.apple.audio.coreaudiod` (on macOS 11 and 12, if that is
   refused: `killall coreaudiod`; launchd starts it again). All sound on the Mac stops for about a second, so do it
   when the viewer first turns the microphone on (as a step the person sees), or at install time, not in the middle
   of someone's call.
4. Check: `queqiao_audio::virtual_microphone()` is `Some` within a few seconds. Programs that were already running
   may need to be started again to list the new microphone; say so in the notice.

Uninstall: remove `/Library/Audio/Plug-Ins/HAL/QueqiaoMicrophone.driver` and restart coreaudiod the same way.
