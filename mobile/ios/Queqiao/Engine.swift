import CoreMedia
import Foundation
import Network
import UIKit
import VideoToolbox

/// One device of the account, as the list shows it.
struct Device: Identifiable, Equatable {
    let id: String
    let name: String
    let online: Bool
    let controllable: Bool
    /// Another device of the account controlling it now ("being controlled"), empty for none.
    var controlledBy = ""
}

/// Where the app is: logging in, the device list, a session.
enum Screen: Equatable {
    case login
    case devices
    case session(Device)
}

/// What a session shows over its picture.
struct SessionState: Equatable {
    var stage = "connecting"
    var relayed = false
    var path = ""
    /// The relay's place ("Shanghai"; `relayZh` "上海"), empty when direct or unnamed.
    var relay = ""
    var relayZh = ""
    var message = ""
    var passwordNeeded = false
    /// "busy": another device controls the PC (empty: someone of another account helping).
    var controller = ""
    /// The person may take control from `controller` (a device of the account, not asked to already).
    var mayTakeOver = false
    /// "failed": no relay server could carry it while "always through a relay server" is on (the direct way offered).
    var noRelay = false
    /// Whether the network the session's packets leave from is paid by the byte (mobile data, a hotspot), as its path
    /// says; nil: not known.
    var metered: Bool?
    /// "On mobile data" was said for the stretch the session is on it now.
    var dataTold = false
}

/// How sessions reach the PC (the Network page; kept): always through a relay server, and the relay server asked for
/// first ("": automatic, the account server's choice).
struct RelayChoice: Equatable {
    var always = false
    var server = ""
}

/// A relay server the account offers: its name ("beijing") and place in English and Chinese.
struct RelayServer: Equatable {
    let name: String
    let place: String
    let placeZh: String
}

/// The session's figures, once a second (as the desktop's card).
struct Figures: Equatable {
    var fps = 0.0
    var mbps = 0.0
    var rttMs: Double?
    var relayed = false
}

/// What the PC takes besides a mouse and keys: touch (the tablet touch mode) and up to `gamepads` game controllers.
/// `told`: the PC said (its Queqiao from 2026-12-03 on); before, neither.
struct InputKinds: Equatable {
    var told = false
    var touch = false
    var gamepads = 0
}

/// Super Screen as the PC last told it: on (a virtual screen of that size) or off; `note`: why it did not change.
struct SuperScreen: Equatable {
    var on = false
    var width = 0
    var height = 0
    var note = ""
}

/// The PC's pointer as it last showed it: its picture and the point in it that points (nil image: none yet).
struct RemotePointer {
    var image: UIImage?
    var hotX: CGFloat = 0
    var hotY: CGFloat = 0
}

/// Something said once over the picture (or on the device list): `at` tells two alike apart.
struct Note: Equatable {
    let text: String
    let at = Date()
}

/// The phone's microphone to the PC (the core's microphone.rs), as the core last said: on, recording now (a program
/// there records from the virtual microphone, or that PC does not say who does), whether that PC says who records
/// (nil: not yet), whether it could not take it, and the programs recording there from it and, as [program,
/// microphone], from others.
struct MicrophoneState: Equatable {
    var on = false
    var record = false
    var tells: Bool?
    var refused = false
    var listening: [String] = []
    var elsewhere: [[String]] = []

    init() {}

    init(_ m: [String: Any]) {
        on = m["on"] as? Bool ?? false
        record = m["record"] as? Bool ?? false
        tells = m["tells"] as? Bool
        refused = m["refused"] as? Bool ?? false
        listening = m["listening"] as? [String] ?? []
        elsewhere = (m["elsewhere"] as? [[String]] ?? []).filter { $0.count == 2 }
    }
}

/// The picture as the decoder reads it from the stream: its codec ("H.264", "H.265") and size in pixels.
struct StreamInfo: Equatable {
    var codec: String
    var width: Int
    var height: Int
}

/// The app's side of the Rust core (crates/queqiao-mobile, through include/queqiao_mobile.h): starts it, turns its
/// events into state the views observe, and sends commands. One per app.
final class Engine: ObservableObject {
    static let shared = Engine()

