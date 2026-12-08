# Queqiao on phones and tablets (iOS, Android, HarmonyOS)

The user asked (2026-11-26) for an iOS app and an Android app with every function and feature a remote-control phone app should
have (nothing of anyone else's goes into this
repository).

## How they are built

- **One Rust core for both** (`crates/queqiao-mobile`): the account (log in, sign up, saved login, the device list,
  its changes), sessions as a viewer through the server (signalling, the WebRTC transport, the data channel and its
  streams), input, the clipboard and files: the crates the desktop viewer already uses (`queqiao-core`,
  `queqiao-account`, `queqiao-transport`, `queqiao-files`), with the platform parts they lack on Android and iOS
  (network interfaces, the settings folder given by the app). The apps call it through a small C interface (JSON
  events in, JSON commands out; frames as bytes): JNI on Android, a static library in an XCFramework on iOS.
- **Pictures are decoded by the phone**: the core hands over H.264/H.265 frames (Annex B); Android decodes them with
  MediaCodec (into a SurfaceView), iOS with VideoToolbox (AVSampleBufferDisplayLayer). Hardware decoding, no video
  codec library to build. **The sound is decoded in the core** with libopus (built from its source): on Android
  through the core's jitter buffer (`crates/queqiao-mobile/src/jitter.rs`: packets put in order, losses made up, the
  delay kept to what the network's jitter needs), whose samples a low-latency AudioTrack plays; iOS takes the packets
  decoded one by one (`qq_next_audio_pcm`) into AVAudioEngine for now. The picture is never held back for the sound.
- **The apps' own interfaces** in Queqiao's look (night blue, star gold, the magpie): Jetpack Compose on Android,
  SwiftUI on iOS.

## Where they are built and tested

- **Android**: GitHub Actions on Linux runners (KVM): the core with the NDK (`scripts/build_mobile_core.sh`), the APK with Gradle (`scripts/build_android.sh`), then the Android
  emulator, on five Android versions side by side (8.1, 10, 12, 13 and 15; since 2026-11-29), each in a job of its own. A test there starts the account server and a Linux agent on a virtual screen on the same runner, logs the
  app in (the emulator reaches the runner at 10.0.2.2), connects, checks that pictures are decoded and that input
  arrives (`scripts/run_android_e2e.sh`, `.github/workflows/android.yml`). Nothing is installed on the user's machines. The Linux build machine builds the
  core and the APK too (the NDK, SDK and Gradle in ~/android) for quicker checks, and
  `scripts/run_mobile_core_probe.sh` runs the core against a server and an agent there without a phone.
