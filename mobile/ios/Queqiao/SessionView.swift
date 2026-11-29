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

struct SessionView: View {
    @EnvironmentObject var engine: Engine
    let device: Device
    @State private var screenView: RemoteScreenView?
    @State private var tools = false
    @State private var keyboard = false
    @State private var keysOpen = false
    @State private var mode = RemoteScreenView.Mode.touch
    @State private var muted = false
    @State private var password = ""
    @State private var audio: AudioPlayer?
    @State private var pictureOpen = false
    @State private var quality = "balanced"
    @State private var fps = 60
    @State private var speakersMuted = false
    @State private var clipboardNote: LocalizedStringKey?
    /// Held as chosen while the session is open; the device list turns as the phone's own setting says again.
    @AppStorage("turning") private var turning = Turning.auto
    @State private var toolsHeight: CGFloat = 0

    private var figuresText: String {
        let figures = engine.figures
        var parts = [NSLocalizedString(
            figures.relayed || engine.session.relayed ? "Through the server (relayed)" : "Direct connection",
            comment: "")]
        // The relay's place after the way (the user, 2026-11-26: "add the relay's name"), in the phone's language.
        if figures.relayed || engine.session.relayed {
            let chinese = Locale.preferredLanguages.first?.hasPrefix("zh") == true
            let place = chinese ? engine.session.relayZh : engine.session.relay
            if !place.isEmpty { parts.append(place) }
        }
        if let rtt = figures.rttMs { parts.append(String(format: "%.0f ms", rtt)) }
        parts.append(String(format: "%.0f fps", figures.fps))
        parts.append(String(format: "%.1f Mbit/s", figures.mbps))
        return parts.joined(separator: " · ")
    }

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            RemoteScreen(mode: mode, keyboard: keyboard) { view in
                DispatchQueue.main.async { screenView = view }
            }
            .ignoresSafeArea()
            if engine.session.stage != "picture" {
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
                    onTakeOver: { engine.connect(device, takeOver: true) })
            }
            // The floating ball: opens the session's tools.
            HStack {
                Spacer()
                Button { tools.toggle() } label: {
                    Image("Magpie").resizable().frame(width: 26, height: 26)
                        .frame(width: 44, height: 44)
                        .background(Q.night.opacity(0.78))
                        .clipShape(Circle())
                        .overlay(Circle().stroke(Q.gold, lineWidth: 1.5))
                }
                .accessibilityIdentifier("ball")
                .padding(.trailing, 10)
            }
            if tools {
                // At most 60% of the screen's height, scrolled when the tools need more (a phone on its side): the
                // picture still shows above them (the user, 2026-11-29: "limit the height").
                GeometryReader { space in
                    VStack {
                        Spacer()
                        toolPanel(maxHeight: space.size.height * 0.6)
                    }
                }
                .ignoresSafeArea(.keyboard)
            }
        }
        .statusBarHidden(true)
        .onAppear {
            UIApplication.shared.isIdleTimerDisabled = true
            audio = AudioPlayer()
            turning.apply()
        }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            Turning.auto.apply()
            audio?.stop()
            audio = nil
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

    /// The tools at their own height up to [maxHeight], scrolled beyond it.
    private func toolPanel(maxHeight: CGFloat) -> some View {
        ScrollView {
            toolRows
                .padding(16)
                .background(GeometryReader { rows in
                    Color.clear.preference(key: ToolsHeight.self, value: rows.size.height)
                })
        }
        .frame(height: toolsHeight == 0 ? maxHeight : min(toolsHeight, maxHeight))
        .onPreferenceChange(ToolsHeight.self) { toolsHeight = $0 }
        .background(Q.night)
        .cornerRadius(16)
        .accessibilityIdentifier("tools")
    }

    private var toolRows: some View {
        VStack(spacing: 12) {
            HStack {
                // The figures, as the desktop's card: the way, the delay, frames a second, data.
                Text(figuresText)
                    .font(.system(size: 13)).foregroundColor(Q.nightMuted)
                    .accessibilityIdentifier("figures")
                Spacer()
                Button { tools = false } label: {
                    Image(systemName: "xmark").foregroundColor(Q.nightText).padding(4)
                }
            }
            HStack(spacing: 8) {
                ToolChip(title: "Touch", selected: mode == .touch) { mode = .touch }
                ToolChip(title: "Mouse", selected: mode == .mouse) { mode = .mouse }
            }
            HStack(spacing: 8) {
                ForEach(Turning.allCases, id: \.self) { choice in
                    ToolChip(title: choice.title, selected: turning == choice) {
                        turning = choice
                        choice.apply()
                    }
                    .accessibilityIdentifier("turn_\(choice.rawValue)")
                }
            }
            HStack(spacing: 8) {
                ToolChip(title: "Keyboard", selected: keyboard) {
                    keyboard.toggle()
                    tools = false
                }
                .accessibilityIdentifier("keyboard")
                ToolChip(title: "Keys", selected: keysOpen) { keysOpen.toggle() }
                ToolChip(title: muted ? "Sound off" : "Sound on", selected: !muted) {
                    muted.toggle()
                    audio?.muted = muted
                }
            }
            if keysOpen {
                let keys: [(String, [Int])] = [
                    ("Esc", [Keys.esc]), ("Tab", [Keys.tab]), ("Win", [Keys.win]),
                    ("Ctrl+C", [Keys.ctrl, Keys.c]), ("Ctrl+V", [Keys.ctrl, Keys.v]),
                    ("Ctrl+Z", [Keys.ctrl, Keys.z]), ("Alt+Tab", [Keys.alt, Keys.tab]),
                    ("Alt+F4", [Keys.alt, Keys.f[3]]), ("Win+D", [Keys.win, Keys.d]), ("←", [Keys.left]),
                    ("↑", [Keys.up]), ("↓", [Keys.down]), ("→", [Keys.right]), ("Del", [Keys.delete]),
                    ("F5", [Keys.f[4]]),
                ]
                ForEach(0..<3, id: \.self) { row in
                    HStack(spacing: 6) {
                        ForEach(0..<5, id: \.self) { column in
                            let key = keys[row * 5 + column]
                            ToolChip(title: LocalizedStringKey(key.0)) { screenView?.combo(key.1) }
                        }
                    }
                }
            }
            HStack(spacing: 8) {
                ToolChip(title: "Picture", selected: pictureOpen) { pictureOpen.toggle() }
                ToolChip(title: "Send clipboard") {
                    clipboardNote = engine.sendPhoneClipboard()
                        ? LocalizedStringKey("The phone's clipboard is on the PC now")
                        : LocalizedStringKey("The phone's clipboard has no text")
                }
                ToolChip(title: "Mute PC", selected: speakersMuted) {
                    speakersMuted.toggle()
                    engine.muteSpeakers(speakersMuted)
                }
            }
            if let note = clipboardNote {
                Text(note).font(.system(size: 12)).foregroundColor(Q.nightMuted)
            }
            if pictureOpen {
                // Quality and frame rate (as the desktop's session bar), and the PC's screens.
                HStack(spacing: 6) {
                    ForEach([("smooth", "Smooth"), ("balanced", "Balanced"), ("sharp", "Sharp")], id: \.0) { item in
                        ToolChip(title: LocalizedStringKey(item.1), selected: quality == item.0) {
                            quality = item.0
                            engine.picture(fps: fps, quality: quality)
                        }
                    }
                }
                HStack(spacing: 6) {
                    ForEach([30, 60], id: \.self) { rate in
                        ToolChip(title: LocalizedStringKey("\(rate) fps"), selected: fps == rate) {
                            fps = rate
                            engine.picture(fps: fps, quality: quality)
                        }
                    }
                }
                if engine.screenCount > 1 {
                    HStack(spacing: 6) {
                        ForEach(0..<engine.screenCount, id: \.self) { n in
                            ToolChip(title: "Screen \(n + 1)", selected: engine.currentScreen == n) {
                                engine.showScreen(n)
                            }
                        }
                    }
                }
            }
            HStack(spacing: 8) {
                ToolChip(title: "Ctrl+Alt+Del") { engine.remote("ctrl_alt_del") }
                ToolChip(title: "Lock") { engine.remote("lock") }
                ToolChip(title: "Privacy screen") { engine.remote("privacy_on") }
            }
            Button { engine.disconnect() } label: {
                Text("Disconnect").font(.system(size: 16, weight: .bold)).foregroundColor(.white)
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .background(Q.danger).cornerRadius(8)
            }
            .accessibilityIdentifier("disconnect")
        }
    }
}

/// The session tools' own height, measured inside their scroll view.
private struct ToolsHeight: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}