    let core: OpaquePointer?
    @Published var screen: Screen = .login
    @Published var devices: [Device] = []
    @Published var error = ""
    @Published var busy = true
    @Published var session = SessionState()
    @Published var notice = ""
    @Published var figures = Figures()
    /// The PC's screens: how many, which one is shown, their sizes (width, height; empty until the PC says).
    @Published var screenCount = 1
    @Published var currentScreen = 0
    @Published var screenSizes: [CGSize] = []
    /// What the PC takes besides a mouse and keys ("input_kinds", once the channel opens).
    @Published var inputKinds = InputKinds()
    @Published var superScreen = SuperScreen()
    /// The PC's pointer shape (drawn where the phone's pointer is in mouse mode and for the virtual mouse).
    @Published var pointer = RemotePointer()
    /// False while the PC hides its pointer (a game, a video): moves go as movement then (the game mouse).
    @Published var pointerVisible = true
    /// The picture's short side the phone's decoder holds it to (0: none), for the Display page to say so.
    @Published var decoderLimit = 0
    /// What the PC (or the account server) says, shown over the picture during a session and on the device list
    /// otherwise: why its sound does not come, a screen that cannot be shown, a size that failed.
    @Published var pcNotice: Note?
    /// The session's picture as decoded (VideoDecoder sets it), nil until its first format.
    @Published var stream: StreamInfo?
    /// View only (the session's tile, for that session): no input reaches the PC, no pointer, wheel, keys or typing.
    @Published var viewOnly = false
    /// A help request waits for its answer.
    @Published var helping = false
    /// The session is for files only (the device's Files): the files screen from the start, no picture, and leaving it
    /// ends the session (as on Android).
    @Published private(set) var filesOnly = false
    /// How sessions reach the PC (the Network page's relay switch and relay server), kept on the phone.
    @Published private(set) var relayChoice = RelayChoice(
        always: UserDefaults.standard.bool(forKey: "relayAlways"),
        server: UserDefaults.standard.string(forKey: "relayServer") ?? "")
    /// The relay servers the account offers (`askRelays`).
    @Published private(set) var relays: [RelayServer] = []
    /// The phone's microphone to the PC as the core last said (`microphone(_:)` turns it on and off).
    @Published private(set) var microphoneState = MicrophoneState()
    /// The session's sound engine (SessionView's): it records the microphone while the core says so, also with the app
    /// out of sight (so not through a view).
    weak var player: AudioPlayer?
    private(set) var ownDeviceId = ""
    /// Simulator tests: the device to connect to once listed, and text to type once its picture shows.
    private var testConnect = ProcessInfo.processInfo.environment["QUEQIAO_TEST_CONNECT"]
    private var testType = ProcessInfo.processInfo.environment["QUEQIAO_TEST_TYPE"]
    // Only local to the app. A cancelled attempt can end after the next tap.
    private var attempt = 0
    private var activeAttempt: Int?
    /// The phone's networks watched: a change during a session makes the core look at its network at once (not at
    /// its next check, up to 2 s later), as Wi-Fi giving way to mobile data does.
    private let pathMonitor = NWPathMonitor()
    /// The phone's Wi-Fi, mobile data and cable, named to the core (PhoneNetworks.swift): mobile data a standby.
    private var phoneNetworks: PhoneNetworks?
    /// The networks as last seen (their interfaces and the path's status), nil before the first look.
    private var lastPath: String?

    private init() {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let folder = support.appendingPathComponent("Queqiao", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        core = qq_start(folder.path, UIDevice.current.name)
        let thread = Thread { [weak self] in self?.readEvents() }
        thread.name = "queqiao-events"
        thread.start()
        // What this phone decodes in hardware: with H.265 the PC's "Automatic" may send it.
        command(["decoders": ["hevc": VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC)]])
        pathMonitor.pathUpdateHandler = { [weak self] path in
            let seen = path.availableInterfaces.map(\.name).joined(separator: ",") + "|\(path.status)"
            DispatchQueue.main.async { self?.pathChanged(seen) }
        }
        pathMonitor.start(queue: DispatchQueue(label: "queqiao-networks"))
        phoneNetworks = PhoneNetworks { [weak self] list in self?.command(["networks": list]) }
        sendRelayChoice()
        // The saved login, if there is one.
        command(["resume": [String: Any]()])
        // Tests in the Simulator (.github/workflows/ios.yml): a login given as "server|pin|user|password" (simctl passes
        // it as SIMCTL_CHILD_QUEQIAO_TEST_LOGIN). Nothing sets it on a phone.
        if let test = ProcessInfo.processInfo.environment["QUEQIAO_TEST_LOGIN"] {
            let parts = test.components(separatedBy: "|")
            if parts.count == 4 {
                logIn(server: parts[0], pin: parts[1], user: parts[2], password: parts[3])
            }
        }
    }

