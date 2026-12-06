import Foundation
import GameController

/// A game controller's state as the PC's virtual controller takes it: XInput's button bits, the triggers 0..1, the
/// sticks -1..1 (up and right positive).
struct GamepadState: Equatable {
    var buttons = 0
    var lt: Float = 0
    var rt: Float = 0
    var lx: Float = 0
    var ly: Float = 0
    var rx: Float = 0
    var ry: Float = 0
}

/// Game controllers attached to the phone (Bluetooth, USB) played on the PC, where it takes them (`limit`, from the
/// PC's word: `Engine.inputKinds`): each one, in the order it is first used, is the PC's controller 1 to 4, a virtual
/// Xbox controller there. Its buttons, triggers, sticks and pad go as XInput has them (A, B, X and Y by their place:
/// the bottom button is A); the state goes whenever it changes, and a neutral one when the app leaves the screen, so
/// nothing stays held. A controller taken away goes away on the PC too. Rumble does not come back (yet).
final class Controllers: ObservableObject {
    /// The PC's controllers at most (the protocol's MAX_GAMEPADS).
    static let most = 4

    // XInput's bits (the protocol's GamepadState).
    static let dpadUp = 0x0001
    static let dpadDown = 0x0002
    static let dpadLeft = 0x0004
    static let dpadRight = 0x0008
    static let start = 0x0010
    static let back = 0x0020
    static let leftThumb = 0x0040
    static let rightThumb = 0x0080
    static let leftShoulder = 0x0100
    static let rightShoulder = 0x0200
    static let guide = 0x0400
    static let a = 0x1000
    static let b = 0x2000
    static let x = 0x4000
    static let y = 0x8000

    private let engine: Engine

    /// How many controllers the PC plays (0: none; it said so, or it never said).
    var limit = 0 {
        didSet {
            limit = min(max(limit, 0), Controllers.most)
            if limit == 0 { release(gone: true) }
        }
    }

    /// View only: nothing goes to the PC.
    var viewOnly = false {
        didSet { if viewOnly { release(gone: false) } }
    }

    /// The controllers attached to the phone now, as the system lists them.
    @Published private(set) var attached: [GCController] = []
    /// The phone's controllers on the PC now: each one's number there (0 to 3).
    @Published private(set) var assigned: [ObjectIdentifier: Int] = [:]

    private var slots: [GCController?] = Array(repeating: nil, count: Controllers.most)
    private var sent = Array(repeating: GamepadState(), count: Controllers.most)
    private var observers: [NSObjectProtocol] = []

    init(engine: Engine = .shared) {
        self.engine = engine
    }

    /// Controllers coming and going are seen, and each one's input read (while the session's picture is shown).
    func start() {
        guard observers.isEmpty else { return }
        let center = NotificationCenter.default
        observers.append(center.addObserver(forName: .GCControllerDidConnect, object: nil, queue: .main) { [weak self] note in
            if let controller = note.object as? GCController { self?.hook(controller) }
            self?.list()
        })
        observers.append(center.addObserver(forName: .GCControllerDidDisconnect, object: nil, queue: .main) { [weak self] note in
            if let controller = note.object as? GCController { self?.gone(controller) }
            self?.list()
        })
        GCController.controllers().forEach(hook)
        list()
    }

    func stop() {
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        for controller in GCController.controllers() {
            controller.extendedGamepad?.valueChangedHandler = nil
        }
        release(gone: true)
    }

    private func list() {
        attached = GCController.controllers().filter { $0.extendedGamepad != nil }
    }

    /// Every controller at rest on the PC (the app left the screen), or gone there too (`gone`: the session ends).
    func release(gone: Bool) {
        for slot in 0..<Controllers.most where slots[slot] != nil {
            if gone {
                drop(slot)
            } else {
                send(slot, GamepadState())
            }
        }
    }

    private func hook(_ controller: GCController) {
        controller.extendedGamepad?.valueChangedHandler = { [weak self, weak controller] pad, _ in
            guard let self, let controller else { return }
            guard let slot = self.slot(for: controller) else { return }
            self.send(slot, Controllers.state(of: pad))
        }
    }

    private func gone(_ controller: GCController) {
        if let slot = slots.firstIndex(where: { $0 === controller }) { drop(slot) }
    }

    /// The PC's number for this controller (the next free one when it is new there), or nil: not played.
    private func slot(for controller: GCController) -> Int? {
        guard limit > 0, !viewOnly, !engine.viewOnly else { return nil }
        if let known = slots.firstIndex(where: { $0 === controller }), known < limit { return known }
        guard let free = (0..<limit).first(where: { slots[$0] == nil }) else { return nil }
        slots[free] = controller
        assigned[ObjectIdentifier(controller)] = free
        // The controller's own lights say which one it is, where it has them.
        controller.playerIndex = GCControllerPlayerIndex(rawValue: free) ?? .indexUnset
        return free
    }

    private func send(_ slot: Int, _ state: GamepadState) {
        guard state != sent[slot] else { return }
        sent[slot] = state
        engine.gamepad(slot, state)
    }

    private func drop(_ slot: Int) {
        if let controller = slots[slot] {
            assigned[ObjectIdentifier(controller)] = nil
            controller.playerIndex = .indexUnset
        }
        slots[slot] = nil
        sent[slot] = GamepadState()
        engine.gamepadGone(slot)
    }

    /// An extended gamepad's state as XInput has it (the face buttons by their place, as the system names them).
    static func state(of pad: GCExtendedGamepad) -> GamepadState {
        var bits = 0
        func add(_ button: GCControllerButtonInput?, _ bit: Int) {
            if button?.isPressed == true { bits |= bit }
        }
        add(pad.buttonA, a)
        add(pad.buttonB, b)
        add(pad.buttonX, x)
        add(pad.buttonY, y)
        add(pad.leftShoulder, leftShoulder)
        add(pad.rightShoulder, rightShoulder)
        add(pad.leftThumbstickButton, leftThumb)
        add(pad.rightThumbstickButton, rightThumb)
        add(pad.buttonMenu, start)
        add(pad.buttonOptions, back)
        add(pad.buttonHome, guide)
        add(pad.dpad.up, dpadUp)
        add(pad.dpad.down, dpadDown)
        add(pad.dpad.left, dpadLeft)
        add(pad.dpad.right, dpadRight)
        func axis(_ value: Float) -> Float { min(max(value, -1), 1) }
        return GamepadState(
            buttons: bits,
            lt: min(max(pad.leftTrigger.value, 0), 1),
            rt: min(max(pad.rightTrigger.value, 0), 1),
            lx: axis(pad.leftThumbstick.xAxis.value),
            ly: axis(pad.leftThumbstick.yAxis.value),
            rx: axis(pad.rightThumbstick.xAxis.value),
            ry: axis(pad.rightThumbstick.yAxis.value))
    }
}
