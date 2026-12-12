import GameController
import SwiftUI

/// The remote screen in SwiftUI: the UIKit view that shows the picture and takes the touches.
struct RemoteScreen: UIViewRepresentable {
    let mode: RemoteScreenView.Mode
    let keyboard: Bool
    let hardwareInput: Bool
    let tabletTouch: Bool
    let virtualMouse: Bool
    let gameMouse: Bool
    let sensitivity: CGFloat
    let coveredBottom: CGFloat
    let smallWindowAuto: Bool
    let made: (RemoteScreenView) -> Void

    func makeUIView(context: Context) -> RemoteScreenView {
        let view = RemoteScreenView(frame: .zero)
        made(view)
        return view
    }

    func updateUIView(_ view: RemoteScreenView, context: Context) {
        if view.mode != mode { view.mode = mode }
        view.configureInput(active: hardwareInput, keyboardPanel: keyboard)
        if view.tabletTouch != tabletTouch { view.tabletTouch = tabletTouch }
        if view.virtualMouse != virtualMouse { view.virtualMouse = virtualMouse }
        view.gameMouse = gameMouse
        view.sensitivity = sensitivity
        if view.coveredBottom != coveredBottom { view.coveredBottom = coveredBottom }
        if view.smallWindowAuto != smallWindowAuto { view.smallWindowAuto = smallWindowAuto }
    }

    static func dismantleUIView(_ view: RemoteScreenView, coordinator: ()) {
        view.stop()
    }
}

/// The first draw submits a black background and the connection controls.
/// Schedule the rest of the session in the next main-queue turn, with no timer.
private struct OpeningBackground: UIViewRepresentable {
    let ready: () -> Void

    final class Background: UIView {
        var onDraw: (() -> Void)?
        override func draw(_ rect: CGRect) {
            UIColor.black.setFill()
            UIRectFill(rect)
            if let onDraw {
                self.onDraw = nil
                DispatchQueue.main.async(execute: onDraw)
            }
        }
    }

    func makeUIView(context: Context) -> Background {
        let view = Background()
        view.onDraw = ready
        return view
    }

    func updateUIView(_ view: Background, context: Context) {}
}

/// The session's choices kept on this phone (the Android app's SessionChoices): the picture's and the zoom for each PC
/// (`pc`, its device id: each phone and PC their own; the user, 2026-12-05), a PC's first session starting from the
/// picture's choices last made on this phone; the input mode and the sound for the phone, whichever PC it controls.
struct KeptChoices {
    let pc: String
    private var store: UserDefaults { .standard }

    /// This PC's own key for `name`.
    private func mine(_ name: String) -> String { "pc.\(pc).\(name)" }

    private func int(_ key: String) -> Int? { store.object(forKey: key) as? Int }

    private func double(_ key: String) -> Double? { store.object(forKey: key) as? Double }

    var mode: RemoteScreenView.Mode { store.string(forKey: "mode") == "mouse" ? .mouse : .touch }
    var phoneMuted: Bool { store.bool(forKey: "phoneMuted") }
    var speakersMuted: Bool { store.bool(forKey: "speakersMuted") }
    /// The PC's monitors dark for anyone there (the privacy screen), kept for this PC only, as the desktop viewer keeps
    /// it: dark again from its next session's first picture, never carried to another PC (a user's report,
    /// 2026-12-07: it had to be turned on again at every session).
    var privacy: Bool { store.bool(forKey: mine("privacy")) }

    func privacy(_ on: Bool) { store.set(on, forKey: mine("privacy")) }
    /// When the session ends, the PC's speakers muted from here go back to how they were (on unless chosen off);
    /// kept beside the mute, as the phone's choice.
    var restoreSpeakers: Bool { store.object(forKey: "restoreSpeakers") as? Bool ?? true }
    func restoreSpeakers(_ on: Bool) { store.set(on, forKey: "restoreSpeakers") }
    /// The phone's microphone goes to this PC (the Peripherals page), kept for this PC only, as the desktop viewer
    /// keeps it: on again from its next session's first picture, never carried to another PC.
    var microphone: Bool { store.bool(forKey: mine("microphone")) }
    func microphone(_ on: Bool) { store.set(on, forKey: mine("microphone")) }
    /// While it goes there, that PC's default microphone is the one it comes out of (kept for this PC; on).
    var microphoneDefault: Bool { store.object(forKey: mine("microphoneDefault")) as? Bool ?? true }
    func microphoneDefault(_ on: Bool) { store.set(on, forKey: mine("microphoneDefault")) }
    var quality: String { store.string(forKey: mine("quality")) ?? store.string(forKey: "quality") ?? "balanced" }
    var fps: Int { int(mine("fps")) ?? int("fps") ?? 60 }
    var resolution: Int { int(mine("resolution")) ?? int("resolution") ?? 0 }
    /// The highest bitrate, kbit/s, instead of the quality's (a custom bitrate); 0: the quality's.
    var maxBitrate: Int { int(mine("maxBitrate")) ?? int("maxBitrate") ?? 0 }
    /// Windows' scale (%) chosen for a Super Screen; nil: from its size (`superScaleFor`).
    var superScale: Int? { int(mine("superScale")).flatMap { $0 > 0 ? $0 : nil } }
    /// Super Screen was on when this PC's last session ended: on again once its picture is here.
    var superOn: Bool { store.bool(forKey: mine("superOn")) }

    func superScale(_ scale: Int) { store.set(scale, forKey: mine("superScale")) }

    func superOn(_ on: Bool) { store.set(on, forKey: mine("superOn")) }

    /// A picture size asked for and not yet seen working (its short side; 0: none). A session that ends, or an app
    /// that dies, before the pictures went on for a while at that size leaves it here, and the next session starts at
    /// the PC's own size instead of asking for it again (as the Android app: a size that made the app die at every
    /// Connect until it was set back).
    var sizeTrial: Int { int(mine("sizeTrial")) ?? 0 }

    func sizeTrial(_ shortSide: Int) {
        store.set(shortSide, forKey: mine("sizeTrial"))
        // On the disk at once: the app may die right after.
        store.synchronize()
    }
    /// This PC's zoom as last left: the zoom (1 = the whole picture) and the picture's point at the view's centre.
    var zoom: (CGFloat, CGPoint) {
        (CGFloat(double(mine("zoom")) ?? 1),
         CGPoint(x: double(mine("zoomX")) ?? 0.5, y: double(mine("zoomY")) ?? 0.5))
    }

    /// The kept choices written as they are now: the picture's for this PC, and as the phone's last ones.
    func keep(mode: RemoteScreenView.Mode, phoneMuted: Bool, speakersMuted: Bool, quality: String, fps: Int,
              resolution: Int, maxBitrate: Int) {
        for key in [mine("maxBitrate"), "maxBitrate"] { store.set(maxBitrate, forKey: key) }
        store.set(mode == .mouse ? "mouse" : "touch", forKey: "mode")
        store.set(phoneMuted, forKey: "phoneMuted")
        store.set(speakersMuted, forKey: "speakersMuted")
        for key in [mine("quality"), "quality"] { store.set(quality, forKey: key) }
        for key in [mine("fps"), "fps"] { store.set(fps, forKey: key) }
        for key in [mine("resolution"), "resolution"] { store.set(resolution, forKey: key) }
    }

    func zoomed(_ zoom: CGFloat, _ at: CGPoint) {
        store.set(Double(zoom), forKey: mine("zoom"))
        store.set(Double(at.x), forKey: mine("zoomX"))
        store.set(Double(at.y), forKey: mine("zoomY"))
    }
}

/// The control center's pages, as the Android app's: the main page, and the pages its tiles and rows open.
private enum ToolsPage {
    case main, display, security, more, shortcuts, network, superScreen, peripherals, screens

    var title: LocalizedStringKey {
        switch self {
        case .main: return "Controls"
        case .display: return "Image quality"
        case .security: return "Security"
        case .more: return "More"
        case .shortcuts: return "Shortcuts"
        case .network: return "Network"
        case .superScreen: return "Super Screen"
        case .peripherals: return "Peripherals"
        case .screens: return "Screens"
        }
    }

    /// Where the back arrow goes: every page opens from the main page.
    var parent: ToolsPage { .main }
}