    @discardableResult
    func command(_ object: [String: Any]) -> Bool {
        guard let data = try? JSONSerialization.data(withJSONObject: object),
              let text = String(data: data, encoding: .utf8) else { return false }
        return qq_command(core, text) != 0
    }

    /// The login page: an account that exists (a name the server does not know is refused, never made).
    func logIn(server: String, pin: String, user: String, password: String) {
        busy = true
        error = ""
        command(["login": loginFields(server: server, pin: pin, user: user, password: password)])
    }

    /// The sign-up page: a new account, the password typed twice (the core checks both and the server's rules).
    func signUp(server: String, pin: String, user: String, password: String, repeatPassword: String) {
        busy = true
        error = ""
        var fields = loginFields(server: server, pin: pin, user: user, password: password)
        fields["repeat"] = repeatPassword
        command(["sign_up": fields])
    }

    private func loginFields(server: String, pin: String, user: String, password: String) -> [String: Any] {
        [
            "server": server.trimmingCharacters(in: .whitespaces),
            "pin": pin.trimmingCharacters(in: .whitespaces).lowercased(),
            "user": user.trimmingCharacters(in: .whitespaces),
            "password": password,
        ]
    }

    /// Why the core did not send the login or sign-up form (its "problem"), in the phone's language.
    private static func problemText(_ problem: String) -> String? {
        switch problem {
        case "server": return NSLocalizedString("Please fill in the server and its key.", comment: "")
        case "missing": return NSLocalizedString("Please enter a user name and a password.", comment: "")
        case "name":
            return NSLocalizedString(
                "A user name has 3 to 32 letters, digits, dots, dashes or underscores, and starts with a letter or digit.",
                comment: "")
        case "password":
            return NSLocalizedString("A password has 8 to 128 characters and is not the user name.", comment: "")
        case "repeat": return NSLocalizedString("The two passwords are not the same.", comment: "")
        default: return nil
        }
    }

    func logOut() { command(["log_out": [String: Any]()]) }

    /// A session with `device`; `takeOver`: from the device of the account controlling it (the person confirmed);
    /// `directOnce`: this once without "always through a relay server" (the person's tap after no relay could carry
    /// it); `filesOnly`: for its files, without the picture.
    func connect(_ device: Device, takeOver: Bool = false, directOnce: Bool = false, filesOnly: Bool = false) {
        attempt += 1
        activeAttempt = attempt
        self.filesOnly = filesOnly
        Files.shared.sessionStarting()
        resetSessionState()
        session = SessionState()
        figures = Figures()
        stream = nil
        viewOnly = false
        screen = .session(device)
        if !command(["connect": ["device": device.id, "take_over": takeOver,
                                 "direct_once": directOnce, "attempt": attempt]]) {
            session.stage = "failed"
            session.message = NSLocalizedString("Could not start the connection. Try again.", comment: "")
        }
    }

    /// The relay switch and relay server: kept, and the session reconnects with them (the core says when: a note).
    func chooseRelay(_ choice: RelayChoice) {
        relayChoice = choice
        UserDefaults.standard.set(choice.always, forKey: "relayAlways")
        UserDefaults.standard.set(choice.server, forKey: "relayServer")
        sendRelayChoice()
    }

    private func sendRelayChoice() {
        command(["relay": ["always": relayChoice.always, "server": relayChoice.server]])
    }

    /// The account's relay servers, to choose from: they come in `relays`.
    func askRelays() { command(["relays": [String: Any]()]) }

    /// What the last session's PC said and showed, forgotten (a new session or help begins).
    private func resetSessionState() {
        pcNotice = nil
        screenCount = 1
        currentScreen = 0
        screenSizes = []
        inputKinds = InputKinds()
        superScreen = SuperScreen()
        pointer = RemotePointer()
        pointerVisible = true
        decoderLimit = 0
    }

    /// Ends another device's session with `device` (the being-controlled banner's Disconnect).
    func endControl(_ device: Device) { command(["end_control": device.id]) }

    func disconnect() {
        command(["disconnect": [String: Any]()])
        screen = .devices
    }

    func remove(_ device: Device) { command(["remove_device": device.id]) }

