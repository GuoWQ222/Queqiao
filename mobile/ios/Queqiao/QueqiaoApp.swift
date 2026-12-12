import SwiftUI

@main
struct QueqiaoApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var engine = Engine.shared

    var body: some Scene {
        WindowGroup {
            Group {
                switch engine.screen {
                case .login: LoginView()
                case .devices: DevicesView()
                case .session(let device): SessionView(device: device)
                }
            }
            .environmentObject(engine)
            .preferredColorScheme(.light)
            // The files' notes, and files other apps share to Queqiao (FilesView.swift).
            .filesHooks()
        }
    }
}

/// The orientations the app may show in: Info.plist's outside sessions and with Auto-rotate, or one way during a session
/// (the session tools' choice, `Turning`).
final class AppDelegate: NSObject, UIApplicationDelegate {
    static var orientations = Turning.auto.mask

    func application(_ application: UIApplication,
                     supportedInterfaceOrientationsFor window: UIWindow?) -> UIInterfaceOrientationMask {
        AppDelegate.orientations
    }
}

/// How the phone may turn during a session, chosen in the session's tools and kept for the next one: as the phone's
/// own setting (its rotation lock), or held in landscape or portrait whichever way the phone is held. The PC's picture
/// does not depend on it: the PC sends its screen as it is, and the phone fits it.
enum Turning: String, CaseIterable {
    case auto, landscape, portrait

    var title: LocalizedStringKey {
        switch self {
        case .auto: return "Auto-rotate"
        case .landscape: return "Landscape"
        case .portrait: return "Portrait"
        }
    }

    var mask: UIInterfaceOrientationMask {
        switch self {
        case .auto: return UIDevice.current.userInterfaceIdiom == .pad ? .all : .allButUpsideDown
        case .landscape: return .landscape
        case .portrait: return .portrait
        }
    }

    /// The app held this way from now on, and turned to it if the phone is held otherwise.
    func apply() {
        AppDelegate.orientations = mask
        if #available(iOS 16.0, *) {
            for case let scene as UIWindowScene in UIApplication.shared.connectedScenes {
                for window in scene.windows {
                    window.rootViewController?.setNeedsUpdateOfSupportedInterfaceOrientations()
                }
                scene.requestGeometryUpdate(.iOS(interfaceOrientations: mask))
            }
        } else {
            UIViewController.attemptRotationToDeviceOrientation()
        }
    }
}

/// Logging in and signing up, two pages as on the desktop (the user, 2026-11-27: "separate the login and signup page"):
/// "Log in" only logs in to an account that exists; "Create account" asks for the password twice and checks the
/// server's rules first (the core's sign_up). A link under the button goes from one page to the other. The server is
/// the one the app was built for; its fields show only in a build without one (a developer's), with no way to another
/// server otherwise (2026-11-27: a way for a scammer to talk someone onto theirs).
struct LoginView: View {
    private static let builtInServer = Bundle.main.object(forInfoDictionaryKey: "QueqiaoServer") as? String ?? ""
    private static let builtInPin = Bundle.main.object(forInfoDictionaryKey: "QueqiaoPin") as? String ?? ""

    @EnvironmentObject var engine: Engine
    @State private var server = LoginView.builtInServer
    @State private var pin = LoginView.builtInPin
    @State private var user = ""
    @State private var password = ""
    @State private var repeatPassword = ""
    @FocusState private var focusedField: String?
    /// The sign-up page (else the login page).
    @State private var signUp = false
    private let showServer = LoginView.builtInServer.isEmpty || LoginView.builtInPin.isEmpty