/// The session: the PC's picture filling the screen, the quick rail over its edge (on the right with the phone on its
/// side, along the bottom upright), the control center the rail's magpie opens, and the gesture guide on the first
/// session.
struct SessionView: View {
    @EnvironmentObject var engine: Engine
    let device: Device
    @State private var screenView: RemoteScreenView?
    @State private var preparePlayback = false
    /// The control center is open, and the page it shows.
    @State private var tools = false
    @State private var page = ToolsPage.main
    /// The keyboard panel is open (the rail's keyboard button), on its kept page (`keyboardTab`).
    @State private var keyboardPanel = false
    @AppStorage("keyboardTab") private var keyboardTab = KeyboardTab.input
    /// The PC keyboard's Ctrl, Shift, Alt and Win stay down until the next key once tapped (kept; off).
    @AppStorage("combineKeys") private var combineKeys = false
    @StateObject private var presses = PcKeyPresses { code, down in Engine.shared.key(code, down: down) }
    /// How much of the screen's bottom the keyboard panel (and the phone's keyboard under it) covers.
    @State private var coveredBottom: CGFloat = 0
    /// Screen touch: the fingers go to the PC as touch, where it takes it (kept; off).
    @AppStorage("tabletTouch") private var tabletTouchChoice = false
    /// A small touchpad with the mouse's buttons over the picture in touch mode (kept; off).
    @AppStorage("virtualMouse") private var virtualMouseChoice = false
    /// The mouse's buttons and wheel on the screen in mouse mode (kept; on).
    @AppStorage("mouseButtons") private var mouseButtonsChoice = true
    /// Moves go as movement while the PC hides its pointer (kept; on), times the sensitivity.
    @AppStorage("gameMouse") private var gameMouse = true
    @AppStorage("sensitivity") private var sensitivity = 1.0
    @StateObject private var controllers = Controllers()
    @State private var smallWindowActive = false
    /// The highest bitrate in kbit/s (0: the quality's), kept for this PC.
    @State private var maxBitrate = 0
    /// Super Screen asked to turn on: the question first (the PC's monitors go dark).
    @State private var askingSuper = false
    /// A notice of the PC's shown over the picture (10 s, or until tapped).
    @State private var shownNotice: Note?
    /// A picture size on trial: its check's number (a newer trial or its end makes an older check do nothing).
    @State private var trialCheck = 0
    @Environment(\.scenePhase) private var scenePhase
    /// The small window opens by itself when the app leaves the screen during a session (the More page; kept; off).
    @AppStorage("smallWindowAuto") private var smallWindowAuto = false
    @State private var mode = RemoteScreenView.Mode.touch
    /// The PC's sound is not played on the phone.
    @State private var muted = false
    @State private var password = ""
    @State private var audio: AudioPlayer?
    @State private var quality = "balanced"
    @State private var fps = 60
    /// The picture's short side at most, 0 for the PC's own.
    @State private var resolution = 0
    @State private var speakersMuted = false
    /// The PC's monitors dark for the session (starts off).
    @State private var privacy = false
    @State private var restoreSpeakers = true
    /// The phone's microphone to this PC, and whether that PC makes it its default one (kept for this PC).
    @State private var microphoneOn = false
    @State private var microphoneDefault = true
    /// A microphone button on the rail, to turn it on and off at once (shown by default).
    @AppStorage("microphoneOnRail") private var microphoneOnRail = true
    @State private var clipboardNote: LocalizedStringKey?
    @State private var toolsHeight: CGFloat = 0
    /// The whole screen's size, keyboard or not.
    @State private var screenSize = CGSize.zero
    @State private var connectedAt: Date?
    @State private var guideShown = false
    /// Held as chosen while the session is open; the device list turns as the phone's own setting says again.
    @AppStorage("turning") private var turning = Turning.auto
    /// The rail put away to a small tab, kept for the next session.
    @AppStorage("railHidden") private var railHidden = false
    /// Where the tab sits upright and on its side (`TabPlace.saved`; empty: the rail's own edge's middle), kept.
    @AppStorage("railTabPortrait") private var tabPortrait = ""
    @AppStorage("railTabLandscape") private var tabLandscape = ""
    /// How far a finger has dragged the tab (nil when none does); a drag the system cancels puts it back, sliding.
    @GestureState(resetTransaction: Transaction(animation: .easeOut(duration: 0.2)))
    private var tabDrag: CGSize? = nil
    /// When a drag of the tab last moved or ended: the button's tap that may come with the drag's end is no tap.
    @State private var tabMovedAt = Date.distantPast
    /// The figures shown in the picture's corner (the Network page's switch).
    @AppStorage("figuresOverlay") private var figuresOverlay = false
    @AppStorage("gestureGuideSeen") private var guideSeen = false
    /// The kept choices went to the PC (once, with the first picture).
    @State private var keptSent = false
    /// The files screen over the picture (the Files tile).
    @State private var filesShown = false

    /// The input mode, the sound and this PC's picture choices as kept from the last sessions (`KeptChoices`).
    init(device: Device) {
        self.device = device
        let kept = KeptChoices(pc: device.id)
        _mode = State(initialValue: kept.mode)
        _muted = State(initialValue: kept.phoneMuted)
        _speakersMuted = State(initialValue: kept.speakersMuted)
        _privacy = State(initialValue: kept.privacy)
        _restoreSpeakers = State(initialValue: kept.restoreSpeakers)
        _microphoneOn = State(initialValue: kept.microphone)
        _microphoneDefault = State(initialValue: kept.microphoneDefault)
        _quality = State(initialValue: kept.quality)
        _fps = State(initialValue: kept.fps)
        _resolution = State(initialValue: kept.resolution)
        _maxBitrate = State(initialValue: kept.maxBitrate)
    }

    /// The kept choices written as they are now.
    private func keepChoices() {
        KeptChoices(pc: device.id).keep(mode: mode, phoneMuted: muted, speakersMuted: speakersMuted, quality: quality,
                                        fps: fps, resolution: resolution, maxBitrate: maxBitrate)
    }

    /// The choices kept from the last sessions, sent once the first picture is here: those that differ from what a
    /// session starts with (the PC's own size, 60 fps, balanced, the quality's bitrate, its speakers on, no Super
    /// Screen, the whole picture). A picture size whose last trial failed (`KeptChoices.sizeTrial`) is not asked for
    /// again: the PC's own size, and the person is told why.
    private func sendKept() {
        let kept = KeptChoices(pc: device.id)
        audio?.muted = muted
        if fps != 60 || quality != "balanced" { engine.picture(fps: fps, quality: quality) }
        let failed = kept.sizeTrial
        if failed != 0 {
            kept.sizeTrial(0)
            resolution = 0
            keepChoices()
            engine.say(String(format: NSLocalizedString(
                "The last session ended soon after the picture was set to %lldp, so this one uses the PC's own size. You can choose it again on the Display page.",
                comment: ""), failed))
        } else if resolution != 0 {
            // On trial first: written before the app may die of it.
            startTrial(resolution)
            engine.resolution(resolution)
        }
        if maxBitrate != 0 { engine.maxBitrate(maxBitrate) }
        if speakersMuted { engine.muteSpeakers(true) }
        // The PC puts its speakers back unless told otherwise (also when they are muted later on).
        if !restoreSpeakers { engine.restoreSpeakers(false) }
        if privacy { engine.remote("privacy_on") }
        // This PC's microphone as last left with it: only where Queqiao may still use the microphone (never asked for
        // here: the person is told, and turning it on again asks).
        if !microphoneDefault { engine.microphoneDefault(false) }
        if microphoneOn {
            if MicrophonePermission.granted {
                engine.microphone(true)
            } else {
                engine.say(NSLocalizedString(
                    "Your microphone was not sent: Queqiao may no longer use it. Turn it on again on the Peripherals page.",
                    comment: ""))
            }
        }
        // This PC's Super Screen, on when its last session ended (the person agreed to it then), and its zoom.
        if kept.superOn { superScreen(true) }
        let (zoom, at) = kept.zoom
        if zoom > 1 { screenView?.restoreZoom(zoom, at) }
    }

    /// The phone's microphone to this PC, or not (kept for it): on only where Queqiao may use the microphone (the
    /// system asks the first time; refused, the person is told where to allow it).
    private func setMicrophone(_ on: Bool) {
        let kept = KeptChoices(pc: device.id)
        microphoneOn = on
        guard on else {
            kept.microphone(false)
            engine.microphone(false)
            return
        }
        MicrophonePermission.ask { granted in
            guard microphoneOn else { return }
            guard granted else {
                microphoneOn = false
                kept.microphone(false)
                engine.say(NSLocalizedString(
                    "Queqiao may not use this phone's microphone: allow it in Settings › Queqiao › Microphone.", comment: ""))
                return
            }
            kept.microphone(true)
            engine.microphone(true)
        }
    }

    /// Whether that PC makes the microphone its default one while it goes there (kept for this PC).
    private func setMicrophoneDefault(_ on: Bool) {
        microphoneDefault = on
        KeptChoices(pc: device.id).microphoneDefault(on)
        engine.microphoneDefault(on)
    }

    /// How the phone's microphone is now, in a few words: waiting for a program there, heard there, or refused.
    private var microphoneStatus: String {
        let state = engine.microphoneState
        if !state.on { return NSLocalizedString("On: starts with the session", comment: "") }
        if state.refused { return NSLocalizedString("That PC could not take it", comment: "") }
        if state.record && state.tells == true {
            return String(format: NSLocalizedString("Recording: %@ can hear you", comment: ""),
                          Engine.programs(state.listening))
        }
        if state.record { return NSLocalizedString("Recording: that PC hears this phone", comment: "") }
        return NSLocalizedString("On: waiting for a program on that PC to use it", comment: "")
    }

    /// `shortSide` on trial until the session has gone on with pictures for 8 s with it.
    private func startTrial(_ shortSide: Int) {
        KeptChoices(pc: device.id).sizeTrial(shortSide)
        trialCheck += 1
        checkTrial(trialCheck)
    }