- **iOS**: GitHub Actions on macOS runners (the repository is public): the core for the device and the simulator, the
  app with Xcode, its tests in the iPhone Simulator against a test agent that streams a test picture. The user installs
  the unsigned `.ipa` with **Sideloadly and a free Apple ID** (Apple's limit: signed again every 7 days).
- Results (logs, pictures, the `.apk` and `.ipa`) are pushed by the workflows to the branches
  `ci-results-android` and `ci-results-ios` (replaced each run), which the relay fetches with git (no GitHub token there).

The Android build for Google Play leaves out Queqiao keyboard (`KeyboardService`, the accessibility service that sends
the keys Android keeps for its own shortcuts: the Windows key alone, Alt+Tab, Win+letters), as Google Play restricts
accessibility services that are not for people with disabilities; the APK handed out directly keeps it. The Play
build's manifest has no such service and no accessibility configuration (`app/src/play/AndroidManifest.xml` takes the
service out; `app/src/keyboard/res` is not added), and its Keyboards page neither offers nor names it (it points to the
Shortcuts page's Win and Alt+Tab instead). Build it with `scripts/build_android.sh release play`, or in `mobile/android`
with `gradle assembleRelease -Pqueqiao.play=true` (`bundleRelease` for the store's `.aab`); it goes into
`mobile/android/app/build-play`. A Gradle property rather than product flavors: the usual build keeps its tasks
(`assembleDebug`, `lintDebug`) and its outputs (`app/build/outputs/apk/debug/app-debug.apk`) as they were. The store's
own signing (its upload key) is not set up here: `release` is signed with the debug key.

## What they do

Controlling a PC (both apps):
- [x] Log in and sign up as on the desktop: two pages, a link under the button from one to the other; "Log in" only
      logs in to an account that exists, "Create account" asks for the password twice and checks the server's rules
      for a new name and password first. The server is the one the app was built for (QUEQIAO_DEFAULT_SERVER and
      _PIN); no way to another server (its fields show only in a build without one: a developer's, the CI tests')
- [x] Saved login, the device list (online, offline, this device), remove a device
- [x] Connect; remote help with a help ID and code (the invitation link: not yet); wake a PC up (Wake-on-LAN through
      another device of the account)
- [x] The PC's Windows password when it is locked or signed out (as on the desktop)
- [x] Touch mode (the finger is the pointer: tap = click, long press = right click, drag = drag; zoomed in, a drag
      moves the picture and a hold, then a drag, drags) and mouse mode (a pointer moved like a touchpad, its buttons on
      screen); two fingers scroll, pinch zooms the picture, it pans.
      Android (2026-12-03): "Screen touch" with a tablet touch mode (real touch on a Windows PC) and a virtual mouse,
      "Mouse pointer" with round mouse buttons and a wheel strip
- [x] The phone's keyboard, typing any language (Unicode text to the PC); a key bar: Esc, Tab, Ctrl, Alt, Shift, Win,
      F1-F12, arrows, Home/End, Delete, Ctrl+Alt+Del, copy/paste/undo, Win+D and the like
- [ ] Game keys: on-screen buttons and a stick mapped to keys (custom layouts, saved), and a virtual gamepad
- [ ] Hardware keyboards, mice and gamepads attached to the phone or tablet (done 2026-11-29: keyboards and mice;
      2026-12-03 on Android: touchpads, keys before the input method, Android's own shortcuts through an optional
      accessibility service, controllers on Linux PCs; not yet: controllers on Windows and macOS PCs, rumble)
- [ ] Quality (smooth, balanced, sharp, custom bitrate), frame rate (30, 60, up to what the screen shows), codec
      (H.264, H.265, AV1 where the phone decodes it), resolution
- [x] Several screens: switch between them
- [x] The PC's sound on the phone; mute the PC's speakers
- [x] The phone's microphone on the PC (Peripherals › Microphone; Android and iOS; HarmonyOS: not yet)
- [ ] Privacy screen, lock the PC, restart it, end the session; lock after the session (done: privacy screen, lock,
      end; not yet: restart, lock after)
- [ ] Clipboard both ways (text: done; images: not yet)
- [ ] Files both ways (pick on the phone, save from the PC; the transfer list) (done 2026-11-30 on Android: browse the
      PC, download, upload, share to the PC, the transfer list; not yet: iOS, folders from the phone)
- [x] The session's figures (direct or relayed, delay, frame rate, data), as the desktop's card
- [ ] Landscape and portrait, full screen, the picture fitted or 1:1 (done: the session tools let the phone turn as
      its own setting says, or hold it in landscape or in portrait, kept for the next session; full screen, fitted)
- [ ] Settings: display language (as the desktop), quality defaults, haptics, keep the screen on

Phones are never controlled (the user, 2026-11-29: "Android and iOS prohibits being controlled", "Phones in a group can
not control each other too. It's prohibited"): not by a PC, not by another phone of the account. The apps have no way
to be controlled, and every device list leaves phones out, the phones' own lists included.

Status (this file records what is done as it lands):
- 2026-11-26: the core (log in, the device list, a session, frames, input) passes the probe on the Linux build machine. The Android
  app's first version (`mobile/android`): log in, the device list (remove a device), connect, H.264/H.265 decoded
  by MediaCodec, the PC's sound (Opus by MediaCodec), touch and mouse modes (tap, long press, double tap and drag,
  two-finger tap, scroll, pinch zoom and pan), the phone's keyboard (US keys; other text through the PC's clipboard
  and Ctrl+V for now), a key bar, Ctrl+Alt+Del, lock, privacy screen, the PC's password form; English and Chinese.
- 2026-11-26: the iOS app's first version (`mobile/ios`), with the same functions; built on GitHub's Mac with an
  unsigned `Queqiao.ipa` (branch ci-results-ios, for Sideloadly). Both apps: typing any language (Message::TypeText:
  SendInput KEYEVENTF_UNICODE on Windows, keysyms on X11, the portal on Wayland), help someone by help ID and code,
  wake up, picture settings (quality, frame rate, screens), the figures, the clipboard both ways (text), mute the PC.
  Checked: the core's probe on the Linux build machine (typed "typed 中文 é" in an xterm, a help session); iOS in the Simulator against
  a stand-in PC (examples/test_agent: 867 frames shown, the typed text received); Windows typing on the test laptop
  (examples/type_text_probe, Chinese keyboard layout: TYPE_TEXT_PASS). The Android emulator test (log in, connect,
  frames, input) runs in android.yml.
- 2026-11-29: both apps' login screens as the desktop's (1ce858d, the user: "Android login page is outdated. We no
  longer use another server... Missing signup page"): no "Another server..." link; a sign-up page of its own (user
  name, the password twice, the server's rules said and checked by the core: {"sign_up": ...} sends
  ClientMessage::Register); {"login": ...} only logs in (Account::connect: a name typed wrong no longer makes an
  account); the "New account" message of the one form is gone. A phone whose device is another account's (logged
  out of it) takes a new device for the account it logs in to or makes, as the desktop does (DeviceIdentity::renew).
  The Android emulator test goes to the sign-up page and back (a second password that differs is stopped in the
  app's language) before it logs in. Checked: the core's tests and the APK on the Linux build machine; the iOS app is
  built by ios.yml only (no Mac here).
- 2026-11-29: how the phone turns, in the session tools of both apps: Auto-rotate (the phone's own setting), Landscape
  or Portrait (held that way whichever way the phone is held, either side up). The choice is kept for the next session;
  leaving the session gives the device list back to the phone's own setting. The PC's picture does not depend on it:
  a phone never asks the PC for a shape, the PC sends its screen as it is and the phone fits it. The Android emulator
  test holds it in landscape from the tools while the phone stays upright, the picture going on, then back.
- 2026-11-29: the session controls rearranged in the Android app (an original
  design; the iOS app's version is written but not yet built or tested). A quick rail on the screen's edge (right in landscape, bottom in portrait; it hides to a magpie tab):
  Controls, Keyboard, Desktop (Win+D), Windows (Win+Tab). The control center it opens (a panel in landscape, a sheet of
  at most 60% of the height in portrait):
  - tiles: Disconnect, Rotate (auto, landscape, portrait), Sound, View only (nothing goes to the PC; zoom and pan do);
  - Input: touch or mouse, with the gestures said and a gesture guide (shown once by itself);
  - pages: Display (frame rate and quality, data a minute, resolution, screens), Security (privacy screen, the PC's
    speakers muted, lock the PC), More (the phone's clipboard to the PC, the network status, the gesture guide),
    Shortcuts (Ctrl+Alt+Del and keys).
  The network status: path and relay, round trip, frame rate, data rate, the picture's codec and size, the decoder (and
  whether hardware), the time connected, the PC; optionally the figures on the picture. Our own icons and wording, the
  night blue and gold of the apps.
- 2026-11-29: the Android app made better in many places, our own
  implementation (the user: "implement our own code"):
  - Leaving the app pauses the session: `Command::Pause` (new; agents before it ignore it) and the PC's sound off; the
    PC makes no pictures until the app is back, then a keyframe at once. Before,
    the PC went on capturing, encoding and sending, and the phone decoding, in the background.
  - The phone's decoders' limits (largest size, the largest decoded at 60 and at 30 frames a second, read from
    MediaCodec) go to the core, which never asks the PC for more: the picture's size is held to what the decoder takes
    (`decoder_short_side`, by pixels a second: a phone-shaped Super Screen counts as many pixels as a 16:9 one) and a
    Super Screen is made no larger; the Display page says so.
  - Typing: a plain text field to the phone's keyboard, so Pinyin and other input methods, handwriting and voice
    compose as anywhere; only what is committed goes to the PC. (A password-type field before: many keyboards switch to
    Latin letters there.)
  - That PC's pointer: its own shape drawn in mouse mode (`PointerShape::argb`), nothing while it is hidden, and moves
    as movement then ("Game mouse", with a sensitivity; the "smart mouse").
  - A keyboard attached to the phone sends keys down and up as the PC's scancodes (shortcuts, held keys in games); a
    mouse moves the pointer where it points, its buttons (side buttons too) and wheel are the PC's, its right button no
    longer leaves the session; Ctrl+Alt+Enter keeps it inside the picture (pointer capture).
  - Touch: the system's touch slop, the touchpad's speed-up by the finger's speed in time (not per touch event: 120 and
    240 Hz screens differ), faster two-finger scrolling for faster fingers; pointer moves at most one each 4 ms
    (`queqiao_core::moves`, the desktop viewer's, now shared).
  - The core's frame queue: a decoder 120 frames behind gets none of them and the picture starts again at a keyframe
    (it dropped only the oldest before: broken pictures until the next keyframe).
  - Decoders set up in steps when one refuses a format (everything, then Android's own low-latency keys, then plain),
    Qualcomm's at the highest operating rate (dropped for a decoder that then fails).
  - Android's network callback tells the core at once when the phone's network changes (it looked every 2 s).
  - Figures: packet loss, frame delay (the PC's time per frame, half the round trip, the phone's decoding), data used.
    On mobile data: said once, and asked once when the picture uses 8 Mbit/s or more ("Lower quality", "Not again
    this session").
  - The clipboard shared both ways behind a switch (Security page): the phone's text goes to the PC when the app comes
    back (Android lets an app read it only then).
  - 90 and 120 frames a second where the phone's screen shows them (the screen asked to refresh at the stream's rate),
    a bitrate cap, a small window (picture in picture; by itself on leaving the app when chosen).
  - The PC's sound through a jitter buffer in the core (`jitter.rs`):
    packets put in order, a lost one made up by libopus (from the next packet's in-band FEC when the PC sends some,
    else concealment), the delay following the network's jitter between 30 and 150 ms, drift corrected one pitch
    period at a time; a low-latency AudioTrack plays it, rebuilt when the output changes (headphones, Bluetooth). Sound
    packets are no longer held back behind a missing one by the transport (up to 150 ms before): every player puts
    them in order itself.
  Left out on purpose: more loss handling (in-budget parity, a KCP-like input channel, a random-loss estimate) and
  resolution tiers (the user dropped them on 2026-11-29); TLS relays and automatic relay switching wait for the user.
- 2026-11-30: files both ways in the Android app (the user: "Implement the file transfer on Android"),
  over the desktop viewer's files protocol and jobs (`queqiao_files`, on
  the session's files stream: QUIC where both sides offer it):
  - The session tools' Files tile opens a screen over the picture: the PC's folders from its places (drives, Desktop,
    Documents, Downloads) down; files and folders chosen there go to the phone; "Upload from phone" sends documents
    picked in Android's document picker into the folder shown (from the places: the PC's Downloads\Queqiao). The
    transfer list shows each with its progress, pause, cancel, and opens what came in an app that shows it.
  - Files from the PC go into Download/Queqiao, where the Files app shows them: Android 11 and later let the app make
    its own files there by path (checked on the phone once: make, rename, remove); Android 10 and older ask for the
    storage permission with the first download, else the app's own folder.
  - The phone's documents go as open descriptors (Android's picker gives no path): the core sends a file it was handed
    open (`Transfers::send_open`, new), under its display name. A document its provider streams (cloud, no size) is
    copied to the cache first and removed from there at once.
  - Shared from another app ("Send to PC" in the share sheet): to the PC of the open session.
  - A foreground service (data sync) keeps transfers going with the app in the background, its notification
    showing the progress. Notifications are asked for once (Android 13+), on the device list after logging in or with
    the first transfer. Security notices (a new device on the account, a device's new key, logged out by a password
    change elsewhere) are notifications of their own channel, shown at the top (SecurityNotices.kt) while the app
    runs.
  - The phone never serves: the PC cannot list, fetch from or name folders on it; and it takes only the files it
    fetched (the PC's clipboard copies of files, which the desktop viewer takes, would fill its storage over mobile data
    too; a PC of another account it helps must not drop files on it). Only content:// documents of other apps are sent
    (a file:// path or the app's own provider in a share would send Queqiao's own files). The core: {"files_folder"}, {"send_files"}, {"list_folder"}, {"fetch"},
    {"pause_transfer"}, {"cancel_transfer"}, {"clear_transfers"}; the {"transfers": [...]}, {"listing": {...}} and
    {"files_problem"} events (crates/queqiao-mobile/src/files.rs).
  - Not yet: rename, delete or new folders on the PC from the phone (the desktop's window has them), whole folders
    from the phone, iOS.
- 2026-11-30: two changes in the Android app after a test on a real phone.
  - The phone's status and navigation bars are hidden during a session (immersive, as games: a swipe from an edge
    shows them over the picture for a moment). In landscape the picture reaches the screen's top edge; with the status
    bar shown, a finger dragging a PC window's title bar there pulled down the notification shade (or the control
    center) and the window stayed put. Now the whole drag goes to the PC; a second swipe while the bars are shown opens
    the shade as before. The bars are hidden again whenever the app has the focus back or the system shows them for
    good (after the shade), and shown on leaving the session. The first time, Android shows its own one-time hint
    ("Viewing full screen: to exit, swipe down from the top"); a tap puts it away for good. The emulator test swipes down from the top edge in landscape: the drag must reach the picture whole and
    the shade stay closed (the same swipe with the bars shown, the earlier way, is logged for comparison).
  - The desktop viewer's relay choice on the Network page (the user: "Add the option for relay server"): "Always
    through a relay server" and the relay server asked for first (Automatic, or one of the account's by place), kept
    for the next sessions; a session given a relay reconnects with it at once (an ICE restart). A session no relay can
    carry with the switch on fails saying so and offers "Connect directly this once" (never by itself). The core:
    {"relay": {"always", "server"}}, {"relays"} answered by {"relays": [...]}, {"connect": {"direct_once"}}; the
    {"relay_choice": {"now"}} event and "no_relay" in a failed session. The emulator test turns the switch on (the
    session must become relayed, the picture going on), chooses the account's first relay server, then both back.
  - The touch gestures checked end to end (the user tests with a cloud phone, which cannot make two-finger gestures):
    the emulator test injects each one through the system's input as fingers make it (tap, two-finger tap, long press,
    drag, two-finger scroll both ways, pinch out, a tap, a hold, a hold and drag and a one-finger move in the zoomed
    picture, pinch in; in mouse mode a move and a
    double tap held and dragged; a mouse's clicks on the control center and its scrim, which must not reach the PC,
    then its left and right clicks on the picture), a middle click between them, and the test PC's display records
    what it got (xev over the whole display): `scripts/check_gestures.py` checks each gesture's button, place and wheel
    direction there.
- 2026-11-30: the phone's bars hidden again after the notification shade on Android 12: the hide asked for as the
  shade closed was not applied there and the status bar stayed over the picture's top edge (where a drag then opens
  the shade again); the session looks again 0.3, 1 and 2.5 s after getting the focus back and asks anew (shown, then
  hidden), which the system takes as a change (SessionBars.keepHidden; found by the e2e test once it really opened the
  shade there, CI run 59).