    var body: some View {
        VStack(spacing: 0) {
            Header(subtitle: "Remote control of your own devices") { EmptyView() }
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text(title).font(.system(size: 22, weight: .bold)).foregroundColor(Q.text)
                    Text(hint).font(.system(size: 14)).foregroundColor(Q.secondary)
                    field("User name", text: $user, id: "user")
                    // The keyboard's Go key sends the form (the button may sit under the keyboard).
                    SecureField("Password", text: $password)
                        .focused($focusedField, equals: "password")
                        .textFieldStyle(.roundedBorder)
                        .submitLabel(.go)
                        .onSubmit(submit)
                        .accessibilityIdentifier("password")
                    if signUp {
                        SecureField("Repeat the password", text: $repeatPassword)
                            .focused($focusedField, equals: "repeat")
                            .textFieldStyle(.roundedBorder)
                            .submitLabel(.go)
                            .onSubmit(submit)
                            .accessibilityIdentifier("repeat")
                    }
                    if showServer {
                        field("Server (host:port)", text: $server, id: "server", keyboard: .URL)
                        field("Server key (SHA-256)", text: $pin, id: "pin")
                            .submitLabel(.go)
                            .onSubmit(submit)
                    }
                    if !engine.error.isEmpty {
                        Text(engine.error).font(.system(size: 14)).foregroundColor(Q.danger)
                            .accessibilityIdentifier("error")
                    } else if signUp {
                        // The sign-up page says the rules for a new user name (as the desktop's status line).
                        Text("A user name has 3 to 32 letters, digits, dots, dashes or underscores, and starts with a letter or digit.")
                            .font(.system(size: 13)).foregroundColor(Q.secondary)
                    }
                    GoldButton(title: signUp ? "Create account" : "Log in", enabled: ready, action: submit)
                        .accessibilityIdentifier(signUp ? "create_account" : "login")
                    Button(action: switchPage) {
                        Text(switchTitle).font(.system(size: 14))
                            .foregroundColor(engine.busy ? Q.disabled : Q.accent)
                            .frame(maxWidth: .infinity)
                    }
                    .disabled(engine.busy)
                    .accessibilityIdentifier("switch_page")
                    if engine.busy {
                        HStack { Spacer(); ProgressView(); Spacer() }
                    }
                }
                .padding(24)
            }
            Text("© 2026 GuoWQ222. All rights reserved.")
                .font(.system(size: 12)).foregroundColor(Q.secondary)
                .frame(maxWidth: .infinity)
                .padding(.bottom, 12)
        }
        .background(Color.white)
    }

    private var title: LocalizedStringKey { signUp ? "Create account" : "Log in" }

    private var hint: LocalizedStringKey { signUp ? "Create a new account" : "Log in to your account" }

    private var switchTitle: LocalizedStringKey {
        signUp ? "Already have an account? Log in" : "No account yet? Create one"
    }

    private var ready: Bool {
        !engine.busy && !user.isEmpty && !password.isEmpty && !server.isEmpty && (!signUp || !repeatPassword.isEmpty)
    }

    private func submit() {
        guard ready else { return }
        focusedField = nil
        if signUp {
            engine.signUp(server: server, pin: pin, user: user, password: password, repeatPassword: repeatPassword)
        } else {
            engine.logIn(server: server, pin: pin, user: user, password: password)
        }
    }

    /// To the other page: the password typed again is cleared, and so is what the last page was told.
    private func switchPage() {
        signUp.toggle()
        repeatPassword = ""
        engine.error = ""
    }

    private func field(_ title: LocalizedStringKey, text: Binding<String>, id: String,
                       keyboard: UIKeyboardType = .default) -> some View {
        TextField(title, text: text)
            .focused($focusedField, equals: id)
            .textFieldStyle(.roundedBorder)
            .keyboardType(keyboard)
            .textInputAutocapitalization(.never)
            .disableAutocorrection(true)
            .accessibilityIdentifier(id)
    }
}

struct DevicesView: View {
    @EnvironmentObject var engine: Engine
    @State private var removing: Device?
    /// Connect on a PC another device of the account controls: asked first (Take Control).
    @State private var takingOver: Device?
    /// That take-over is for its files only (Files in its menu).
    @State private var takingOverFiles = false

    var body: some View {
        VStack(spacing: 0) {
            Header(subtitle: "My devices") {
                Menu {
                    Button("Log out") { engine.logOut() }
                } label: {
                    Image(systemName: "ellipsis.circle").font(.system(size: 22)).foregroundColor(Q.nightText)
                }
                .accessibilityIdentifier("menu")
            }
            if !engine.error.isEmpty {
                Text(engine.error).font(.system(size: 13)).foregroundColor(Q.danger).padding(.horizontal, 20)
                    .padding(.vertical, 8)
            }
            // What the PC or the server said after a session, for a moment (`Engine.say`).
            if let note = engine.pcNotice {
                Text(note.text).font(.system(size: 13)).foregroundColor(Q.secondary).padding(.horizontal, 20)
                    .padding(.vertical, 8)
                    .accessibilityIdentifier("notice")
            }
            let others = engine.devices.filter { $0.id != engine.ownDeviceId }
            ScrollView {
                LazyVStack(spacing: 12) {
                    if others.isEmpty {
                        Text("No other devices on this account yet. Install Queqiao on a PC and log in there with this account.")
                            .font(.system(size: 15)).foregroundColor(Q.secondary).multilineTextAlignment(.center)
                            .padding(.vertical, 24)
                    }
                    ForEach(others) { device in
                        DeviceCard(device: device,
                                   onConnect: {
                                       takingOverFiles = false
                                       if device.controlledBy.isEmpty { engine.connect(device) } else { takingOver = device }
                                   },
                                   onFiles: {
                                       takingOverFiles = true
                                       if device.controlledBy.isEmpty {
                                           engine.connect(device, filesOnly: true)
                                       } else {
                                           takingOver = device
                                       }
                                   },
                                   onWake: { engine.wake(device) }, onRemove: { removing = device },
                                   onEndControl: { engine.endControl(device) })
                    }
                    HelpCard()
                }
                .padding(16)
            }
            .takeOverAlert(
                controller: takingOver?.controlledBy ?? "",
                isPresented: Binding(get: { takingOver != nil }, set: { if !$0 { takingOver = nil } }),
                onCancel: { takingOver = nil },
                onTakeOver: {
                    if let device = takingOver { engine.connect(device, takeOver: true, filesOnly: takingOverFiles) }
                    takingOver = nil
                })
        }
        .background(Color.white)
        .alert(item: $removing) { device in
            Alert(
                title: Text("Remove \(device.name)?"),
                message: Text("It leaves this account. To add it back, log in on it again."),
                primaryButton: .destructive(Text("Remove")) { engine.remove(device) },
                secondaryButton: .cancel(Text("Cancel")))
        }
    }
}