    // Input: the picture's 0..1 coordinates, buttons, the wheel, keys by scancode (none while view only).
    func move(_ x: CGFloat, _ y: CGFloat) {
        guard !viewOnly else { return }
        command(["move": ["x": Double(min(max(x, 0), 1)), "y": Double(min(max(y, 0), 1))]])
    }

    func button(_ name: String, down: Bool) {
        guard !viewOnly else { return }
        command(["button": ["button": name, "down": down]])
    }

    func wheel(_ delta: Int, horizontal: Bool = false) {
        guard !viewOnly else { return }
        command(["wheel": ["delta": delta, "horizontal": horizontal]])
    }

    func key(_ scancode: Int, down: Bool) {
        guard !viewOnly else { return }
        command(["key": ["scancode": scancode, "extended": Keys.extended(scancode), "down": down]])
    }

    func remote(_ name: String) { command(["command": name]) }

    /// A relative pointer move in mouse counts (the PC's pointer hidden: games read movement, not positions).
    func delta(_ dx: Int, _ dy: Int) {
        guard !viewOnly, dx != 0 || dy != 0 else { return }
        command(["delta": ["dx": dx, "dy": dy]])
    }

    /// Tablet touch mode: the fingers now, each (id, x, y) with x and y 0..1 on the PC's screen; empty: all up.
    /// `cancel`: they were taken off without effect (the gesture went elsewhere).
    func touch(_ points: [(Int, CGFloat, CGFloat)], cancel: Bool = false) {
        guard !viewOnly else { return }
        let list = points.map { [$0.0, Double($0.1), Double($0.2)] as [Any] }
        command(["touch": ["points": list, "cancel": cancel]])
    }

    /// A game controller's state (Controllers.swift): XInput's button bits, triggers 0..1, sticks -1..1 (up positive).
    func gamepad(_ index: Int, _ state: GamepadState) {
        command(["gamepad": ["index": index, "buttons": state.buttons, "lt": Double(state.lt), "rt": Double(state.rt),
                             "lx": Double(state.lx), "ly": Double(state.ly), "rx": Double(state.rx),
                             "ry": Double(state.ry)]])
    }

    func gamepadGone(_ index: Int) { command(["gamepad_gone": index]) }

    /// Super Screen: the PC shows a virtual screen of `width` x `height` at `refresh` Hz and Windows' `scale` (%)
    /// instead of its own screens (they go dark), until it is turned off (0 x 0) or the session ends.
    func superScreen(width: Int, height: Int, refresh: Int, scale: Int) {
        command(["super_screen": ["width": width, "height": height, "refresh": refresh, "scale": scale]])
    }

    /// The highest bitrate in kbit/s instead of the quality's; 0: the quality's own.
    func maxBitrate(_ kbit: Int) { command(["max_bitrate": kbit]) }

    /// `text` said once: over the picture during a session, on the device list otherwise.
    func say(_ text: String) {
        let note = Note(text: text)
        pcNotice = note
        DispatchQueue.main.asyncAfter(deadline: .now() + 10) { [weak self] in
            if self?.pcNotice == note { self?.pcNotice = nil }
        }
    }

    func password(_ text: String) { command(["password": text]) }

    func sendClipboard(_ text: String) { command(["clipboard": text]) }

    /// Text typed on the PC as characters (any language); none while view only.
    func typeText(_ text: String) {
        guard !viewOnly else { return }
        command(["text": text])
    }

    /// Helping someone: their help ID and code (empty: the person there is asked).
    func help(id: String, code: String) {
        helping = true
        error = ""
        command(["help": ["id": id.trimmingCharacters(in: .whitespaces), "code": code.trimmingCharacters(in: .whitespaces)]])
    }

    func wake(_ device: Device) { command(["wake": device.id]) }

    func picture(fps: Int, quality: String) { command(["picture": ["fps": fps, "quality": quality]]) }

    /// The picture's short side at most (1080, 720), or 0 for the PC's screen as it is.
    func resolution(_ shortSide: Int) { command(["resolution": shortSide]) }

    func showScreen(_ n: Int) { command(["screen": n]) }

    func muteSpeakers(_ mute: Bool) { command(["mute_speakers": mute]) }

    /// The phone's microphone to the PC: the phone records once a program there records from it.
    func microphone(_ on: Bool) { command(["microphone": on]) }

