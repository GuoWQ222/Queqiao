import SwiftUI

/// The remote screen in SwiftUI: the UIKit view that shows the picture and takes the touches.
struct RemoteScreen: UIViewRepresentable {
    let mode: RemoteScreenView.Mode
    let keyboard: Bool
    let made: (RemoteScreenView) -> Void

    func makeUIView(context: Context) -> RemoteScreenView {
        let view = RemoteScreenView(frame: .zero)
        made(view)
        return view
    }

    func updateUIView(_ view: RemoteScreenView, context: Context) {
        if view.mode != mode { view.mode = mode }
        if view.keyboardShown != keyboard { view.keyboardShown = keyboard }
    }

    static func dismantleUIView(_ view: RemoteScreenView, coordinator: ()) {
        view.stop()
    }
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
    var quality: String { store.string(forKey: mine("quality")) ?? store.string(forKey: "quality") ?? "balanced" }
    var fps: Int { int(mine("fps")) ?? int("fps") ?? 60 }
    var resolution: Int { int(mine("resolution")) ?? int("resolution") ?? 0 }
    /// This PC's zoom as last left: the zoom (1 = the whole picture) and the picture's point at the view's centre.
    var zoom: (CGFloat, CGPoint) {
        (CGFloat(double(mine("zoom")) ?? 1),
         CGPoint(x: double(mine("zoomX")) ?? 0.5, y: double(mine("zoomY")) ?? 0.5))
    }