struct DeviceCard: View {
    let device: Device
    let onConnect: () -> Void
    /// A session for its files only, without the desktop (the picture is not shown).
    let onFiles: () -> Void
    let onWake: () -> Void
    let onRemove: () -> Void
    let onEndControl: () -> Void
    @State private var wakeAsked = false

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Circle().fill(device.online ? Q.online : Q.offline).frame(width: 10, height: 10)
                Text(device.name).font(.system(size: 18, weight: .bold)).foregroundColor(.white).lineLimit(1)
                Spacer()
                Menu {
                    if device.online && device.controllable {
                        Button(action: onFiles) { Label("Files (without the desktop)", systemImage: "folder") }
                            .accessibilityIdentifier("files_only:\(device.name)")
                    }
                    Button("Remove from this account", role: .destructive, action: onRemove)
                } label: {
                    Image(systemName: "ellipsis").font(.system(size: 20)).foregroundColor(Q.heroMuted).padding(8)
                }
            }
            Text(device.online ? "Online" : "Offline").font(.system(size: 13)).foregroundColor(Q.heroMuted)
            if !device.controlledBy.isEmpty {
                // The being-controlled banner: who controls it, and Disconnect.
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Being controlled").font(.system(size: 14, weight: .bold)).foregroundColor(Q.accent)
                        Text("\(device.controlledBy) is controlling it").font(.system(size: 13)).foregroundColor(Q.text)
                            .lineLimit(2)
                    }
                    Spacer()
                    Button("Disconnect", action: onEndControl).font(.system(size: 13)).foregroundColor(Q.accent)
                        .accessibilityIdentifier("end_control:\(device.name)")
                }
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Q.bannerBack)
                .cornerRadius(8)
                .padding(.top, 8)
                .accessibilityIdentifier("controlled:\(device.name)")
            }
            if device.online {
                GoldButton(title: "Connect", enabled: device.controllable, action: onConnect)
                    .padding(.top, 10)
                    .accessibilityIdentifier("connect:\(device.name)")
            } else {
                // Offline: woken up through another device of the account on its network (Wake-on-LAN).
                GoldButton(title: wakeAsked ? "Waking it up…" : "Wake up", enabled: !wakeAsked) {
                    wakeAsked = true
                    onWake()
                }
                .padding(.top, 10)
            }
        }
        .padding(16)
        .background(LinearGradient(colors: [Q.heroTop, Q.heroBottom], startPoint: .top, endPoint: .bottom))
        .cornerRadius(12)
    }
}

/// Help someone: the help ID and code the other PC shows.
struct HelpCard: View {
    @EnvironmentObject var engine: Engine
    @State private var id = ""
    @State private var code = ""

    private func helpField(_ field: Binding<String>) -> Binding<String> {
        Binding(get: { field.wrappedValue }, set: { value in
            var pair = [UInt8](repeating: 0, count: 32)
            let length = pair.withUnsafeMutableBufferPointer {
                qq_parse_invitation(value, $0.baseAddress, $0.count)
            }
            let parts = String(decoding: pair.prefix(length), as: UTF8.self).split(separator: "/")
            if parts.count == 2 {
                id = String(parts[0])
                code = String(parts[1])
            } else {
                field.wrappedValue = value
            }
        })
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Help someone").font(.system(size: 17, weight: .bold)).foregroundColor(Q.text)
            Text("Paste an invitation into either field to fill in both, then tap Connect.")
                .font(.system(size: 13)).foregroundColor(Q.secondary)
            TextField("Help ID", text: helpField($id))
                .textFieldStyle(.roundedBorder)
                .keyboardType(.numberPad)
                .accessibilityIdentifier("help_id")
            TextField("Help code", text: helpField($code))
                .textFieldStyle(.roundedBorder)
                .textInputAutocapitalization(.characters)
                .disableAutocorrection(true)
                .accessibilityIdentifier("help_code")
            GoldButton(title: engine.helping ? "Waiting for the answer…" : "Connect",
                       enabled: !engine.helping && !id.isEmpty) {
                engine.help(id: id, code: code)
            }
            .accessibilityIdentifier("help_connect")
        }
        .padding(16)
        .background(Color(hex: 0xF5F6FA))
        .cornerRadius(12)
    }
}