    private func checkTrial(_ check: Int) {
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) {
            guard check == trialCheck else { return }
            let stage = engine.session.stage
            if stage == "picture" && engine.figures.fps > 0 {
                endTrial()
            } else if ["picture", "connecting", "connected"].contains(stage) {
                // Not seen working yet (connecting again, the app out of sight): later.
                checkTrial(check)
            }
        }
    }

    private func endTrial() {
        trialCheck += 1
        let kept = KeptChoices(pc: device.id)
        if kept.sizeTrial != 0 { kept.sizeTrial(0) }
    }

    /// The scales offered for a Super Screen.
    static let superScales = [100, 125, 150, 200]

    /// The scale (%) for a Super Screen `lines` high, shown on a phone: things as large as on a laptop's 720 lines at
    /// 100 % (720: 100 %, 1080: 150 %, 1440: 200 %), the nearest offered.
    static func superScaleFor(_ lines: Int) -> Int {
        superScales.min { abs($0 - lines * 100 / 720) < abs($1 - lines * 100 / 720) } ?? 100
    }

    /// Super Screen on: a virtual screen on the PC of this phone's own resolution, held on its side (long side x
    /// short side; even numbers, as encoders want), at the session's frame rate and the chosen scale or one from its
    /// size. Off: the PC's own screens again.
    private func superScreen(_ on: Bool) {
        let kept = KeptChoices(pc: device.id)
        kept.superOn(on)
        guard on else {
            engine.superScreen(width: 0, height: 0, refresh: 0, scale: 0)
            return
        }
        let pixels = UIScreen.main.nativeBounds.size
        let long = Int(max(pixels.width, pixels.height)) & ~1
        let short = Int(min(pixels.width, pixels.height)) & ~1
        let width = min(max(long, 640), 7680)
        let height = min(max(short, 480), 4320)
        engine.superScreen(width: width, height: height, refresh: SessionView.frameRates.last ?? 60,
                           scale: kept.superScale ?? SessionView.superScaleFor(height))
    }

    /// A new scale: at once on the Super Screen that is on (the virtual screen stays).
    private func superScale(_ scale: Int) {
        KeptChoices(pc: device.id).superScale(scale)
        let now = engine.superScreen
        if now.on { engine.superScreen(width: now.width, height: now.height, refresh: SessionView.frameRates.last ?? 60, scale: scale) }
    }

    /// A pacing change keeps the current virtual display and its contents.
    private func setPicture(fps newFps: Int? = nil, quality newQuality: String? = nil) {
        if let newFps { fps = newFps }
        if let newQuality { quality = newQuality }
        engine.picture(fps: fps, quality: quality)
        keepChoices()
    }

    /// UI tests start the app with this argument: the gesture guide never shows.
    private static let skipGuide = ProcessInfo.processInfo.arguments.contains("-queqiaoSkipGuide")
    /// The Simulator test's views, by ";" (QUEQIAO_TEST_SHOW; nothing sets it on a phone): one every 4 s from 3 s after
    /// the first picture, each pictured by the test: "tools:<page>" (main, display, super, peripherals, shortcuts),
    /// "keyboard:<page>" (input, shortcuts, pc), "mouse" (mouse mode with its buttons), "virtual" (the virtual mouse),
    /// "files" (the files screen), "landscape" and "portrait" (the phone held so, as the Rotate tile does), "small_window" (the Small window tile), "relay_on" ("Always through a relay server" on: kept, so for a views run's last
    /// step only).
    private static let testViews = ProcessInfo.processInfo.environment["QUEQIAO_TEST_SHOW"]?
        .split(separator: ";").map(String.init) ?? []

    /// A shortcut of the keyboard panel or the Shortcuts page: its keys, or the PC's command (none while view only).
    private func send(_ shortcut: Shortcut) {
        guard !engine.viewOnly else { return }
        if shortcut.command.isEmpty { screenView?.combo(shortcut.codes) } else { engine.remote(shortcut.command) }
    }

    /// Screen touch in effect: touch mode, the switch on, and a PC that takes touch.
    private var tabletTouch: Bool { mode == .touch && tabletTouchChoice && engine.inputKinds.touch }

    /// The phone's own keyboard is up: the keyboard panel open on its first page.
    private var phoneKeyboard: Bool { keyboardPanel && keyboardTab == .input }

    /// The phone on its side (or a wide window): the rail stands at the right edge, else it lies along the bottom.
    private var wide: Bool { screenSize.width > screenSize.height }

    private var hardwareInput: Bool {
        scenePhase == .active && engine.session.stage == "picture" && !engine.viewOnly
            && !tools && !guideShown && !filesShown && !engine.session.passwordNeeded && !askingSuper
            && !smallWindowActive
    }

    var body: some View {
        if engine.filesOnly {
            // For files only: the files screen is the session, and leaving it ends it.
            FilesView(device: device) { engine.disconnect() }
                .onReceive(engine.$session) { state in
                    // No picture and no sound from the PC while only files move.
                    if state.stage == "picture" && !keptSent {
                        keptSent = true
                        engine.pause(true, sound: false)
                    }
                }
        } else {
            ZStack {
                if preparePlayback || engine.session.stage == "picture" || engine.session.passwordNeeded {
                    pictureSession
                } else {
                    // Commit the lightweight connection screen before AVAudioEngine,
                    // the decoder, layouts and controllers are created.
                    OpeningBackground { preparePlayback = true }.ignoresSafeArea()
                }
                if engine.session.stage != "picture" {
                    stageView
                }
            }
            .statusBarHidden(true)
        }
    }

    private var pictureSession: some View {
        ZStack {
            // The whole screen's size, whether the keyboard is up or not: which way the rail goes.
            GeometryReader { whole in
                Color.black
                    .preference(key: ScreenSize.self, value: whole.size)
                    .onAppear { screenSize = whole.size }
            }
            .ignoresSafeArea()
            .onPreferenceChange(ScreenSize.self) { screenSize = $0 }
            RemoteScreen(mode: mode, keyboard: phoneKeyboard, hardwareInput: hardwareInput, tabletTouch: tabletTouch,
                         virtualMouse: mode == .touch && virtualMouseChoice, gameMouse: gameMouse,
                         sensitivity: CGFloat(sensitivity), coveredBottom: coveredBottom,
                         smallWindowAuto: smallWindowAuto && engine.session.stage == "picture") { [device] view in
                // Zoomed or moved by the fingers: kept for the next session with this PC.
                view.onZoomed = { zoom, at in KeptChoices(pc: device.id).zoomed(zoom, at) }
                view.onSmallWindow = { shown in smallWindowChanged(shown) }
                view.onSmallWindowFailure = {
                    engine.say(NSLocalizedString("Could not start Picture in Picture. Try again.", comment: ""))
                }
                DispatchQueue.main.async { screenView = view }
            }
            .ignoresSafeArea()
            .allowsHitTesting(engine.session.stage == "picture")
            if figuresOverlay && engine.session.stage == "picture" {
                figuresLabel
            }
            mouseOverlay
            noticeCard
            if keyboardPanel {
                keyboardLayer
            }
            if engine.session.stage == "picture" {
                controls
                    .allowsHitTesting(!smallWindowActive)
                    .accessibilityHidden(smallWindowActive)
            }
            if guideShown {
                GestureGuide {
                    guideSeen = true
                    withAnimation(.easeOut(duration: 0.2)) { guideShown = false }
                }
                .transition(.opacity)
            }
            if smallWindowActive && engine.session.stage == "picture" {
                smallWindowPlaceholder
            }
        }
        .onAppear {
            UIApplication.shared.isIdleTimerDisabled = true
            audio = AudioPlayer()
            audio?.muted = muted
            engine.player = audio
            turning.apply()
            controllers.limit = engine.inputKinds.gamepads
            controllers.start()
        }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            Turning.auto.apply()
            audio?.stop()
            audio = nil
            controllers.stop()
            presses.releaseAll()
            // A size on trial that had its pictures counts as working; one without them stays on trial.
            if engine.figures.fps > 0 { endTrial() }
        }
        .onReceive(engine.$session) { state in sessionChanged(state) }
        .onReceive(engine.$inputKinds) { kinds in controllers.limit = kinds.gamepads }
        .onReceive(engine.$viewOnly) { on in controllers.viewOnly = on }
        .onReceive(engine.$pcNotice) { note in showNotice(note) }
        .onChange(of: scenePhase) { phase in phaseChanged(phase) }
        .onChange(of: keyboardPanel) { open in
            if !open {
                presses.releaseAll()
                coveredBottom = 0
            }
        }
        .onPreferenceChange(PanelTop.self) { top in
            coveredBottom = keyboardPanel && top > 0 ? max(0, screenSize.height - top) : 0
        }
        .alert("The PC is locked", isPresented: Binding(
            get: { engine.session.passwordNeeded }, set: { _ in })) {
            SecureField("Password", text: $password)
            Button("Unlock") {
                engine.password(password)
                password = ""
            }
            Button("Disconnect", role: .cancel) { engine.disconnect() }
        } message: {
            Text("Type the PC's Windows password to unlock it.")
        }
        .alert("Use Super Screen?", isPresented: $askingSuper) {
            Button("Turn on") { superScreen(true) }
                .accessibilityIdentifier("super_confirm")
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The PC's own monitors go dark and its windows move to a screen shaped like this phone. Turning it off or leaving the session brings them back.")
        }
        .fullScreenCover(isPresented: $filesShown) {
            FilesView(device: device) { filesShown = false }.environmentObject(engine)
        }
    }

    /// The session's stage as it goes: when it connected (the Network page's "Connected for"), and the gesture guide
    /// once when the first picture arrives.
    private func sessionChanged(_ state: SessionState) {
        if connectedAt == nil && (state.stage == "connected" || state.stage == "picture") {
            connectedAt = Date()
        }
        if state.stage == "picture" && !keptSent {
            keptSent = true
            sendKept()
            for (i, view) in SessionView.testViews.enumerated() {
                DispatchQueue.main.asyncAfter(deadline: .now() + 3 + 4 * Double(i)) { showForTest(view) }
            }
        }
        if state.stage == "picture" && !guideSeen && !SessionView.skipGuide && !guideShown {
            withAnimation(.easeOut(duration: 0.2)) { guideShown = true }
        }
    }

    /// The app left the phone's screen (another app, the home screen, the screen off): the PC makes no pictures and
    /// sends its sound only when it plays here, until the app is back; then a keyframe at once. The session itself
    /// goes on in the background (the audio background mode keeps the app running while its sound engine runs).
    /// Nothing stays held on the PC meanwhile: controllers at rest, the keyboard panel's keys up.
    ///
    /// The small window keeps the picture: while it shows, nothing pauses. One that opens by itself opens as the app
    /// goes, so the pause waits a moment for it.
    private func phaseChanged(_ phase: ScenePhase) {
        guard engine.session.stage == "picture" || engine.session.stage == "connected" else { return }
        switch phase {
        case .background:
            controllers.release(gone: false)
            presses.releaseAll()
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) {
                guard UIApplication.shared.applicationState == .background, screenView?.smallWindowShown != true
                else { return }
                engine.pause(true, sound: !muted)
            }
        case .active:
            engine.pause(false, sound: !muted)
        default:
            break
        }
    }

    /// The small window opened or closed: closed with the app away, the picture pauses as for any time away; opened
    /// with it away (after the pause), the pictures come again.
    private func smallWindowChanged(_ shown: Bool) {
        smallWindowActive = shown
        if shown {
            controllers.release(gone: false)
            presses.releaseAll()
            keyboardPanel = false
            tools = false
        }
        guard UIApplication.shared.applicationState == .background,
              engine.session.stage == "picture" || engine.session.stage == "connected" else { return }
        engine.pause(!shown, sound: !muted)
    }

    // The display layer stays mounted for AVKit. Cover its inactive placeholder
    // and prevent pointer input while the live picture is in the floating window.
    private var smallWindowPlaceholder: some View {
        ZStack {
            Q.night.ignoresSafeArea()
            VStack(spacing: 14) {
                Image(systemName: "pip.fill").font(.system(size: 34)).foregroundColor(Q.gold)
                Text(device.name).font(.title2.bold()).foregroundColor(Q.nightText).lineLimit(1)
                Text("Picture in Picture is on. Go to the Home Screen to keep watching.")
                    .foregroundColor(Q.nightMuted).multilineTextAlignment(.center)
                GoldButton(title: "Return to full screen") { screenView?.restoreFullScreen() }
                    .frame(width: 210).accessibilityIdentifier("pip_restore")
            }.padding(24)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity).contentShape(Rectangle())
    }

    /// The Small window tile: the picture into a small window now (it shows over other apps once this one is left).
    private func smallWindowNow() {
        guard engine.session.stage == "picture", !engine.session.passwordNeeded else {
            engine.say(NSLocalizedString("The small window cannot open now: it needs the PC's picture first.", comment: ""))
            return
        }
        guard RemoteScreenView.smallWindowSupported else {
            engine.say(NSLocalizedString("This phone has no small window (picture in picture).", comment: ""))
            return
        }
        if screenView?.startSmallWindow() != true {
            engine.say(NSLocalizedString("The small window cannot open now: it needs the PC's picture first.", comment: ""))
        }
    }

    private func showNotice(_ note: Note?) {
        guard let note else { return }
        withAnimation(.easeOut(duration: 0.2)) { shownNotice = note }
        DispatchQueue.main.asyncAfter(deadline: .now() + 10) {
            if shownNotice == note { withAnimation(.easeOut(duration: 0.2)) { shownNotice = nil } }
        }
    }

    // MARK: The stage, the figures on the picture

    /// Connecting, waiting for the picture or why the session did not start, over the black screen.
    private var stageView: some View {
        VStack(spacing: 12) {
            if !stopped { ProgressView().tint(Q.gold) }
            Text(stageText).font(.system(size: 15)).foregroundColor(Q.nightText)
                .multilineTextAlignment(.center)
                .accessibilityIdentifier("stage")
            if stopped {
                // "Always through a relay server" and no relay could carry it: the direct way, this once, at the
                // person's tap (the switch stays on for the next sessions).
                if engine.session.stage == "failed" && engine.session.noRelay {
                    GoldButton(title: "Connect directly this once") {
                        engine.connect(device, directOnce: true, filesOnly: engine.filesOnly)
                    }
                    .frame(width: 240)
                    .accessibilityIdentifier("direct_once")
                }
                GoldButton(title: "Back") { engine.disconnect() }.frame(width: 200)
            } else {
                Button("Cancel") { engine.disconnect() }
                    .foregroundColor(Q.gold)
                    .frame(minWidth: 120, minHeight: 44)
                    .accessibilityIdentifier("cancel_connect")
            }
        }
        .padding(24)
        // Another device of the account has it: asked whether to take control (Cancel: it keeps it).
        .takeOverAlert(
            controller: engine.session.controller,
            isPresented: Binding(
                get: { engine.session.stage == "busy" && engine.session.mayTakeOver }, set: { _ in }),
            onCancel: { engine.disconnect() },
            onTakeOver: { engine.connect(device, takeOver: true, filesOnly: engine.filesOnly) })
    }

    /// The session did not start (it failed, or another device has the PC): Back instead of the spinner.
    private var stopped: Bool { engine.session.stage == "failed" || engine.session.stage == "busy" }

    private var stageText: String {
        switch engine.session.stage {
        case "failed":
            if engine.session.noRelay {
                return NSLocalizedString("No relay server can carry this session now, and “Always through a relay server” is on.", comment: "")
            }
            return String(format: NSLocalizedString("Could not connect: %@", comment: ""), engine.session.message)
        case "busy":
            // Another device has the PC (the take-over question is asked over this).
            if engine.session.controller.isEmpty {
                return String(format: NSLocalizedString("%@ is in a session with someone helping from another account.", comment: ""), device.name)
            }
            return String(format: NSLocalizedString("%@ is controlling %@ now.", comment: ""), engine.session.controller, device.name)
        case "connected":
            return NSLocalizedString("Connected, waiting for the picture…", comment: "")
        default:
            return String(format: NSLocalizedString("Connecting to %@…", comment: ""), device.name)
        }
    }

    /// What the PC said, whole, at the top over the picture: gone after 10 s or when tapped.
    @ViewBuilder private var noticeCard: some View {
        if let note = shownNotice {
            VStack {
                Text(note.text)
                    .font(.system(size: 14))
                    .foregroundColor(Q.nightText)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .frame(maxWidth: 520)
                    .background(Q.night.opacity(0.92))
                    .cornerRadius(12)
                    .onTapGesture { withAnimation(.easeOut(duration: 0.2)) { shownNotice = nil } }
                    .accessibilityIdentifier("pc_notice")
                Spacer(minLength: 0)
            }
            .padding(.top, 12)
            .padding(.horizontal, 16)
            .transition(.opacity)
        }
    }

    /// The mouse on the screen, once the picture shows and input goes to the PC (not over the keyboard panel): its
    /// buttons and wheel in mouse mode, the virtual mouse in touch mode, as switched.
    @ViewBuilder private var mouseOverlay: some View {
        if engine.session.stage == "picture" && !engine.viewOnly && !keyboardPanel && !tools {
            if mode == .mouse && mouseButtonsChoice {
                MouseButtons(engine: engine, wide: wide)
            } else if mode == .touch && virtualMouseChoice {
                VirtualMouse(engine: engine, wide: wide) { dx, dy, ms in screenView?.nudgePointer(dx, dy, ms: ms) }
            }
        }
    }

    /// The keyboard panel at the bottom, above the phone's keyboard when it is up: upright above the rail, on the
    /// phone's side left of it. Its top is measured (`PanelTop`): the picture may move above it.
    private var keyboardLayer: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 0)
            KeyboardPanel(
                wide: wide, tab: keyboardTab, presses: presses,
                onTab: { tab in
                    presses.releaseAll()
                    keyboardTab = tab
                },
                onClose: { keyboardPanel = false },
                onCombine: { on in
                    combineKeys = on
                    presses.combining(on)
                    if on { engine.say(NSLocalizedString("Combine: tap Ctrl, Shift, Alt or Win, then a key", comment: "")) }
                },
                onShortcut: { send($0) },
                screenHeight: screenSize.height)
                .background(GeometryReader { panel in
                    Color.clear.preference(key: PanelTop.self, value: panel.frame(in: .global).minY)
                })
        }
        .padding(.trailing, wide && !railHidden ? 68 : 0)
        .padding(.bottom, !wide && !railHidden ? 64 : 0)
        .transition(.move(edge: .bottom))
        .onAppear { presses.combining(combineKeys) }
    }

    /// The small label of figures in the top-left corner, over the picture (it takes no touches).
    private var figuresLabel: some View {
        VStack {
            HStack {
                Text(overlayText)
                    .font(.system(size: 11, weight: .medium).monospacedDigit())
                    .foregroundColor(Q.nightText)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(Q.night.opacity(0.7))
                    .cornerRadius(8)
                Spacer(minLength: 0)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
        .allowsHitTesting(false)
    }

    private var relayed: Bool { engine.figures.relayed || engine.session.relayed }

    /// The relay's place, in the phone's language.
    private var relayPlace: String {
        let chinese = Locale.preferredLanguages.first?.hasPrefix("zh") == true
        return chinese ? engine.session.relayZh : engine.session.relay
    }

    private var rttText: String {
        guard let rtt = engine.figures.rttMs else { return "—" }
        return String(format: "%.0f ms", rtt)
    }

    private var overlayText: String {
        var parts: [String] = []
        if let rtt = engine.figures.rttMs { parts.append(String(format: "%.0f ms", rtt)) }
        parts.append(String(format: "%.0f fps", engine.figures.fps))
        parts.append(String(format: "%.1f Mbit/s", engine.figures.mbps))
        return parts.joined(separator: " · ")
    }

    // MARK: The rail and the control center

    /// The rail (or the tab it is put away to) and the control center, inside the safe area. Upright, the rail stays
    /// above the phone's keyboard; on its side the keyboard covers the rail's lower end, its first buttons (the magpie,
    /// the keyboard) stay above it.
    private var controls: some View {
        GeometryReader { space in
            ZStack(alignment: wide ? .trailing : .bottom) {
                if tools {
                    // A tap on the picture beside the panel closes it.
                    Color.clear
                        .ignoresSafeArea()
                        .contentShape(Rectangle())
                        .onTapGesture { setTools(false) }
                }
                if railHidden {
                    showTab(space)
                } else if wide {
                    HStack(alignment: .top, spacing: 8) {
                        if tools {
                            panel(maxHeight: space.size.height)
                                .padding(.vertical, 8)
                                .transition(.move(edge: .trailing))
                        }
                        rail
                    }
                } else {
                    VStack(spacing: 0) {
                        if tools {
                            // At most 60% of the screen's height, scrolled when the page needs more.
                            panel(maxHeight: space.size.height * 0.6)
                                .transition(.move(edge: .bottom))
                        }
                        rail
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: wide ? .trailing : .bottom)
        }
        .ignoresSafeArea(.keyboard, edges: wide ? Edge.Set.all : Edge.Set())
    }

    /// One of the Simulator test's views (`testViews`), on its own.
    private func showForTest(_ view: String) {
        let parts = view.split(separator: ":").map(String.init)
        let arg = parts.count > 1 ? parts[1] : ""
        // The test pictures the screen once this is on its output (simctl launch --console).
        defer { DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
            // Standard error: unbuffered (standard output to a pipe would keep it until the app ends).
            FileHandle.standardError.write(Data("QQTEST view \(view)\n".utf8))
        } }
        setTools(false)
        keyboardPanel = false
        filesShown = false
        switch parts.first ?? "" {
        case "files":
            filesShown = true
        case "tools":
            setTools(true)
            let pages: [String: ToolsPage] = ["display": .display, "super": .superScreen, "peripherals": .peripherals,
                                              "shortcuts": .shortcuts, "network": .network, "more": .more,
                                              "screens": .screens, "security": .security]
            page = pages[arg] ?? .main
        case "keyboard":
            keyboardTab = KeyboardTab(rawValue: arg) ?? .pc
            keyboardPanel = true
        case "mouse":
            mode = .mouse
            mouseButtonsChoice = true
        case "virtual":
            mode = .touch
            virtualMouseChoice = true
        case "small_window":
            smallWindowNow()
        case "relay_on":
            engine.chooseRelay(RelayChoice(always: true, server: ""))
        case "landscape", "portrait":
            turning = parts[0] == "landscape" ? .landscape : .portrait
            turning.apply()
        default:
            break
        }
    }

    private func setTools(_ open: Bool) {
        if open {
            page = .main
            // The control center and the keyboard panel do not fit together: the keyboard panel goes.
            keyboardPanel = false
        } else {
            clipboardNote = nil
        }
        withAnimation(.easeOut(duration: 0.2)) { tools = open }
    }

    /// The keyboard panel opened (on its kept page: the phone's keyboard comes up with it on the first) or closed.
    private func toggleKeyboard() {
        withAnimation(.easeOut(duration: 0.2)) { keyboardPanel.toggle() }
        if keyboardPanel && tools { setTools(false) }
    }

    /// The quick rail: the magpie (the control center), the keyboard, the desktop (Win+D), the windows (Win+Tab), and
    /// the chevron that puts it away, evenly spaced along it (the space before, between and after them alike), on the
    /// right in landscape and along the bottom upright, as the Android app's (the user, 2026-12-06).
    @ViewBuilder private var rail: some View {
        if wide {
            VStack(spacing: 0) {
                Spacer(minLength: 0)
                railItems
                Spacer(minLength: 0)
            }
            .padding(.vertical, 8)
            .frame(width: 68)
            .frame(maxHeight: .infinity)
            .background(Q.night.opacity(0.88).ignoresSafeArea(.container, edges: [.vertical, .trailing]))
            .contentShape(Rectangle())
            .highPriorityGesture(
                DragGesture(minimumDistance: 10, coordinateSpace: .global).onEnded { drag in
                    guard wide, !railHidden, engine.session.stage == "picture",
                          let target = RailScreenSwipe.target(current: engine.currentScreen, count: engine.screenCount,
                                                              translation: drag.translation, velocity: drag.velocity)
                    else { return }
                    engine.showScreen(target)
                },
                including: engine.screenCount > 1 && engine.session.stage == "picture" ? .all : .subviews
            )
        } else {
            HStack(spacing: 0) {
                Spacer(minLength: 0)
                railItems
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 6)
            .frame(height: 64)
            .frame(maxWidth: .infinity)
            .background(Q.night.opacity(0.88).ignoresSafeArea(.container, edges: [.horizontal, .bottom]))
        }
    }

    /// The rail's buttons and its chevron with the spaces between them; the keyboard, desktop and windows buttons are
    /// dimmed while view only (they would send keys).
    @ViewBuilder private var railItems: some View {
        let input = !engine.viewOnly
        QRailButton(title: "Controls", image: Image("Magpie"), symbol: false, on: tools, width: wide ? 64 : nil,
                    id: "rail_controls") { setTools(!tools) }
        Spacer(minLength: 0)
        QRailButton(title: "Keyboard", image: Image(systemName: "keyboard"), symbol: true, on: keyboardPanel,
                    width: wide ? 64 : nil, id: "rail_keyboard") { toggleKeyboard() }
            .disabled(!input)
            .opacity(input ? 1 : 0.4)
        Spacer(minLength: 0)
        QRailButton(title: "Desktop", image: Image(systemName: "desktopcomputer"), symbol: true, on: false,
                    width: wide ? 64 : nil, id: "rail_desktop") { screenView?.combo([Keys.win, Keys.d]) }
            .disabled(!input)
            .opacity(input ? 1 : 0.4)
        Spacer(minLength: 0)
        QRailButton(title: "Windows", image: Image(systemName: "square.grid.2x2"), symbol: true, on: false,
                    width: wide ? 64 : nil, id: "rail_windows") { screenView?.combo([Keys.win, Keys.tab]) }
            .disabled(!input)
            .opacity(input ? 1 : 0.4)
        Spacer(minLength: 0)
        // The microphone, where the person put it on the rail (the Peripherals page): gold while on, with a green dot
        // while the phone records (a program there uses it).
        if microphoneOnRail {
            QRailButton(title: "Mic", image: Image(systemName: microphoneOn ? "mic.fill" : "mic.slash"), symbol: true,
                        on: microphoneOn, width: wide ? 64 : nil, id: "rail_microphone") { setMicrophone(!microphoneOn) }
                .overlay(alignment: .top) {
                    if microphoneOn && engine.microphoneState.record {
                        Circle().fill(Q.online).frame(width: 7, height: 7).offset(x: 12, y: 6)
                    }
                }
            Spacer(minLength: 0)
        }
        hideButton
    }

    private var hideButton: some View {
        Button {
            setTools(false)
            withAnimation(.easeOut(duration: 0.2)) { railHidden = true }
        } label: {
            Image(systemName: wide ? "chevron.right" : "chevron.down")
                .font(.system(size: 14, weight: .semibold))
                .foregroundColor(Q.nightMuted)
                .frame(width: wide ? 60 : 40, height: wide ? 36 : 54)
                .contentShape(Rectangle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityLabel(Text("Hide"))
        .accessibilityIdentifier("rail_hide")
    }

    /// The put-away rail: a small magpie tab half past the safe area's edge (at most 12 points past the screen's own
    /// edge where there is no inset, so most of it stays to be tapped), at the middle of the rail's own edge until it
    /// is dragged elsewhere. A tap brings the rail back where it always is. A drag (past 10 points, the picture's own
    /// slop) moves the tab with the finger; let go, it slides to the nearest edge and keeps its place along it
    /// (`TabRoom.snap`), upright and on its side each. Its touches stay with it: the picture below never gets them.
    private func showTab(_ space: GeometryProxy) -> some View {
        let insets = space.safeAreaInsets
        let room = TabRoom(size: space.size, left: insets.leading, top: insets.top, right: insets.trailing,
                           bottom: insets.bottom)
        let place = TabPlace(saved: wide ? tabLandscape : tabPortrait) ?? TabPlace.standard(wide: wide)
        let rest = room.center(place)
        let at = tabDrag.map { room.clamp(CGPoint(x: rest.x + $0.width, y: rest.y + $0.height)) } ?? rest
        return Button {
            // The end of a drag is no tap (the drag's end may come just before this or just after).
            guard tabDrag == nil, Date().timeIntervalSince(tabMovedAt) > 0.3 else { return }
            withAnimation(.easeOut(duration: 0.2)) { railHidden = false }
        } label: {
            Image("Magpie").renderingMode(.original).resizable().scaledToFit().frame(width: 24, height: 24)
                .frame(width: 40, height: 40)
                .background(Q.night.opacity(0.78))
                .clipShape(Circle())
                .overlay(Circle().stroke(Q.gold, lineWidth: 1.5))
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityLabel(Text("Controls"))
        .accessibilityIdentifier("rail_show")
        // Beside the button's own tap, which it keeps; in the screen's coordinates, which do not move with the tab.
        .simultaneousGesture(
            DragGesture(minimumDistance: 10, coordinateSpace: .global)
                .updating($tabDrag) { drag, held, _ in held = drag.translation }
                .onChanged { _ in tabMovedAt = Date() }
                .onEnded { drag in
                    tabMovedAt = Date()
                    let moved = drag.translation
                    let end = room.clamp(CGPoint(x: rest.x + moved.width, y: rest.y + moved.height))
                    let saved = room.snap(end).saved
                    withAnimation(.easeOut(duration: 0.2)) {
                        if wide { tabLandscape = saved } else { tabPortrait = saved }
                    }
                })
        .position(at)
    }

    /// The control center: beside the rail, the screen's height less a margin, on the phone's side; a sheet above the
    /// rail, at most `maxHeight`, upright. A sub-page has a fixed top bar (back arrow, title) over the page, which
    /// scrolls; the main page has none (a tap beside the panel, or the magpie, closes it).
    private func panel(maxHeight: CGFloat) -> some View {
        let barHeight: CGFloat = page == .main ? 0 : 52
        return VStack(spacing: 0) {
            if page != .main {
                subPageBar.frame(height: barHeight)
            }
            ScrollView {
                pageContent
                    .padding(.horizontal, 16)
                    .padding(.top, page == .main ? 16 : 4)
                    .padding(.bottom, 16)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(GeometryReader { rows in
                        Color.clear.preference(key: ToolsHeight.self, value: rows.size.height)
                    })
            }
            .frame(height: wide ? nil : scrollHeight(maxHeight - barHeight))
            .onPreferenceChange(ToolsHeight.self) { toolsHeight = $0 }
        }
        .frame(width: wide ? min(400, screenSize.width * 0.46) : nil)
        .frame(maxHeight: wide ? CGFloat.infinity : nil)
        .background(Q.night)
        .clipShape(PanelShape(radius: 16, allCorners: wide))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("tools")
    }

    /// The page's own height up to `cap`, scrolled beyond it.
    private func scrollHeight(_ cap: CGFloat) -> CGFloat {
        let limit = max(cap, 80)
        return toolsHeight == 0 ? limit : min(toolsHeight, limit)
    }

    /// A sub-page's top bar: the back arrow and the page's title, centred.
    private var subPageBar: some View {
        ZStack {
            Text(page.title)
                .font(.system(size: 16, weight: .semibold))
                .foregroundColor(Q.nightText)
                .lineLimit(1)
                .padding(.horizontal, 44)
            HStack {
                Button {
                    page = page.parent
                } label: {
                    Image(systemName: "chevron.left")
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundColor(Q.nightText)
                        .frame(width: 40, height: 40)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PlainButtonStyle())
                .accessibilityLabel(Text("Back"))
                .accessibilityIdentifier("tools_back")
                Spacer(minLength: 0)
            }
        }
        .padding(.horizontal, 8)
    }

    @ViewBuilder private var pageContent: some View {
        switch page {
        case .main: mainPage
        case .display: displayPage
        case .security: securityPage
        case .more: morePage
        case .shortcuts: shortcutsPage
        case .network: networkPage
        case .superScreen: superScreenPage
        case .peripherals: peripheralsPage
        case .screens: screensPage
        }
    }

    private func sectionTitle(_ title: LocalizedStringKey) -> some View {
        Text(title).font(.system(size: 13)).foregroundColor(Q.nightMuted)
    }

    // MARK: The main page

    private var mainPage: some View {
        VStack(alignment: .leading, spacing: 16) {
            tiles
            // The game mouse's sensitivity, right under the tiles (as the Android app's, the user, 2026-12-05).
            VStack(alignment: .leading, spacing: 8) {
                sectionTitle("Sensitivity")
                QSegmented(choices: [
                    QChoice(value: "0.5", title: "Low", id: "sensitivity_0"),
                    QChoice(value: "1.0", title: "Normal", id: "sensitivity_1"),
                    QChoice(value: "1.6", title: "High", id: "sensitivity_2"),
                    QChoice(value: "2.5", title: "Max", id: "sensitivity_3"),
                ], selected: String(format: "%.1f", sensitivity)) { value in sensitivity = Double(value) ?? 1 }
                Text("For the game mouse: how far the PC's pointer moves for a finger's move")
                    .font(.system(size: 12))
                    .foregroundColor(Q.nightMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            VStack(alignment: .leading, spacing: 8) {
                sectionTitle("Input")
                QSegmented(choices: [
                    QChoice(value: "touch", title: "Touch", id: "mode_touch"),
                    QChoice(value: "mouse", title: "Mouse", id: "mode_mouse"),
                ], selected: mode == .mouse ? "mouse" : "touch") { value in
                    mode = value == "mouse" ? .mouse : .touch
                    keepChoices()
                }
                Text(modeCaption)
                    .font(.system(size: 12))
                    .foregroundColor(Q.nightMuted)
                    .fixedSize(horizontal: false, vertical: true)
                Button {
                    openGuide()
                } label: {
                    Text("Gesture guide")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundColor(Q.gold)
                        .padding(.vertical, 4)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PlainButtonStyle())
                .accessibilityIdentifier("guide_open")
            }
            inputSwitches
            VStack(spacing: 0) {
                QNavRow(title: "Security", icon: "lock.shield",
                        summary: NSLocalizedString(privacy ? "Privacy screen on" : "Off", comment: ""),
                        id: "page_security") { page = .security }
                QRowDivider()
                QNavRow(title: "More", icon: "ellipsis.circle", summary: "", id: "page_more") { page = .more }
            }
            .background(Q.nightChip)
            .cornerRadius(12)
        }
    }

    /// Each input mode's own choices, and the game mouse: in touch mode real touch on the PC (where it takes it:
    /// until the PC said, or where it does not, the switch says why and stays off in effect) and the virtual mouse;
    /// in mouse mode the buttons and wheel on the screen.
    private var inputSwitches: some View {
        VStack(spacing: 0) {
            if mode == .touch {
                let kinds = engine.inputKinds
                QSwitchRow(title: "Tablet touch mode",
                           caption: kinds.touch
                               ? "Your fingers go to that PC as touch, as on a touch screen: its programs get taps, pinches and swipes of their own. The picture is not zoomed on the phone meanwhile."
                               : kinds.told
                               ? "That PC does not take touch input from Queqiao: Windows 8 or later takes it; Queqiao on macOS and Linux does not yet."
                               : "That PC's Queqiao does not take touch yet: update Queqiao on that PC (Windows) to use this.",
                           isOn: Binding(get: { tabletTouchChoice && kinds.touch }, set: { tabletTouchChoice = $0 }),
                           id: "tablet_touch_switch")
                    .disabled(!kinds.touch)
                    .opacity(kinds.touch ? 1 : 0.6)
                QRowDivider()
                QSwitchRow(title: "Virtual mouse",
                           caption: "A small touchpad over the picture with left, middle and right buttons and a wheel: it moves the PC's pointer while your fingers still touch where they land. Fold it with \"–\".",
                           isOn: $virtualMouseChoice, id: "virtual_mouse_switch")
            } else {
                QSwitchRow(title: "Show mouse buttons",
                           caption: "Round left and right buttons at the bottom; the middle button and a wheel strip at the side (drag it, or tap its upper or lower half). Hold a button while a finger drags.",
                           isOn: $mouseButtonsChoice, id: "mouse_buttons_switch")
            }
            QRowDivider()
            QSwitchRow(title: "Game mouse",
                       caption: "When the PC hides its pointer (games, videos), moving goes as movement, not to a spot",
                       isOn: $gameMouse, id: "game_mouse_switch")
        }
        .background(Q.nightChip)
        .cornerRadius(12)
    }

    /// The quick tiles, three rows of four as the Android app's (the user, 2026-12-06: "like Android"): disconnect,
    /// turning, sound, view only; Super Screen, the PC's shortcuts, files, the small window; the PC's screens, the
    /// network (its delay's colour on it), peripherals, image quality.
    private var tiles: some View {
        VStack(spacing: 10) {
            HStack(spacing: 10) {
                QTile(title: "Disconnect", icon: "power", tint: Q.danger, id: "tile_disconnect") {
                    engine.disconnect()
                }
                QTile(title: turning.title, icon: turningIcon, on: turning != .auto, id: "tile_rotate") { turnNext() }
                QTile(title: "Sound", icon: muted ? "speaker.slash.fill" : "speaker.wave.2.fill", on: !muted,
                      id: "tile_sound") {
                    muted.toggle()
                    audio?.muted = muted
                    keepChoices()
                }
                QTile(title: "View only", icon: "eye", on: engine.viewOnly, id: "tile_view_only") {
                    engine.viewOnly.toggle()
                    if engine.viewOnly { keyboardPanel = false }
                }
            }
            HStack(spacing: 10) {
                QTile(title: "Super Screen", icon: "rectangle.on.rectangle", on: engine.superScreen.on,
                      id: "tile_super") { page = .superScreen }
                QTile(title: "Shortcuts", icon: "command", id: "tile_shortcuts") { page = .shortcuts }
                QTile(title: "Files", icon: "arrow.up.arrow.down", id: "tile_files") {
                    setTools(false)
                    filesShown = true
                }
                QTile(title: "Small window", icon: "pip.enter", id: "tile_small_window") {
                    setTools(false)
                    smallWindowNow()
                }
            }
            HStack(spacing: 10) {
                QTile(title: "Screen", icon: "display.2", id: "tile_screens") { page = .screens }
                QTile(title: "Network", icon: "antenna.radiowaves.left.and.right", dot: delayColor,
                      id: "tile_network") { page = .network }
                QTile(title: "Peripherals", icon: "gamecontroller", id: "tile_peripherals") { page = .peripherals }
                QTile(title: "Image quality", icon: "slider.horizontal.3", id: "tile_quality") { page = .display }
            }
        }
    }

    /// The network tile's dot: the round trip's colour (green under 120 ms, gold under 250, red beyond), none before
    /// the first figures.
    private var delayColor: Color? {
        guard let rtt = engine.figures.rttMs else { return nil }
        return rtt < 120 ? Q.online : rtt < 250 ? Q.gold : Q.danger
    }

    private var turningIcon: String {
        switch turning {
        case .auto: return "arrow.triangle.2.circlepath"
        case .landscape: return "rectangle"
        case .portrait: return "rectangle.portrait"
        }
    }

    /// Auto-rotate, then Landscape, then Portrait, then Auto-rotate again (kept for the next session).
    private func turnNext() {
        let all = Turning.allCases
        let index = all.firstIndex(of: turning) ?? 0
        turning = all[(index + 1) % all.count]
        turning.apply()
    }

    private func setSpeakersMuted(_ mute: Bool) {
        speakersMuted = mute
        engine.muteSpeakers(mute)
        keepChoices()
    }

    private func openGuide() {
        withAnimation(.easeOut(duration: 0.2)) { guideShown = true }
    }

    private var modeCaption: LocalizedStringKey {
        if tabletTouch {
            return "Every finger is a finger on that PC's touch screen: tap, hold, pinch and swipe as on a tablet"
        }
        return mode == .touch
            ? "Tap to click where you touch · hold for a right click · drag to drag (zoomed in: to move the picture; hold, then drag, to drag)"
            : "Move the pointer like a touchpad · tap to click · hold to drag"
    }

    // MARK: The sub-pages

    /// Frame rate and quality (and the data they take now); the PC's screens and the picture's resolution.
    private var displayPage: some View {
        VStack(alignment: .leading, spacing: 10) {
            sectionTitle("Frame rate & quality")
            QSegmented(choices: SessionView.frameRates.map {
                QChoice(value: String($0), title: "\($0) fps", id: "fps_\($0)")
            }, selected: String(fps)) { value in setPicture(fps: Int(value) ?? 60) }
            QSegmented(choices: [
                QChoice(value: "smooth", title: "Smooth", id: "quality_smooth"),
                QChoice(value: "balanced", title: "Balanced", id: "quality_balanced"),
                QChoice(value: "sharp", title: "Sharp", id: "quality_sharp"),
            ], selected: quality) { value in setPicture(quality: value) }
            Text(qualityCaption).font(.system(size: 12)).foregroundColor(Q.nightMuted)
            Text("Bitrate cap").font(.system(size: 12)).foregroundColor(Q.nightMuted)
            QSegmented(choices: SessionView.bitrateCaps.map { kbit in
                QChoice(value: String(kbit), title: kbit == 0 ? "By quality" : LocalizedStringKey("\(kbit / 1000)M"),
                        id: "bitrate_\(kbit)")
            }, selected: String(maxBitrate)) { value in
                maxBitrate = Int(value) ?? 0
                engine.maxBitrate(maxBitrate)
                keepChoices()
            }
            if engine.decoderLimit > 0 {
                Text(String(format: NSLocalizedString(
                    "This phone decodes up to %lld lines at this frame rate, so the picture is kept to that", comment: ""),
                    engine.decoderLimit))
                    .font(.system(size: 12))
                    .foregroundColor(Q.nightMuted)
                    .accessibilityIdentifier("decoder_limit")
            }
            if dataPerMinute > 0 {
                Text(String(format: NSLocalizedString("Data now: about %lld MB a minute", comment: ""), dataPerMinute))
                    .font(.system(size: 12))
                    .foregroundColor(Q.nightMuted)
            }
            sectionTitle("Resolution").padding(.top, 10)
            QSegmented(choices: [
                QChoice(value: "0", title: "PC's own", id: "res_own"),
                QChoice(value: "1080", title: "1080p", id: "res_1080"),
                QChoice(value: "720", title: "720p", id: "res_720"),
            ], selected: String(resolution)) { value in
                resolution = Int(value) ?? 0
                keepChoices()
                // On trial first: written before the app may die of it.
                if resolution == 0 { endTrial() } else { startTrial(resolution) }
                engine.resolution(resolution)
            }
        }
    }

    /// The bitrate caps offered, kbit/s (0: the quality's own).
    static let bitrateCaps = [0, 5_000, 10_000, 20_000, 40_000]

    /// The frame rates offered: 30 and 60, and 90 and 120 where the phone's screen shows them (ProMotion). The PC
    /// sends at most what its own screen (or the Super Screen) shows.
    static var frameRates: [Int] {
        let most = UIScreen.main.maximumFramesPerSecond
        return [30, 60] + [90, 120].filter { most >= $0 - 1 }
    }

    /// Super Screen: a switch (it asks first: the PC's monitors go dark), the size and scale while on, the PC's note.
    private var superScreenPage: some View {
        let state = engine.superScreen
        return VStack(alignment: .leading, spacing: 10) {
            QSwitchRow(title: "Super Screen",
                       caption: "The PC shows a virtual screen shaped like this phone; its own monitors go dark until you turn it off or leave",
                       isOn: Binding(get: { state.on }, set: { on in if on { askingSuper = true } else { superScreen(false) } }),
                       id: "super_switch")
                .background(Q.nightChip)
                .cornerRadius(12)
            if state.on {
                Text(String(format: NSLocalizedString("On the PC: %lld × %lld", comment: ""), state.width, state.height))
                    .font(.system(size: 13))
                    .foregroundColor(Q.nightText)
                    .accessibilityIdentifier("super_size")
                Text("Scale").font(.system(size: 12)).foregroundColor(Q.nightMuted)
                let scale = KeptChoices(pc: device.id).superScale ?? SessionView.superScaleFor(state.height)
                QSegmented(choices: SessionView.superScales.map {
                    QChoice(value: String($0), title: LocalizedStringKey("\($0)%"), id: "super_scale_\($0)")
                }, selected: String(scale)) { value in superScale(Int(value) ?? 100) }
            }
            if !state.note.isEmpty {
                Text(SessionView.superNote(state.note))
                    .font(.system(size: 12))
                    .foregroundColor(Q.gold)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("super_note")
            }
        }
    }

    /// A note of the PC's about Super Screen, in the phone's language when it is one of the display driver's (the
    /// core's protocol.rs SUPER_DRIVER_*, sent in English by a PC set to English); others as the PC said them.
    static func superNote(_ note: String) -> String {
        let known = [
            "Super Screen needs Queqiao's display driver, which is not on that PC: install Queqiao on it again, with the Queqiao service (Windows asks for an administrator's approval).",
            "Queqiao's display driver did not start on that PC: restart that PC and try again; if it still fails, install Queqiao on it again.",
            "Queqiao's display driver was set up again on that PC: restart that PC once, then try again.",
        ]
        return known.contains(note) ? NSLocalizedString(note, comment: "") : note
    }

    /// The game controllers, keyboards and mice attached to the phone: which controller is which on the PC, and
    /// whether the PC plays them.
    private var peripheralsPage: some View {
        let kinds = engine.inputKinds
        return VStack(alignment: .leading, spacing: 10) {
            sectionTitle("Controllers")
            VStack(spacing: 0) {
                if controllers.attached.isEmpty {
                    QValueRow(title: "None attached to this phone", value: "", id: "controllers_none")
                }
                ForEach(Array(controllers.attached.enumerated()), id: \.offset) { i, controller in
                    if i > 0 { QRowDivider() }
                    QValueRow(title: LocalizedStringKey(controller.vendorName ?? "Controller"),
                              value: controllerNote(controller), id: "controller_\(i + 1)")
                }
            }
            .background(Q.nightChip)
            .cornerRadius(12)
            sectionTitle("On that PC")
            Text(kinds.gamepads > 0
                 ? String(format: NSLocalizedString("That PC plays this phone's controllers, each as a virtual Xbox controller (at most %lld).", comment: ""), kinds.gamepads)
                 : kinds.told
                 ? NSLocalizedString("That PC reported no game controller support. On Windows, reinstall the full Queqiao installer to install or repair ViGEmBus, then reconnect. On Linux, check access to /dev/uinput. On macOS 13 or later, update Queqiao on the Mac, install OpenJoystickDriver 0.7.1 or later in Applications, open it and finish setup with virtual gamepad output enabled, then reconnect.", comment: "")
                 : NSLocalizedString("That PC's Queqiao does not play controllers yet: update Queqiao on that PC.", comment: ""))
                .font(.system(size: 13))
                .foregroundColor(Q.nightMuted)
                .fixedSize(horizontal: false, vertical: true)
            if kinds.told && kinds.gamepads == 0, let releases = URL(string: "https://gitlab.com/xte/openjoystickdriver/OpenJoystickDriver/-/releases") {
                Link("Get OpenJoystickDriver for Mac", destination: releases)
                    .font(.system(size: 13))
            }
            Text("Connect a controller to this phone by Bluetooth or USB and press a button: in the order they are first used, they become that PC's controllers 1 to 4. Buttons, triggers, sticks and the pad go by their place (the bottom face button is A). Rumble does not come back to the phone yet.")
                .font(.system(size: 13))
                .foregroundColor(Q.nightMuted)
                .fixedSize(horizontal: false, vertical: true)
            VStack(spacing: 0) {
                QValueRow(title: "Keyboards", value: attachedText(GCKeyboard.coalesced == nil ? 0 : 1), id: "keyboards_attached")
                QRowDivider()
                QValueRow(title: "Mice", value: attachedText(GCMouse.mice().count), id: "mice_attached")
            }
            .background(Q.nightChip)
            .cornerRadius(12)
            Text("Some shortcuts, including Command-Tab on iPad, switch apps locally. Tap Windows on the toolbar to send Win+Tab to the PC. The PC keyboard panel also has Esc.")
                .font(.system(size: 12))
                .foregroundColor(Q.nightMuted)
                .fixedSize(horizontal: false, vertical: true)
            // The phone's microphone to that PC: programs there hear it on a virtual microphone; the phone records
            // only while one of them uses it.
            sectionTitle("Microphone")
            VStack(spacing: 0) {
                QSwitchRow(title: "Send my microphone",
                           caption: "Programs on that PC hear this phone's microphone; it records only while one of them uses it",
                           isOn: Binding(get: { microphoneOn }, set: { setMicrophone($0) }), id: "microphone_switch")
                if microphoneOn {
                    Text(microphoneStatus)
                        .font(.system(size: 13))
                        .foregroundColor(engine.microphoneState.record ? Q.online : Q.nightMuted)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 14)
                        .padding(.bottom, 10)
                        .accessibilityIdentifier("microphone_status")
                }
                QRowDivider()
                QSwitchRow(title: "Make it that PC's default microphone",
                           caption: "While it is sent, programs there that use the default microphone hear it; the old default comes back when it stops",
                           isOn: Binding(get: { microphoneDefault }, set: { setMicrophoneDefault($0) }),
                           id: "microphone_default_switch")
                QRowDivider()
                QSwitchRow(title: "Show in the toolbar", caption: "A microphone button to turn it on and off at once",
                           isOn: $microphoneOnRail, id: "microphone_rail_switch")
            }
            .background(Q.nightChip)
            .cornerRadius(12)
        }
    }

    /// Which of the PC's controllers `controller` is, or how to make it one.
    private func controllerNote(_ controller: GCController) -> String {
        if !engine.viewOnly, let n = controllers.assigned[ObjectIdentifier(controller)] {
            return String(format: NSLocalizedString("Sending as controller %lld", comment: ""), n + 1)
        }
        if controllers.received.contains(ObjectIdentifier(controller)) {
            return NSLocalizedString("Input detected", comment: "")
        }
        return NSLocalizedString("Press a button to use it", comment: "")
    }

    private func attachedText(_ n: Int) -> String {
        n == 0 ? NSLocalizedString("None attached to this phone", comment: "")
            : String(format: NSLocalizedString("%lld attached", comment: ""), n)
    }

    private var qualityCaption: LocalizedStringKey {
        switch quality {
        case "smooth": return "Lower data, steadier on weak networks"
        case "sharp": return "Sharpest picture, more data"
        default: return "Clear text with smooth motion"
        }
    }

    /// Megabytes a minute at the current data rate.
    private var dataPerMinute: Int {
        Int((engine.figures.mbps * 60 / 8).rounded())
    }

    /// The PC's screens, one chosen.
    /// The PC's screens to choose the one shown (the Screen tile's page), with their sizes where the PC said them.
    private var screensPage: some View {
        VStack(alignment: .leading, spacing: 10) {
            screensList
            Text("The screen shown on this phone. The mark moves as soon as you tap; if that PC cannot show it, the one before comes back and the PC says why.")
                .font(.system(size: 12))
                .foregroundColor(Q.nightMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var screensList: some View {
        VStack(spacing: 0) {
            // Opened before that PC listed its screens: the one shown.
            ForEach(0..<max(engine.screenCount, 1), id: \.self) { n in
                if n > 0 { QRowDivider() }
                QRadioRow(title: screenTitle(n), selected: engine.currentScreen == n, id: "screen_\(n + 1)") {
                    engine.showScreen(n)
                }
            }
        }
        .background(Q.nightChip)
        .cornerRadius(12)
    }

    /// "Screen 2", and its size where the PC said it.
    private func screenTitle(_ n: Int) -> String {
        let name = String(format: NSLocalizedString("Screen %lld", comment: ""), n + 1)
        guard n < engine.screenSizes.count, engine.screenSizes[n].width > 0 else { return name }
        let size = engine.screenSizes[n]
        return "\(name)  \(Int(size.width))×\(Int(size.height))"
    }

    private var securityPage: some View {
        VStack(spacing: 0) {
            QSwitchRow(title: "Privacy screen",
                       caption: "The PC's monitors go dark for anyone there; you still see the picture. Kept for this PC",
                       isOn: Binding(get: { privacy }, set: { on in
                           privacy = on
                           KeptChoices(pc: device.id).privacy(on)
                           engine.remote(on ? "privacy_on" : "privacy_off")
                       }),
                       id: "privacy_switch")
            QRowDivider()
            QSwitchRow(title: "Mute the PC's speakers", caption: "Its sound still plays here",
                       isOn: Binding(get: { speakersMuted }, set: { on in setSpeakersMuted(on) }),
                       id: "mute_switch")
            // Only while muted: it says what happens to that mute when the session ends.
            if speakersMuted {
                QRowDivider()
                QSwitchRow(title: "Restore the PC's sound settings when the session ends",
                           caption: "Off: the PC stays muted after you leave",
                           isOn: Binding(get: { restoreSpeakers }, set: { on in
                               restoreSpeakers = on
                               KeptChoices(pc: device.id).restoreSpeakers(on)
                               engine.restoreSpeakers(on)
                           }),
                           id: "restore_sound_switch")
            }
            QRowDivider()
            QActionRow(title: "Lock the PC now", icon: "lock.fill", id: "lock_row") { engine.remote("lock") }
        }
        .background(Q.nightChip)
        .cornerRadius(12)
    }

    /// The phone's clipboard to the PC, the network status, the gesture guide.
    private var morePage: some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(spacing: 0) {
                QActionRow(title: "Send the phone's clipboard", icon: "doc.on.clipboard", id: "clipboard_row") {
                    clipboardNote = engine.sendPhoneClipboard()
                        ? LocalizedStringKey("The phone's clipboard is on the PC now")
                        : LocalizedStringKey("The phone's clipboard has no text")
                }
            }
            .background(Q.nightChip)
            .cornerRadius(12)
            if let note = clipboardNote {
                Text(note).font(.system(size: 12)).foregroundColor(Q.nightMuted).padding(.horizontal, 4)
            }
            QSwitchRow(title: "Small window when you leave the app",
                       caption: "The picture stays on top of other apps; tap it to come back",
                       isOn: $smallWindowAuto, id: "small_window_auto")
                .background(Q.nightChip)
                .cornerRadius(12)
        }
    }

    /// The shortcuts (the keyboard panel's own): three a row. Dimmed while view only.
    private var shortcutsPage: some View {
        let input = !engine.viewOnly
        return ShortcutGrid(columns: 3, tileHeight: 54) { send($0) }
            .disabled(!input)
            .opacity(input ? 1 : 0.4)
    }

    private var networkPage: some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(spacing: 0) {
                Group {
                    QValueRow(title: "Path", value: pathText, id: "net_path")
                    QRowDivider()
                    QValueRow(title: "Round trip", value: rttText, id: "net_round_trip")
                    QRowDivider()
                    QValueRow(title: "Frame rate", value: String(format: "%.0f fps", engine.figures.fps),
                              id: "net_frame_rate")
                    QRowDivider()
                    QValueRow(title: "Data rate", value: String(format: "%.1f Mbit/s", engine.figures.mbps),
                              id: "net_data_rate")
                }
                Group {
                    QRowDivider()
                    QValueRow(title: "Picture", value: streamText, id: "net_picture")
                    QRowDivider()
                    QValueRow(title: "Decoder", value: NSLocalizedString("VideoToolbox (hardware)", comment: ""),
                              id: "net_decoder")
                    QRowDivider()
                    TimelineView(.periodic(from: Date(), by: 1)) { context in
                        QValueRow(title: "Connected for", value: connectedText(context.date), id: "net_connected_for")
                    }
                    QRowDivider()
                    QValueRow(title: "PC", value: device.name, id: "net_pc")
                }
            }
            .background(Q.nightChip)
            .cornerRadius(12)
            QSwitchRow(title: "Show these on the picture", isOn: $figuresOverlay, id: "net_overlay")
                .background(Q.nightChip)
                .cornerRadius(12)
            relaySection
        }
    }

    /// How sessions reach the PC, as the desktop viewer's Network group: always through a relay server (off: direct
    /// when possible), and which relay server first (Automatic: the account server's choice, the nearest to both with
    /// room). Kept for the next sessions; this one reconnects with it at once (the core's note says so).
    private var relaySection: some View {
        let choice = engine.relayChoice
        let chinese = Locale.preferredLanguages.first?.hasPrefix("zh") == true
        // Automatic, the account's relay servers by place, and a chosen one the account no longer offers (to leave it).
        var options = [("", NSLocalizedString("Automatic", comment: ""))]
        options += engine.relays.map { relay in
            let place = chinese ? relay.placeZh : relay.place
            return (relay.name, place.isEmpty ? relay.name : place)
        }
        if !choice.server.isEmpty && !engine.relays.contains(where: { $0.name == choice.server }) {
            options.append((choice.server, choice.server))
        }
        return VStack(alignment: .leading, spacing: 8) {
            sectionTitle("Relay server")
            QSwitchRow(title: "Always through a relay server",
                       caption: "Off: direct when possible, a relay server when not",
                       isOn: Binding(get: { choice.always }, set: { on in
                           var next = engine.relayChoice
                           next.always = on
                           engine.chooseRelay(next)
                       }),
                       id: "relay_always")
                .background(Q.nightChip)
                .cornerRadius(12)
            VStack(spacing: 0) {
                ForEach(Array(options.enumerated()), id: \.offset) { i, option in
                    if i > 0 { QRowDivider() }
                    QRadioRow(title: option.1, selected: choice.server == option.0,
                              id: option.0.isEmpty ? "relay_auto" : "relay:\(option.0)") {
                        var next = engine.relayChoice
                        next.server = option.0
                        engine.chooseRelay(next)
                    }
                }
            }
            .background(Q.nightChip)
            .cornerRadius(12)
            if engine.relays.isEmpty {
                Text("This account's server offers no relay servers by name.")
                    .font(.system(size: 12))
                    .foregroundColor(Q.nightMuted)
                    .accessibilityIdentifier("relay_none")
            }
        }
        .onAppear { engine.askRelays() }
    }

    private var pathText: String {
        guard relayed else { return NSLocalizedString("Direct", comment: "") }
        if relayPlace.isEmpty { return NSLocalizedString("Through the server (relayed)", comment: "") }
        return String(format: NSLocalizedString("Relayed through %@", comment: ""), relayPlace)
    }

    /// The decoder's codec and picture size, "—" until its first format.
    private var streamText: String {
        guard let stream = engine.stream else { return "—" }
        return "\(stream.codec) \(stream.width)×\(stream.height)"
    }

    /// How long the session has been connected: m:ss, or h:mm:ss after an hour.
    private func connectedText(_ now: Date) -> String {
        guard let since = connectedAt else { return "—" }
        let total = max(0, Int(now.timeIntervalSince(since)))
        let hours = total / 3600
        let minutes = (total % 3600) / 60
        let seconds = total % 60
        if hours > 0 { return String(format: "%ld:%02ld:%02ld", hours, minutes, seconds) }
        return String(format: "%ld:%02ld", minutes, seconds)
    }
}

/// The keyboard panel's top in the window (0: none measured).
private struct PanelTop: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// The control center's page height, measured inside its scroll view.
private struct ToolsHeight: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// The whole screen's size (an empty size from a view without it is not taken).
private struct ScreenSize: PreferenceKey {
    static var defaultValue = CGSize.zero
    static func reduce(value: inout CGSize, nextValue: () -> CGSize) {
        let next = nextValue()
        if next != .zero { value = next }
    }
}