- 2026-11-30: auto-rotate tested as a hand turns a phone (the user asked whether a phone turned to landscape really
  turns the session): with the rotate tile on Auto-rotate and the phone's own auto-rotate on, the e2e script sets the
  emulator's accelerometer (gravity along x, then y) when the test asks in the log, and Android turns the screen from
  it; the session goes to landscape with the picture going on, and back. Before, the test only told the screen to turn
  (UiAutomation.setRotation), the step after the sensor. Skipped on Test Lab's phones (no `-e sensor_turn 1`).
- 2026-11-30: Super Screen one level up in the Android app's control center (the user chose it among three
  layouts): its own page, a row on the main page directly above Display, its size on the PC said there while it is on
  ("2656×1220", else Off); the page holds the switch (asked first, as before), the size and the scale. It is no longer
  on the Display page. The emulator test goes there through the new row.
- 2026-11-30: the PC's notices shown in the Android app: what the PC says during a session (why its sound does not
  come and what to do about it, its speakers muted and the like) appears whole over the top of the picture for 10 s or
  until tapped; the app showed none before (the core passed them on as {"notice"}). First for the PC's security
  software refusing Queqiao the recording of its sound (PARITY.md, Sound).
- 2026-12-01: the put-away rail's tab moves (a user asked to drag it anywhere), in all three apps: dragged past the
  system's touch slop, the magpie tab follows the finger; let go, it slides to the nearest edge of the screen (left,
  right, top or bottom), keeping its place along that edge, half past it as before and clear of what the rail was
  clear of (cutouts, the keyboard; on HarmonyOS the display's cutouts, now read from the window). Its place (an edge
  and a share of it) is kept for portrait and landscape each, as the hidden rail is; it starts where the tab always
  was (the right edge's middle in landscape, the bottom's middle in portrait) and stays whole on the screen after the
  phone turns or the window changes size. A tap still brings the rail back, where it always is. A finger that starts
  on the tab stays with it: a tap or a drag of it moves or clicks nothing on the PC (Android also keeps the tab's
  area from the system's back swipe; iOS no longer counts a finger on the tab, or on a button over the picture, as a
  second finger while another is on the picture; Android still does, as for every button over it). The rules
  are one small piece of each app (RailTab.kt, RailTab.swift, RailTab.ets) with the same cases tested on each (JVM
  unit tests; `mobile/ios/tests` and `mobile/harmony/tests` run with Swift and with Node.js). The Android emulator
  test puts the rail away, drags the tab to the left side, then to the top, checks the place kept and the tab there
  again after the rail came back, and that neither the session view nor the PC got anything (the gesture record's
  12th part).