    /// The kept choices written as they are now: the picture's for this PC, and as the phone's last ones.
    func keep(mode: RemoteScreenView.Mode, phoneMuted: Bool, speakersMuted: Bool, quality: String, fps: Int,
              resolution: Int) {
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

/// The control center's pages: the main page, its four sub-pages, and the network status (opened from More).
private enum ToolsPage {
    case main, display, security, more, shortcuts, network

    var title: LocalizedStringKey {
        switch self {
        case .main: return "Controls"
        case .display: return "Display"
        case .security: return "Security"
        case .more: return "More"
        case .shortcuts: return "Shortcuts"
        case .network: return "Network status"
        }
    }

    /// Where the back arrow goes.
    var parent: ToolsPage {
        self == .network ? .more : .main
    }
}

/// A key or key combination of the Shortcut keys page.
private struct ShortcutKey {
    let label: String
    let codes: [Int]
}

/// The session: the PC's picture filling the screen, the quick rail over its edge (on the right with the phone on its
/// side, along the bottom upright), the control center the rail's magpie opens, and the gesture guide on the first
/// session.
struct SessionView: View {
    @EnvironmentObject var engine: Engine
    let device: Device
    @State private var screenView: RemoteScreenView?
    /// The control center is open, and the page it shows.
    @State private var tools = false
    @State private var page = ToolsPage.main
    @State private var keyboard = false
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
        _quality = State(initialValue: kept.quality)
        _fps = State(initialValue: kept.fps)
        _resolution = State(initialValue: kept.resolution)
    }

    /// The kept choices written as they are now.
    private func keepChoices() {
        KeptChoices(pc: device.id).keep(mode: mode, phoneMuted: muted, speakersMuted: speakersMuted, quality: quality,
                                        fps: fps, resolution: resolution)
    }

    /// The choices kept from the last sessions, sent once the first picture is here: those that differ from what a
    /// session starts with (the PC's own size, 60 fps, balanced, its speakers on, the whole picture).
    private func sendKept() {
        audio?.muted = muted
        if fps != 60 || quality != "balanced" { engine.picture(fps: fps, quality: quality) }
        if resolution != 0 { engine.resolution(resolution) }
        if speakersMuted { engine.muteSpeakers(true) }
        let (zoom, at) = KeptChoices(pc: device.id).zoom
        if zoom > 1 { screenView?.restoreZoom(zoom, at) }
    }

    /// UI tests start the app with this argument: the gesture guide never shows.
    private static let skipGuide = ProcessInfo.processInfo.arguments.contains("-queqiaoSkipGuide")

    private static let shortcutKeys: [ShortcutKey] = [
        ShortcutKey(label: "Esc", codes: [Keys.esc]),
        ShortcutKey(label: "Tab", codes: [Keys.tab]),
        ShortcutKey(label: "Win", codes: [Keys.win]),
        ShortcutKey(label: "Ctrl+C", codes: [Keys.ctrl, Keys.c]),
        ShortcutKey(label: "Ctrl+V", codes: [Keys.ctrl, Keys.v]),
        ShortcutKey(label: "Ctrl+Z", codes: [Keys.ctrl, Keys.z]),
        ShortcutKey(label: "Alt+Tab", codes: [Keys.alt, Keys.tab]),
        ShortcutKey(label: "Alt+F4", codes: [Keys.alt, Keys.f[3]]),
        ShortcutKey(label: "Win+D", codes: [Keys.win, Keys.d]),
        ShortcutKey(label: "Win+Tab", codes: [Keys.win, Keys.tab]),
        ShortcutKey(label: "←", codes: [Keys.left]),
        ShortcutKey(label: "↑", codes: [Keys.up]),
        ShortcutKey(label: "↓", codes: [Keys.down]),
        ShortcutKey(label: "→", codes: [Keys.right]),
        ShortcutKey(label: "Del", codes: [Keys.delete]),
        ShortcutKey(label: "F5", codes: [Keys.f[4]]),
    ]

    /// The phone on its side (or a wide window): the rail stands at the right edge, else it lies along the bottom.
    private var wide: Bool { screenSize.width > screenSize.height }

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
            pictureSession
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
            RemoteScreen(mode: mode, keyboard: keyboard) { [device] view in
                // Zoomed or moved by the fingers: kept for the next session with this PC.
                view.onZoomed = { zoom, at in KeptChoices(pc: device.id).zoomed(zoom, at) }
                DispatchQueue.main.async { screenView = view }
            }
            .ignoresSafeArea()
            if engine.session.stage != "picture" {
                stageView
            }
            if figuresOverlay && engine.session.stage == "picture" {
                figuresLabel
            }
            controls
            if guideShown {
                GestureGuide {
                    guideSeen = true
                    withAnimation(.easeOut(duration: 0.2)) { guideShown = false }
                }
                .transition(.opacity)
            }
        }
        .statusBarHidden(true)
        .onAppear {
            UIApplication.shared.isIdleTimerDisabled = true
            audio = AudioPlayer()
            audio?.muted = muted
            turning.apply()
        }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            Turning.auto.apply()
            audio?.stop()
            audio = nil
        }
        .onReceive(engine.$session) { state in sessionChanged(state) }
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
        }
        if state.stage == "picture" && !guideSeen && !SessionView.skipGuide && !guideShown {
            withAnimation(.easeOut(duration: 0.2)) { guideShown = true }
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
                GoldButton(title: "Back") { engine.disconnect() }.frame(width: 200)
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

    private func setTools(_ open: Bool) {
        if open {
            page = .main
            // The panel and the phone's keyboard do not fit together: the keyboard goes down.
            keyboard = false
        } else {
            clipboardNote = nil
        }
        withAnimation(.easeOut(duration: 0.2)) { tools = open }
    }

    private func toggleKeyboard() {
        keyboard.toggle()
        if keyboard && tools { setTools(false) }
    }

    /// The quick rail: the magpie (the control center), the keyboard, the desktop (Win+D), the windows (Win+Tab), and
    /// at its end the chevron that puts it away.
    @ViewBuilder private var rail: some View {
        if wide {
            VStack(spacing: 6) {
                railButtons
                Spacer(minLength: 0)
                hideButton
            }
            .padding(.vertical, 8)
            .frame(width: 68)
            .frame(maxHeight: .infinity)
            .background(Q.night.opacity(0.88).ignoresSafeArea(.container, edges: [.vertical, .trailing]))
        } else {
            HStack(spacing: 0) {
                railButtons
                hideButton
            }
            .padding(.horizontal, 6)
            .frame(height: 64)
            .frame(maxWidth: .infinity)
            .background(Q.night.opacity(0.88).ignoresSafeArea(.container, edges: [.horizontal, .bottom]))
        }
    }

    /// The rail's buttons; the keyboard, desktop and windows ones are dimmed while view only (they would send keys).
    @ViewBuilder private var railButtons: some View {
        let width: CGFloat? = wide ? 64 : nil
        let input = !engine.viewOnly
        QRailButton(title: "Controls", image: Image("Magpie"), symbol: false, on: tools, width: width,
                    id: "rail_controls") { setTools(!tools) }
        QRailButton(title: "Keyboard", image: Image(systemName: "keyboard"), symbol: true, on: keyboard,
                    width: width, id: "rail_keyboard") { toggleKeyboard() }
            .disabled(!input)
            .opacity(input ? 1 : 0.4)
        QRailButton(title: "Desktop", image: Image(systemName: "desktopcomputer"), symbol: true, on: false,
                    width: width, id: "rail_desktop") { screenView?.combo([Keys.win, Keys.d]) }
            .disabled(!input)
            .opacity(input ? 1 : 0.4)
        QRailButton(title: "Windows", image: Image(systemName: "square.grid.2x2"), symbol: true, on: false,
                    width: width, id: "rail_windows") { screenView?.combo([Keys.win, Keys.tab]) }
            .disabled(!input)
            .opacity(input ? 1 : 0.4)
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
        }
    }

    private func sectionTitle(_ title: LocalizedStringKey) -> some View {
        Text(title).font(.system(size: 13)).foregroundColor(Q.nightMuted)
    }

    // MARK: The main page

    private var mainPage: some View {
        VStack(alignment: .leading, spacing: 16) {
            tiles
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
            VStack(spacing: 0) {
                QNavRow(title: "Display", icon: "display", summary: pictureSummary, id: "page_display") {
                    page = .display
                }
                QRowDivider()
                QNavRow(title: "Security", icon: "lock.shield",
                        summary: NSLocalizedString(privacy ? "Privacy screen on" : "Off", comment: ""),
                        id: "page_security") { page = .security }
                QRowDivider()
                QNavRow(title: "More", icon: "ellipsis.circle", summary: "", id: "page_more") { page = .more }
            }
            .background(Q.nightChip)
            .cornerRadius(12)
            QNavRow(title: "Shortcuts", icon: "command", summary: "", id: "page_shortcuts") { page = .shortcuts }
                .background(Q.nightChip)
                .cornerRadius(12)
        }
    }

    /// The quick tiles, one row that scrolls sideways when it needs to.
    private var tiles: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 10) {
                QTile(title: "Disconnect", icon: "power", tint: Q.danger, id: "tile_disconnect") {
                    engine.disconnect()
                }
                QTile(title: turning.title, icon: turningIcon, id: "tile_rotate") { turnNext() }
                QTile(title: "Sound", icon: muted ? "speaker.slash.fill" : "speaker.wave.2.fill", on: !muted,
                      id: "tile_sound") {
                    muted.toggle()
                    audio?.muted = muted
                    keepChoices()
                }
                QTile(title: "View only", icon: "eye", on: engine.viewOnly, id: "tile_view_only") {
                    engine.viewOnly.toggle()
                    if engine.viewOnly { keyboard = false }
                }
                QTile(title: "Files", icon: "folder", id: "tile_files") {
                    setTools(false)
                    filesShown = true
                }
            }
        }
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
        mode == .touch
            ? "Tap to click where you touch · hold for a right click · drag to drag (zoomed in: to move the picture; hold, then drag, to drag)"
            : "Move the pointer like a touchpad · tap to click · hold to drag"
    }

    private var qualityName: String {
        switch quality {
        case "smooth": return NSLocalizedString("Smooth", comment: "")
        case "sharp": return NSLocalizedString("Sharp", comment: "")
        default: return NSLocalizedString("Balanced", comment: "")
        }
    }

    private var pictureSummary: String {
        qualityName + " · " + String(format: NSLocalizedString("%lld fps", comment: ""), fps)
    }

    // MARK: The sub-pages

    /// Frame rate and quality (and the data they take now); the PC's screens and the picture's resolution.
    private var displayPage: some View {
        VStack(alignment: .leading, spacing: 10) {
            sectionTitle("Frame rate & quality")
            QSegmented(choices: [
                QChoice(value: "30", title: "30 fps", id: "fps_30"),
                QChoice(value: "60", title: "60 fps", id: "fps_60"),
            ], selected: String(fps)) { value in
                fps = Int(value) ?? 60
                engine.picture(fps: fps, quality: quality)
                keepChoices()
            }
            QSegmented(choices: [
                QChoice(value: "smooth", title: "Smooth", id: "quality_smooth"),
                QChoice(value: "balanced", title: "Balanced", id: "quality_balanced"),
                QChoice(value: "sharp", title: "Sharp", id: "quality_sharp"),
            ], selected: quality) { value in
                quality = value
                engine.picture(fps: fps, quality: quality)
                keepChoices()
            }
            Text(qualityCaption).font(.system(size: 12)).foregroundColor(Q.nightMuted)
            if dataPerMinute > 0 {
                Text(String(format: NSLocalizedString("Data now: about %lld MB a minute", comment: ""), dataPerMinute))
                    .font(.system(size: 12))
                    .foregroundColor(Q.nightMuted)
            }
            sectionTitle("Screens").padding(.top, 10)
            if engine.screenCount > 1 {
                screensList
            }
            Text("Resolution").font(.system(size: 12)).foregroundColor(Q.nightMuted)
            QSegmented(choices: [
                QChoice(value: "0", title: "PC's own", id: "res_own"),
                QChoice(value: "1080", title: "1080p", id: "res_1080"),
                QChoice(value: "720", title: "720p", id: "res_720"),
            ], selected: String(resolution)) { value in
                resolution = Int(value) ?? 0
                engine.resolution(resolution)
                keepChoices()
            }
        }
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
    private var screensList: some View {
        VStack(spacing: 0) {
            ForEach(0..<engine.screenCount, id: \.self) { n in
                if n > 0 { QRowDivider() }
                QRadioRow(title: String(format: NSLocalizedString("Screen %lld", comment: ""), n + 1),
                          selected: engine.currentScreen == n, id: "screen_\(n + 1)") {
                    engine.showScreen(n)
                }
            }
        }
        .background(Q.nightChip)
        .cornerRadius(12)
    }

    private var securityPage: some View {
        VStack(spacing: 0) {
            QSwitchRow(title: "Privacy screen",
                       caption: "The PC's monitors go dark for anyone there; you still see the picture",
                       isOn: Binding(get: { privacy }, set: { on in
                           privacy = on
                           engine.remote(on ? "privacy_on" : "privacy_off")
                       }),
                       id: "privacy_switch")
            QRowDivider()
            QSwitchRow(title: "Mute the PC's speakers", caption: "Its sound still plays here",
                       isOn: Binding(get: { speakersMuted }, set: { on in setSpeakersMuted(on) }),
                       id: "mute_switch")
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
                QRowDivider()
                QNavRow(title: "Network status", icon: "antenna.radiowaves.left.and.right", summary: rttText,
                        id: "page_network") { page = .network }
                QRowDivider()
                QNavRow(title: "Gesture guide", icon: "hand.tap", summary: "", id: "guide_row") { openGuide() }
            }
            .background(Q.nightChip)
            .cornerRadius(12)
            if let note = clipboardNote {
                Text(note).font(.system(size: 12)).foregroundColor(Q.nightMuted).padding(.horizontal, 4)
            }
        }
    }

    /// The keys in rows of `perRow`.
    private static func keyRows(_ perRow: Int) -> [[ShortcutKey]] {
        stride(from: 0, to: shortcutKeys.count, by: perRow).map { start in
            Array(shortcutKeys[start..<min(start + perRow, shortcutKeys.count)])
        }
    }

    /// Ctrl+Alt+Del, then the shortcut keys: four a row on the phone's side, three upright. Dimmed while view only.
    private var shortcutsPage: some View {
        let perRow = wide ? 4 : 3
        let rows = SessionView.keyRows(perRow)
        let input = !engine.viewOnly
        return VStack(alignment: .leading, spacing: 12) {
            QActionRow(title: "Send Ctrl+Alt+Del", icon: "keyboard", id: "cad_row") { engine.remote("ctrl_alt_del") }
                .background(Q.nightChip)
                .cornerRadius(12)
            VStack(spacing: 8) {
                ForEach(0..<rows.count, id: \.self) { r in
                    HStack(spacing: 8) {
                        ForEach(rows[r], id: \.label) { key in
                            ToolChip(title: LocalizedStringKey(key.label)) { screenView?.combo(key.codes) }
                                .accessibilityIdentifier("key_\(key.label)")
                        }
                        ForEach(0..<(perRow - rows[r].count), id: \.self) { _ in
                            Color.clear.frame(maxWidth: .infinity, minHeight: 40)
                        }
                    }
                }
            }
        }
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
        }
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