    /// While the microphone goes there, that PC's default microphone is the one it comes out of (on unless off).
    func microphoneDefault(_ on: Bool) { command(["microphone_default": on]) }
    /// Off: the PC's speakers muted from here stay muted after the session.
    func restoreSpeakers(_ on: Bool) { command(["restore_speakers": on]) }

    /// The app left the phone's screen (`paused`) or came back: the PC makes no pictures and sends no sound meanwhile
    /// (the sound still when `sound`); back, a keyframe at once.
    func pause(_ paused: Bool, sound: Bool) { command(["pause": ["paused": paused, "sound": sound]]) }

    /// The phone's clipboard text to the PC's clipboard; false when it holds no text.
    func sendPhoneClipboard() -> Bool {
        guard let text = UIPasteboard.general.string, !text.isEmpty else { return false }
        sendClipboard(text)
        return true
    }

    /// The PC's notices in the phone's language when they are ones the app knows (the core's protocol.rs
    /// NO_SCREEN_STAND_IN, the agent's words about screens and picture sizes); others as they came.
    static func noticeText(_ said: String) -> String {
        if said == "That PC has no screen on (a laptop with its lid closed, or no monitor plugged in): "
            + "Queqiao shows a virtual screen instead during this session." {
            return NSLocalizedString(said, comment: "")
        }
        if said == "the screen can be changed once this PC's own desktop takes input again" {
            return NSLocalizedString(
                "The screen can be changed once that PC shows its own desktop again (not while its sign-in, lock or administrator screen is up).",
                comment: "")
        }
        if let n = numbers(said, #"^screen (\d{1,3}) cannot be shown; screen (\d{1,3}) again$"#) {
            return String(format: NSLocalizedString(
                "That screen (%lld) cannot be shown: the one before (%lld) is shown again.", comment: ""), n.0, n.1)
        }
        if let n = numbers(said, #"^that picture size failed on this PC: (\d{1,5})x(\d{1,5}) again$"#) {
            return String(format: NSLocalizedString(
                "That picture size did not work on that PC: it is back to %lld × %lld.", comment: ""), n.0, n.1)
        }
        // The phone's microphone as that PC took it, or could not (the agent's session.rs). Its stop is the person's
        // own doing: nothing said.
        if let regex = try? NSRegularExpression(
            pattern: #"^your microphone plays into "[^"]*" on that PC; its programs hear it on the microphone "([^"]*)"$"#),
           let match = regex.firstMatch(in: said, range: NSRange(said.startIndex..., in: said)),
           let name = Range(match.range(at: 1), in: said) {
            return String(format: NSLocalizedString(
                "Your microphone goes to that PC: its programs hear it on the microphone “%@”.", comment: ""),
                String(said[name]))
        }
        if said == "the microphone from you stopped" { return "" }
        if said.hasPrefix("that PC has no virtual microphone") {
            return NSLocalizedString(
                "That PC has no virtual microphone, so your microphone cannot go there. Reinstall Queqiao on it (its installer adds one).",
                comment: "")
        }
        if said.hasPrefix("Queqiao's virtual microphone is not installed on that Mac") {
            return NSLocalizedString(
                "Queqiao's virtual microphone is not installed on that Mac: the Queqiao service installs it (is it running?).",
                comment: "")
        }
        if said.hasPrefix("someone helping from another account cannot send a microphone") {
            return NSLocalizedString("Someone helping from another account cannot send a microphone to that PC.",
                                     comment: "")
        }
        return said
    }

    /// Programs' names as the person reads them ("a program" where that PC's system does not name them).
    static func programs(_ names: [String]?) -> String {
        var named: [String] = []
        for name in names ?? [] where !name.isEmpty && !named.contains(name) { named.append(name) }
        return named.isEmpty ? NSLocalizedString("a program", comment: "") : named.joined(separator: ", ")
    }

    /// The two numbers `pattern`'s groups find in `text`, or nil.
    private static func numbers(_ text: String, _ pattern: String) -> (Int, Int)? {
        guard let regex = try? NSRegularExpression(pattern: pattern),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              match.numberOfRanges == 3,
              let a = Range(match.range(at: 1), in: text), let b = Range(match.range(at: 2), in: text),
              let first = Int(text[a]), let second = Int(text[b]) else { return nil }
        return (first, second)
    }

    /// A pointer event's picture: straight ARGB pixels (little-endian: B, G, R, A bytes; base64) into an image.
    static func pointerOf(_ p: [String: Any]) -> RemotePointer? {
        guard let width = p["width"] as? Int, let height = p["height"] as? Int, width > 0, height > 0,
              width <= 256, height <= 256,
              let text = p["argb"] as? String, var bytes = Data(base64Encoded: text).map({ [UInt8]($0) }),
              bytes.count >= width * height * 4 else { return nil }
        // Premultiplied, as a CGImage with alpha wants.
        for i in 0..<(width * height) {
            let a = UInt16(bytes[4 * i + 3])
            for c in 0..<3 { bytes[4 * i + c] = UInt8(UInt16(bytes[4 * i + c]) * a / 255) }
        }
        let info = CGBitmapInfo(rawValue: CGBitmapInfo.byteOrder32Little.rawValue
            | CGImageAlphaInfo.premultipliedFirst.rawValue)
        guard let provider = CGDataProvider(data: Data(bytes[0..<(width * height * 4)]) as CFData),
              let image = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
                                  bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: info,
                                  provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
        else { return nil }
        return RemotePointer(image: UIImage(cgImage: image), hotX: CGFloat(p["hot_x"] as? Int ?? 0),
                             hotY: CGFloat(p["hot_y"] as? Int ?? 0))
    }

    /// The phone's networks changed (`seen`): told to the core during a session.
    private func pathChanged(_ seen: String) {
        defer { lastPath = seen }
        guard let last = lastPath, last != seen, case .session = screen else { return }
        command(["network_changed": [String: Any]()])
    }

    private func readEvents() {
        var buffer = [UInt8](repeating: 0, count: 1 << 20)
        while true {
            let length = buffer.withUnsafeMutableBufferPointer { qq_next_event(core, 500, $0.baseAddress, $0.count) }
            if length <= 0 { continue }
            let data = Data(buffer[0..<length])
            guard let event = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { continue }
            DispatchQueue.main.async { self.onEvent(event) }
        }
    }

    private func onEvent(_ event: [String: Any]) {
        if let state = event["session"] as? [String: Any], state["attempt"] as? Int != activeAttempt {
            return
        }
        // The files' events (listings, transfers) are the files' own (Files.swift); it sees the others too.
        if Files.shared.onEvent(event) { return }
        if let loggedIn = event["logged_in"] as? [String: Any] {
            ownDeviceId = loggedIn["device"] as? String ?? ""
            busy = false
            error = ""
            if screen == .login { screen = .devices }
        } else if event["logged_out"] != nil {
            busy = false
            screen = .login
        } else if let list = event["devices"] as? [[String: Any]] {
            devices = list.map {
                Device(
                    id: $0["id"] as? String ?? "",
                    name: $0["name"] as? String ?? "",
                    online: $0["online"] as? Bool ?? false,
                    controllable: $0["controllable"] as? Bool ?? false,
                    controlledBy: $0["controlled_by"] as? String ?? ""
                )
            }
            if let name = testConnect, screen == .devices, let device = devices.first(where: { $0.name == name && $0.online }) {
                testConnect = nil
                connect(device)
            }
        } else if let list = event["relays"] as? [[String: Any]] {
            relays = list.map {
                RelayServer(name: $0["name"] as? String ?? "", place: $0["place"] as? String ?? "",
                            placeZh: $0["place_zh"] as? String ?? "")
            }
        } else if let choice = event["relay_choice"] as? [String: Any] {
            // When the relay choice reaches a session: at once (it reconnects), or from the next one.
            say(NSLocalizedString(choice["now"] as? Bool == true
                ? "The session reconnects with it." : "It applies from the next session (this one has no relay server).",
                comment: ""))
        } else if let failure = event["error"] as? [String: Any] {
            busy = false
            helping = false
            error = Engine.problemText(failure["problem"] as? String ?? "") ?? failure["message"] as? String ?? ""
        } else if let s = event["session"] as? [String: Any] {
            var state = session
            switch s["state"] as? String ?? "" {
            case "path":
                state.relayed = s["relayed"] as? Bool ?? false
                state.path = s["path"] as? String ?? ""
                state.relay = s["relay"] as? String ?? ""
                state.relayZh = s["relay_zh"] as? String ?? ""
                state.metered = s["metered"] as? Bool
            case "picture":
                state.stage = "picture"
                if let text = testType {
                    testType = nil
                    DispatchQueue.main.asyncAfter(deadline: .now() + 2) { self.typeText(text) }
                }
            case "failed":
                state.stage = "failed"
                state.message = s["message"] as? String ?? ""
                state.noRelay = s["no_relay"] as? Bool ?? false
            case "busy":
                // Another device has the PC: the session view asks whether to take control.
                state.stage = "busy"
                state.controller = s["controller"] as? String ?? ""
                state.mayTakeOver = s["may_take_over"] as? Bool ?? false
            case "ended":
                state.stage = "ended"
                state.message = s["why"] as? String ?? ""
                if case .session = screen { screen = .devices }
            case let other:
                state.stage = other
            }
            // Mobile data (as the Android app): said when the picture comes on it, again after it was on Wi-Fi in
            // between (with Wi-Fi and mobile data both up, the session moves there when Wi-Fi stops).
            if state.metered != true {
                state.dataTold = false
            } else if state.stage == "picture" && !state.dataTold {
                state.dataTold = true
                say(NSLocalizedString("On mobile data: watch your data use", comment: ""))
            }
            session = state
        } else if event["password_needed"] != nil {
            session.passwordNeeded = true
        } else if let result = event["password_result"] as? [String: Any] {
            if result["ok"] as? Bool == true { session.passwordNeeded = false }
        } else if let text = event["clipboard"] as? String {
            // The PC's clipboard on the phone.
            UIPasteboard.general.string = text
        } else if let said = event["notice"] as? String {
            notice = said
            let text = Engine.noticeText(said)
            if !text.isEmpty { say(text) }
        } else if let m = event["microphone"] as? [String: Any] {
            // The phone's microphone: recorded while the core says so; what that PC says of it in the phone's words.
            let state = MicrophoneState(m)
            microphoneState = state
            player?.microphone(state.record)
            if let restart = m["restart"] as? [String: Any] {
                let asDefault = m["as_default"] as? Bool ?? true
                say(String(format: NSLocalizedString(
                    asDefault
                        ? "On that PC, %@ still records from “%@”, not from your microphone: restart it there and it takes yours."
                        : "On that PC, %@ still records from “%@”, not from your microphone: choose the virtual microphone in it there.",
                    comment: ""),
                    Engine.programs(restart["programs"] as? [String]), restart["microphone"] as? String ?? ""))
            } else if let heard = m["heard"] as? [String] {
                say(String(format: NSLocalizedString("On that PC, %@ can hear your microphone.", comment: ""),
                           Engine.programs(heard)))
            }
        } else if let s = event["stats"] as? [String: Any] {
            figures = Figures(
                fps: s["fps"] as? Double ?? 0,
                mbps: s["mbps"] as? Double ?? 0,
                rttMs: s["rtt_ms"] as? Double,
                relayed: s["relayed"] as? Bool ?? false
            )
        } else if let s = event["screens"] as? [String: Any] {
            let sizes = (s["sizes"] as? [[Any]] ?? []).map { size -> CGSize in
                CGSize(width: (size.first as? Int) ?? 0, height: (size.count > 1 ? size[1] as? Int : nil) ?? 0)
            }
            screenSizes = sizes
            screenCount = max(1, (s["sizes"] as? [Any])?.count ?? 1)
            currentScreen = s["current"] as? Int ?? 0
        } else if let kinds = event["input_kinds"] as? [String: Any] {
            inputKinds = InputKinds(told: true, touch: kinds["touch"] as? Bool ?? false,
                                    gamepads: kinds["gamepads"] as? Int ?? 0)
        } else if let s = event["super_screen"] as? [String: Any] {
            superScreen = SuperScreen(on: s["on"] as? Bool ?? false, width: s["width"] as? Int ?? 0,
                                      height: s["height"] as? Int ?? 0, note: s["note"] as? String ?? "")
        } else if let p = event["pointer"] as? [String: Any] {
            if let shape = Engine.pointerOf(p) { pointer = shape }
        } else if let visible = event["pointer_visible"] as? Bool {
            pointerVisible = visible
        } else if let limit = event["decoder_limit"] as? Int {
            decoderLimit = limit
        } else if let granted = event["help_granted"] as? [String: Any] {
            helping = false
            activeAttempt = nil
            filesOnly = false
            Files.shared.sessionStarting()
            resetSessionState()
            session = SessionState()
            figures = Figures()
            stream = nil
            viewOnly = false
            screen = .session(Device(id: granted["id"] as? String ?? "", name: granted["name"] as? String ?? "",
                                     online: true, controllable: true))
        }
    }
}