- 2026-11-29: Super Screen from the Android app: the
  Display page's switch asks first (the PC's own monitors go dark), then the PC shows a virtual screen of the phone's
  own resolution as it is now, held on its side (long x short side; 2340 x 1080 on a
  Galaxy S25 Ultra at its default FHD+, 3120 x 1440 at QHD+), at the session's frame rate (changed with it), Windows'
  scale from its height (720 lines 100 %, 1080 150 %, 1440 200 %) or as chosen (100-200 % while on, at once). Off, or the session's end, gives the PC its own screens back. The PC's answer
  (Message::SuperScreenState) shows the size, or its note when it cannot (a Linux PC on X11 says so). The core:
  {"super_screen": {"width", "height", "refresh", "scale"}} and the {"super_screen": {...}} event.
- 2026-11-29: the Android decoder renders into its own texture, drawn on the screen by a small GLES renderer:
  turning the phone, split screen and zoom only change the renderer's window or where it draws, never the decoder
  (the frozen landscape picture). The decoder is chosen from the phone's list (hardware first, with the low-latency
  feature and the chip maker's low-latency keys where it lists them), with the system's software decoder as the
  fallback after repeated faults. Checked on real phones (Firebase Test Lab), the whole session test: Android 8.1
  (Fujitsu F-01L) and 13 (OPPO CPH2195) before this change; Android 10 (Galaxy S9, Exynos decoder) and 16 (Samsung
  SC-51E, Qualcomm's low-latency decoder) with it. Phones whose Android is 32-bit only (Galaxy A10, Realme C11) cannot
  install the app: it has 64-bit code only.
- 2026-12-03: a PC's screens on Android. A user switched screens and the list kept "Screen 1" marked: the app marked
  only what the PC's Screens message said, which a PC's Queqiao before 4b6a165 sends once, as the session begins (after
  a switch it said so only in an English notice; a switch while the PC showed its sign-in, lock or UAC screen was
  refused, also only in English). The core now marks the screen asked for at once and reads those notices back
  (shown, failed: the one before again, not now); the screens have a page of their own ("Screen 2 of 3", each with
  its size), and the refusal and the failure are said in the phone's language.
- 2026-12-03: keyboards, mice, touchpads and controllers attached to an Android phone or tablet.
  - The input method no longer sees a keyboard's keys: the picture is a text field only while the phone's own keyboard
    is asked for, and a real keyboard's keys are taken before the input method (they composed in a Pinyin keyboard
    and its candidates covered the picture). They go to the PC as keys; its own layout and input method type.
  - Android keeps some shortcuts before any app (the Windows key alone, Alt+Tab, Win with some letters or the
    arrows, Ctrl/Win+Space). Keys typed with the Windows key held go with it (Win+E, Win+Shift+S). "Queqiao keyboard",
    an accessibility service the person may turn on, sends the rest too: it asks for keys only while a session's
    picture has the focus, takes only a real keyboard's keys and a mouse's side buttons (power and volume stay the
    phone's), reads nothing on the screen and keeps nothing. The power key and whatever a phone's maker handles
    before accessibility services stay the phone's in any case.
  - Mice and touchpads are told by their source: a touchpad's two-finger swipe scrolls both ways (it came as a finger
    and clicked or dragged), a pinch is Ctrl+wheel (Android 14+), a tap clicks; buttons follow the button state of
    every event (no press twice), Back and Forward from a mouse are its side buttons. A click on what is drawn over the
    picture (the control center, the scrim beside it, the rail and its tab) is not the PC's (2026-12-04, a user's
    report: a click on the control center's "Screen touch" also clicked a link on the PC's page under it): Compose
    passes a mouse's ACTION_BUTTON_PRESS to the views by place alone, so the session view under it got it; its buttons
    now go down only within a press whose ACTION_DOWN came to it.
  - Controllers (Bluetooth, USB) are that PC's controllers 1 to 4 where it plays them (Message::InputKinds):
    virtual Xbox 360 controllers through uinput on Linux, where the signed-in account may write /dev/uinput (Steam's
    device rules give it); on Windows virtual Xbox 360 controllers on ViGEmBus, which Queqiao's installer puts in
    where none runs. macOS has no way to make one without a DriverKit extension. Rumble does not come back yet.
  - The control center has a Peripherals page (Controllers, Keyboards, Mice: what is attached and what it does on
    that PC, Queqiao keyboard's state and the way to the accessibility settings, the mouse kept in the picture).
  - "Screen touch" or "Mouse pointer". Screen touch has a tablet touch mode (every finger a finger on the PC's touch
    screen, Message::Touch; Windows 8 and later, InjectTouchInput) and a virtual mouse (a small touchpad with the
    three buttons and a wheel, folding into a round button). Mouse pointer shows round left and right buttons at the
    bottom and a middle button and a wheel strip at the side.
- 2026-12-04: Wi-Fi out of power save during a session on Android. A user's tablet on the same Wi-Fi as the PC (a
  fast network) was choppy, its delay swinging between low and high. The app took no Wi-Fi lock, so Android let the
  Wi-Fi chip doze between the router's beacons, and a device that mostly receives then gets its packets in bursts,
  some held a few hundred milliseconds. Now a Wi-Fi lock is held while a session is in front (`WifiLatency.kt`): the
  low-latency lock on Android 10 and later (power save off, and the chip's low-latency mode where it has one, while
  the app is in front with the screen on), the high-performance lock on 8 and 9. It is let go when the app leaves the
  screen and when the session ends; the e2e test checks both (`dumpsys wifi` lists it while held).
- 2026-12-04: sessions past a VPN or a proxy app on Android. The same user's tablet had a proxy app on (Android runs
  them as a VPN), and its Network page said "Relayed through Guangzhou" on the same Wi-Fi as the PC. The core binds
  the session's socket to the address its server connection leaves from, which was the proxy's tunnel address; the
  PC cannot reach it. On Windows and Linux the core lists the real network cards and offers them first, but it reads
  them from /proc/net, which Android 10 and later refuse an app. Now the app names the phone's own networks to the
  core (`PhoneNetworks.kt`, {"networks"}; again whenever one comes, goes or changes): never a VPN, the validated ones
  when there are any, Ethernet then Wi-Fi, mobile data (one network) only when there is neither. They are the core's
  uplinks there (`interfaces::set_networks`), and a socket on one of their addresses, the server connection's too, is
  bound to that network (`android_setsocknetwork`), which takes it past a VPN that lets apps past it (allowBypass). An
  uplink a VPN does not let past is left out (its answers would come from elsewhere). The order is the usual one
  for a phone's media: the best validated physical network, Ethernet > Wi-Fi > cellular, never a VPN, one cellular
  network. When a VPN is on and the session is still relayed, the Network page says so and how to leave Queqiao out
  of the proxy app.
- 2026-12-04: Wi-Fi and mobile data both up on Android (the user: "Fold it into this change, including the mobile-data
  notice"), as on a PC with two networks (DESIGN.md, "Two networks at once"). The networks the app names are, in
  order: the validated ones first, Ethernet, Wi-Fi, then one mobile network. The session goes on Wi-Fi while it works
  (the server connection's network goes first); the mobile network's paths are a standby that ICE checks every 3 s
  (about 1-3 MB an hour counting both sides' checks), so when Wi-Fi stops answering, ICE moves to it without a
  restart, and back when Wi-Fi answers again. A Wi-Fi that lost Android's internet check comes after mobile data, so
  the server connection moves off it (3 s up, at most once in 30 s). Every path now names this side's address,
  through this side's relay too ("... (from 192.168.1.7:51000)", `path_source`); the core tells the app which network
  that is ("network": wifi/ethernet/mobile, "metered"). The mobile-data notice follows the session's network, not only
  the phone's default one (that may still be Wi-Fi when the session has moved), and says so again each time the
  session comes onto mobile data; the Network page's path row names the network ("Direct · UDP · Wi-Fi"). The e2e
  test checks that the network is known during a session.
- 2026-12-04: a session goes on out of the app on Android. The same user's PC log (17 sessions) showed six ending in
  "ICE disconnected", each about 5 s after the tablet's app left the screen. Leaving the app pauses the session and
  the session is meant to wait for its return, but Android freezes an app in the background that has no foreground
  service (Xiaomi's HyperOS within seconds): the tablet answered nothing and the PC ended the session 40 s later. Now
  a foreground service runs for as long as a session lasts (`SessionService.kt`, of the connected-device kind: no daily
  limit, where data sync has 6 hours on Android 15; Android 14 lets it start only with one of a few permissions,
  CHANGE_NETWORK_STATE, granted at install). Its quiet notification names the PC, goes back to the session when
  tapped and has Disconnect; taking the app out of the recent apps ends the session. The e2e test checks that the
  service runs during a session and is gone after (an app under test is never frozen, so the freeze itself is not
  acted out there). The log also showed that the tablet had not been on the PC's network in those sessions (the
  entries above took the user's word for it): it was behind a NAT with random ports and a pool of public addresses,
  which punching now sweeps on each (DESIGN.md, "Direct paths past ICE").
- 2026-12-05: one finger moves a zoomed-in picture, in all three apps. A user zoomed in and could move the picture
  only with two fingers, a one-finger drag being the PC's drag. Now, in touch mode while the picture is zoomed in, a
  finger's drag moves the picture (as the phone's own photos) and nothing goes to the PC; a tap still clicks where it
  lands; a hold makes the finger the PC's: lifted, a right click there; moved, a drag with the left button from where
  it came down. At the whole picture a drag stays the PC's drag, and mouse mode, tablet touch, a hidden pointer ("game
  mouse") and a mouse attached to the phone are as before. A finger left after a pinch goes on from where it is (it
  moved the picture, or the mouse mode's pointer, by half the fingers' spread at once before). The Android emulator
  test adds a hold, a hold and drag, and a one-finger move in the zoomed picture (the picture must follow the finger
  80 dp; the PC must get nothing at all) to the gesture record; iOS and HarmonyOS have no gesture test.
- 2026-12-05: the keyboard panel on Android (a user's request, with another app's screenshots: three pages, and the
  PC's keyboard on two pages a swipe apart). The rail's keyboard button opens a panel at the screen's bottom (above
  the portrait rail, beside the landscape one) with three tabs and a close button; the page last used is kept:
  - Input method: the phone's own keyboard, the tabs sitting on it (put away with its own key or Back, the panel goes
    too).
  - Shortcuts: 18 tiles, the keys and what they do (copy, paste, cut, select all, undo, redo, save, find, Caps Lock,
    Start, the desktop, File Explorer, switching apps, task view, closing a window, Task Manager, Ctrl+Alt+Del and
    Win+L, which is the lock command: Windows takes no sent Win+L). The control center's Shortcuts page shows the same.
  - PC keyboard: the typing keys (punctuation with its Shift character, digits, letters, Backspace, Space, Enter) and,
    a swipe away, Esc, Tab, the backquote, Print Screen, Scroll Lock, the Menu key, F1-F12, Insert, Home, Page Up,
    Delete, End, Page Down, Caps Lock and the arrows; Ctrl, Shift, Alt and Win above both pages (portrait) or in a
    column beside them (landscape, where height is short). The keys are the PC's: scancodes, so the PC's own layout
    and input method decide the characters. A tap sends the key down and up; a finger resting on a key puts it down
    and repeats it as a PC keyboard does; a swipe that starts on a key sends nothing. The modifiers go down and up
    with the finger (one thumb holds Ctrl, the other taps C; Shift alone switches a Chinese input method's language,
    Win alone opens Start), or with "Combine" on, a tapped modifier waits for the next key and is let go after it.
    Closing the panel (or the session) lets go of every key it holds.
  The panel no longer just covers the picture, nor does the phone's keyboard: the picture keeps its size and may move
  up as far as the panel covers (`PictureLayout.coveredBottom`). As the panel opens, the place last tapped (where the
  typing goes) is moved above it; a picture that fits above whole (portrait) moves up just enough; a picture partly
  under the panel (landscape) moves with one finger, as a zoomed-in one does. Unit tests: `PcKeyPressesTest` (what
  reaches the PC for taps, held modifiers, combining, repeats, closing), `PictureLayoutTest` (the cover); the
  emulator test opens the panel in landscape and in portrait, presses keys on both pages and the shortcuts.
- 2026-12-05: the Android control center rearranged (the user, with screenshots): a third row of tiles under the two,
  Screen (the PC's screens to choose from; before, a row shown only for a PC with more than one), Network (the network
  status, which was in More; a dot in the delay's colour on the tile), Peripherals and Image quality (the Display page,
  renamed), all three pages that were rows below. The game mouse's sensitivity sits right under the tiles, always
  shown (it was under the game mouse's switch while that was on), with a line saying it is the game mouse's. The rows
  left below the input modes: Security and More; More keeps the phone's clipboard and the small window on leaving the
  app (the gesture guide is the link beside the input modes). Every page goes back to the main page.
- 2026-12-05: a picture size chosen that closes the session no longer closes every session after it (a user's report:
  1080p chosen on a tablet, the session closed at once, and again at every Connect until the size was set back to the
  PC's own). Tried first on the PCs' side: the agent's encoder made again at 1080 and 720, as the size command makes
  it, encoded on NVIDIA (RTX 5080), AMD and Intel (Iris Xe) graphics, H.264 and H.265, nine laptop screen sizes
  (16:10, 3:2, 16:9 and others): every one went on. On the phone, what changes at that moment is the decoder going
  to another size in place (a flush of a decoder set up for adaptive playback), the least used path of a chip maker's
  decoder: the likeliest cause, not seen ourselves. Three changes:
  - Android: a stream of another size gets a new decoder, set up as at a session's start (`Decoders.cutover`);
    decoders are no longer set up for adaptive playback.
  - Android: a size chosen is on trial (written to storage before it is asked for) until pictures came after it (30)
    and the session is still on 8 s later, or its screen is left after them (any way: Disconnect, back, the
    notification). A session that ends or freezes, or an app that dies, before that leaves it on trial: the next
    session starts at the PC's own size and says so, with how the app ended when Android 11 or later kept it (a
    crash, in native code, not responding, closed for memory: `AppExits.kt`).
  - Agent: an encode error within 10 s of a size change goes back to the last size that encoded and tells the viewer
    (the Android app says it in the phone's language) instead of ending the session (`SizeTrial` in session.rs,
    `ChangeTrial` since 2026-12-07).
  The emulator test starts with a size left on trial and checks the session starts at the PC's own size and says so.
- 2026-12-05: Android's on-screen mouse buttons ("Mouse pointer" with mouse buttons shown) smaller (the user: they
  were pressed by mistake and covered taps on the picture; another app's screenshot as the reference): round buttons
  of 48 dp instead of 64 (Android's smallest touch target), the wheel a 32 x 112 dp strip instead of 48 x 200 with a
  24 x 40 dp thumb, the grips smaller to match. The virtual mouse's panel keeps its sizes. The emulator test checks
  the sizes and keeps a picture (mouse_buttons).
- 2026-12-05: a session's choices kept for each PC, in all three apps (a user's report: their choices were gone when
  they connected again; the user: Super Screen, its scale and the zoom kept too, for each phone and PC). Kept for
  each PC (by its device id, on the phone): quality, frame rate, picture size and the bitrate cap; Super Screen (on
  again when the PC's last session ended with it on: the person agreed to it then) and its scale; the zoom, as the
  zoom and the picture's point at the view's centre, so it holds when the phone is turned another way or the PC's
  screen has another size (a zoomed picture whose size changes keeps that point in the middle too). A PC's first
  session starts from the picture's choices last made on the phone. Kept for the phone, whichever PC: touch or mouse,
  the phone's sound, the PC's speakers muted (and, on Android, as before, the mouse settings, the rotation and the
  keyboard panel's page). Android kept the picture's choices for the phone as a whole since 2026-12-02; iOS and
  HarmonyOS kept none of these before. The size trial above is each PC's too (one left by an app before is settled
  by the next session). iOS has no Super Screen or bitrate cap. Unit test: `PictureLayoutTest` (a zoomed place holds
  for another view and picture size); the emulator test checks the size trial's choice kept for the PC.
- 2026-12-07: a session the app left behind when it was swiped away is ended when it starts again, on Android and
  HarmonyOS (a user's report: after swiping Queqiao away from the recent apps and opening it again, "the previous
  connection is still active"). On a Xiaomi phone the swipe kills the app at once, foreground service and all, so
  nothing told the PC: it waited for the phone as for a lost network (64 s in the probe below), and its card said
  "being controlled by" this phone, whose Connect asked whether to take control from itself. Now the app keeps the
  PC of the session going on (its id, in the app's preferences) until the session ends; found at the next start, that
  PC's session is ended (end_control) on the first device list, if its card still names this phone (not another
  device that took it meanwhile), and a Connect to it then takes it over without asking. iOS does not yet (its app
  compiles only in CI). The same day, a PC that fails before the connection is made (its banner, the screen's first
  picture, the encoder) tells the viewer why (an "error" signal) instead of leaving it to "no answer from the other
  side within 30 s" (a phone to a Mac). `scripts/run_session_end_probe.sh` checks both with the mobile core: a PC on a
  16-bit screen (its capture refuses it) is reported at once with its reason; a probe killed during its session leaves
  the session, its next run ends it (127 ms after asking) and connects again. Unit test: `LeftSessionTest`.
- 2026-12-07: when the PC ends a session with a word right before its Leave (an error there that nothing could
  replace, another device that took over), the mobile core gives it as the reason: "the PC ended the session: encode:
  ..." (`pc_left`), as the desktop viewer shows it, instead of "the PC ended the session" alone. The agent now sends
  that word for every error that ends a connected session (DESIGN.md, principle 12).
- 2026-12-08: Wi-Fi and mobile data both up on the iPhone too (the user: "yes, add the mobile data standby on
  iPhone"), as on Android since 2026-12-04. Before, the iPhone went only as the system's routes said: a session
  reached mobile data only after Wi-Fi had gone, by gathering anew there. Now the app names its networks to the core
  (`PhoneNetworks.swift`: Wi-Fi, a cable and one mobile network from NWPathMonitor, one monitor per kind, never a VPN;
  the addresses from getifaddrs; the handle is the interface's index). Those that reach the internet come first, each
  in the system's order; mobile data only while the system lets the app use it (Settings › Mobile Data › Queqiao). A
  socket on one of their addresses, the server connection's too, is bound to that interface (`IP_BOUND_IF` /
  `IPV6_BOUND_IF`: with Wi-Fi up, the routes would send a mobile-data socket out of Wi-Fi), and each network's IPv6
  address is the one the system sends from there. The rest is Android's: the session on Wi-Fi with mobile data a
  standby that ICE checks every 3 s (about 1-3 MB an hour), the move without a restart, the server connection moved
  off a Wi-Fi without the internet, and the "On mobile data" notice following the session's network. Tested: the
  binding and the address choice in `interfaces.rs` (on a Mac), the list from the system's monitors in
  `mobile/ios/tests/PhoneNetworksTest.swift` (on a Mac: no mobile data there, as on an iPad without a SIM; the
  system lists an interface twice, the app once).
- 2026-12-08: the phone's microphone on the PC, in the Android and iOS apps (the user: "add the same microphone
  features and functions to Android and iPhone"; HarmonyOS
  later). The desktop viewer's "Send my microphone" (PARITY.md, Sound) from a phone: Peripherals › Microphone has
  "Send my microphone", "Make it that PC's default microphone" (on) and "Show in the toolbar" (a microphone button on
  the rail, gold while on, with a green dot while the phone records; off), and a line saying how it is now (waiting
  for a program there, who hears it, that PC could not take it). Kept as the desktop keeps it: the microphone and the
  default for each PC, on again from its next session's first picture; the toolbar button for the phone. The phone
  records only while a program on that PC records from the virtual microphone (`Message::MicrophoneUse`; a PC whose
  Queqiao does not say who records within 4 s gets it the whole time): the core's `microphone.rs` keeps that gate and says "record" in its "microphone" event, with the programs that
  hear it ("On that PC, ... can hear your microphone", said once) and those still recording from another microphone
  (asked once to restart there); the agent's notices about it (no virtual microphone there, a helper from another
  account) in the phone's words. The app hands the core what it records (`qq_microphone_pcm`, JNI `Core.microphone`:
  any rate, mono), which makes it 10 ms Opus packets (VOIP, 32 kbit/s; other rates than Opus's made 48 kHz) on the
  session's audio channel, their time on the clock after a gap (a piece longer than 40 ms past the last one's own
  length) and frames of digital silence left out. Recorded as calls are, so the PC's sound from the phone's own
  speaker is not sent back: Android `VOICE_COMMUNICATION` with its echo canceller, noise suppressor and gain control
  where the phone has them (`MicRecorder.kt`, 10 ms reads); iOS the session's own sound engine in play-and-record with
  voice processing (`AudioPlayer.swift`: the PC's sound it plays is the echo canceller's reference; a tap of about
  100 ms pieces), back to playing only when it stops. The permission is asked when it is first turned on (refused:
  it stays off, and where to allow it is said); on Android the session's service is a microphone service too once it
  is allowed, so the microphone goes on with the app out of sight; iOS records out of sight under the audio
  background mode (a start iOS refuses there is tried again when the app comes back). Tested:
  `scripts/run_mobile_core_probe.sh` (the core as a phone, a 1 kHz tone as its microphone, an agent with
  `--mic-check` on Linux with a PulseAudio null sink and a recorder on its monitor: recorded from 94 ms after it was
  asked, "parecord" said to hear it, the tone heard on the virtual microphone in 299 of 299 frames); unit tests of the
  gate, the packets at 8, 16, 44.1 and 48 kHz, 100 ms pieces as one stream, and a gap. The echo canceller is the
  phone's own: not tested on real phones here.

## HarmonyOS (HarmonyOS NEXT, API 12 and later)

The user asked (2026-11-30) for an app for Huawei's HarmonyOS that does what the Android app does. It is in
`mobile/harmony` (ArkTS and ArkUI, with a C++ native module), built with hvigor into a `.hap`. HarmonyOS only controls:
every HarmonyOS device (phone, tablet, or a HarmonyOS PC) is a viewer and is never controlled (the user, 2026-11-30:
"Harmony OS only controls and prohibits being controlled").

How it is built:

- **The same Rust core** (`crates/queqiao-mobile`) for `aarch64-unknown-linux-ohos` (devices) and
  `x86_64-unknown-linux-ohos` (the emulator), with the OpenHarmony SDK's native kit (its clang and the API 12 sysroot;
  libopus with the kit's CMake toolchain file, OpenSSL from source as on the other phones): `scripts/build_harmony_core.sh`.
  Rust calls these targets `target_os = "linux"` with `target_env = "ohos"`, so the desktop Linux parts are left out
  there by `not(target_env = "ohos")`: the keyring over D-Bus (zbus; the saved login's key is a file in the app's own
  folder, as on Android and iOS), PAM and the desktop process set-up in queqiao-core. Nothing else of desktop Linux
  (X11, PipeWire, uinput) is in the mobile core's dependencies.
- **The platform name "harmonyos"** (`queqiao_account::platform()`): one of `PLATFORMS` and of `PHONE_PLATFORMS` in
  queqiao-core's account.rs, so the server keeps it and every device list leaves it out (the desktop viewer's, the
  agent's main window, the phone apps': `Device::is_phone`). A server from before it keeps no platform for that word,
  and such a device is listed as a PC there until the server is updated; programs from before it list a HarmonyOS
  device as a PC even after the server is.
- **The bridge**: a C++ NAPI module (`entry/src/main/cpp`, `libqueqiao.so`) over the core's C interface
  (`include/queqiao_mobile.h`, as iOS uses it), the core linked as `libqueqiao_mobile.so` beside it. C++ rather than
  Rust through napi-ohos: the video decoder, the window and the sound are C APIs of the native kit that C++ calls
  directly from its headers, the build is the one hvigor and DevEco Studio know (CMake), and the core needs no new
  crates. The core's events come on a thread of their own and reach ArkTS's main thread through a thread-safe function
  (Android's "queqiao-events" thread); frames are fed by the decoder's own thread.
- **The picture**: the AVCodec kit's `OH_VideoDecoder` (H.264 and H.265, the hardware decoder first, then the system's
  default and its software one, each given up after repeated faults as on Android), rendering straight onto an
  XComponent's surface; the XComponent is placed where the picture is (fitted, zoomed, moved), so zoom and pan never
  touch the decoder. Its size comes from the keyframe's parameter set (SPS/PPS/VPS stay in the Annex B frame and go into
  the decoder with it); a keyframe is asked of the core while one is awaited and when the decoder stalls. The decoders'
  limits (largest size, the largest at 60 and 30 frames a second, from `OH_AVCapability`) go to the core as Android
  sends them, so the core's `decoder_short_side` and the Display page's note work the same.
- **The sound**: an OHAudio renderer in its low-latency (fast) mode, 48 kHz 16-bit stereo, whose write callback takes
  the samples from the core's jitter buffer (`qq_pull_audio`, new in the C interface: what Android's JNI `pullAudio`
  does); paused while the sound is idle, built again when its output changes, waiting after another app's interruption.
- **The pages** in the same look and words as Android's (English and Chinese, the same strings): login and sign-up,
  the device list (remove, wake up, the being-controlled banner, take control), help someone, the session (touch and
  mouse modes, two-finger scroll, pinch zoom and pan, the phone's keyboard through the input method framework so any
  language is typed, a keyboard and a mouse attached to the phone), the quick rail and the control center with its
  pages (Super Screen, Image quality, Screens, Peripherals, Security, More, Shortcuts, Network and the relay server),
  the files screen, the
  PC's password, the PC's notices, the mobile data warnings, pause while the app is away.

Where HarmonyOS differs from Android:
- The phone's clipboard can be read only from the system's Paste button (More page): the PC's copied text comes to
  the phone as on Android, the phone's goes to the PC with that button, never by itself.
- Files from the PC are kept in the app's own folder; each can be opened in an app that shows it or saved where the
  Files app shows it (the system's save dialog). A continuous task (data transfer) keeps transfers going in the
  background.
- Not yet: the small window (picture in picture), "Send to PC" from other apps' share sheets, a mouse's wheel and
  pointer capture, the Ctrl+Alt+Enter immersive mouse.

Building (no account and no DevEco Studio needed): the public OpenHarmony 5.0.0 SDK (API 12; `linux/*.zip` of
`ohos-sdk-windows_linux-public.tar.gz` unpacked into one folder), hvigor 5.8.9 and its OHOS plugin from the public npm
registry `https://repo.harmonyos.com/npm/` (`npm install @ohos/hvigor@5.8.9 @ohos/hvigor-ohos-plugin@5.8.9`), Node.js
18, Java 17, and the Rust targets `aarch64-unknown-linux-ohos` and `x86_64-unknown-linux-ohos`:

    OHOS_SDK_HOME=~/harmony/sdk/12 HVIGOR_HOME=~/harmony/hvigor NODE_HOME=~/harmony/node scripts/build_harmony.sh

It prints `HAP_BUILT mobile/harmony/entry/build/default/outputs/default/entry-default-unsigned.hap`. A release for
people needs the server built in (QUEQIAO_DEFAULT_SERVER and QUEQIAO_DEFAULT_PIN, as the Android build), or
QUEQIAO_NO_SERVER=1. The HAP is built against the OpenHarmony SDK (`runtimeOS` "OpenHarmony", device types "default"
and "tablet"); it uses only OpenHarmony APIs (no HarmonyOS-only kits).

On a device: a HarmonyOS NEXT phone installs only a HAP signed for it. With a Huawei developer account (free), DevEco
Studio's automatic signing makes the certificate and profile for the phone it is plugged into (USB debugging on), and
installs it; without DevEco Studio, AppGallery Connect gives a debug certificate and a debug profile listing the
phone's UDID, which `signingConfigs` in `mobile/harmony/build-profile.json5` then names. DevEco Studio's emulator
(x86_64, on a Windows or Mac computer with hardware virtualization) also needs the Huawei account to download its
images. Opened in DevEco Studio with the HarmonyOS SDK, the project may be switched to `runtimeOS` "HarmonyOS" (device
types "phone", "tablet", "2in1"). `QQ_SIGN=1 scripts/build_harmony.sh` signs it with the SDK's OpenHarmony test key, for
an OpenHarmony development board or emulator only.
