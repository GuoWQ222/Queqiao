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
            if let mappedSlot, mappedSlot >= limit { releaseMappedPad() }
            for slot in limit..<Controllers.most where slots[slot] != nil { drop(slot) }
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

    /// Local input can be observed even when the PC cannot accept a gamepad.
    @Published private(set) var received: Set<ObjectIdentifier> = []

    private var mappedSlot: Int?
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
        })
        observers.append(center.addObserver(forName: .GCControllerDidDisconnect, object: nil, queue: .main) { [weak self] note in
            if let controller = note.object as? GCController { self?.gone(controller) }
        })
        GCController.controllers().forEach(hook)
    }

    func stop() {
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        for controller in attached { observe(controller, change: nil) }
        attached.removeAll()
        release(gone: true)
        received.removeAll()
    }

    /// Every controller at rest on the PC (the app left the screen), or gone there too (`gone`: the session ends).
    func release(gone: Bool) {
        if gone { releaseMappedPad() }
        else if let mappedSlot { send(mappedSlot, GamepadState()) }
        for slot in 0..<Controllers.most where slots[slot] != nil {
            if gone {
                drop(slot)
            } else {
                send(slot, GamepadState())
            }
        }
    }

    private func hook(_ controller: GCController) {
        guard !attached.contains(where: { $0 === controller }) else { return }
        attached.append(controller)
        observe(controller) { [weak self, weak controller] in
            guard let self, let controller, self.attached.contains(where: { $0 === controller }) else { return }
            let id = ObjectIdentifier(controller)
            if !self.received.contains(id) { self.received.insert(id) }
            let state = Controllers.state(of: controller.physicalInputProfile)
            guard state != GamepadState() || self.assigned[id] != nil else { return }
            guard let slot = self.slot(for: controller) else { return }
            self.send(slot, state)
        }
    }

    // Element callbacks work on iOS 15 too. A direction pad reports its own changes, so skip its child buttons.
    private func observe(_ controller: GCController, change: (() -> Void)?) {
        let profile = controller.physicalInputProfile
        for button in profile.buttons.values where button.collection == nil {
            button.valueChangedHandler = change.map { action in { _, _, _ in action() } }
        }
        for pad in profile.dpads.values {
            pad.valueChangedHandler = change.map { action in { _, _, _ in action() } }
        }
    }

    private func gone(_ controller: GCController) {
        observe(controller, change: nil)
        attached.removeAll { $0 === controller }
        received.remove(ObjectIdentifier(controller))
        if let slot = slots.firstIndex(where: { $0 === controller }) { drop(slot) }
    }

    /// The PC's number for this controller (the next free one when it is new there), or nil: not played.
    private func slot(for controller: GCController) -> Int? {
        guard limit > 0, !viewOnly, !engine.viewOnly else { return nil }
        if let known = slots.firstIndex(where: { $0 === controller }), known < limit { return known }
        guard let free = (0..<limit).first(where: { slots[$0] == nil && $0 != mappedSlot }) else { return nil }
        slots[free] = controller
        assigned[ObjectIdentifier(controller)] = free
        // The controller's own lights say which one it is, where it has them.
        controller.playerIndex = GCControllerPlayerIndex(rawValue: free) ?? .indexUnset
        return free
    }

    // The on-screen pad reserves one free slot, never an attached controller's.
    func mappedPad(_ state: GamepadState) {
        guard !viewOnly, !engine.viewOnly, limit > 0 else { return }
        if mappedSlot == nil, state != GamepadState() {
            mappedSlot = (0..<limit).first { slots[$0] == nil }
        }
        if let mappedSlot { send(mappedSlot, state) }
    }

    func releaseMappedPad() {
        if let slot = mappedSlot {
            send(slot, GamepadState())
            mappedSlot = nil
            drop(slot)
        }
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

    /// Read the controls exposed by this profile. Simpler Bluetooth pads may have only buttons and a D-pad.
    static func state(of profile: GCPhysicalInputProfile) -> GamepadState {
        let buttons = profile.buttons
        let dpads = profile.dpads
        let dpad = dpads[GCInputDirectionPad]
        let left = dpads[GCInputLeftThumbstick]
        let right = dpads[GCInputRightThumbstick]
        var bits = 0
        func add(_ button: GCControllerButtonInput?, _ bit: Int) {
            if button?.isPressed == true { bits |= bit }
        }
        add(buttons[GCInputButtonA], a)
        add(buttons[GCInputButtonB], b)
        add(buttons[GCInputButtonX], x)
        add(buttons[GCInputButtonY], y)
        add(buttons[GCInputLeftShoulder], leftShoulder)
        add(buttons[GCInputRightShoulder], rightShoulder)
        add(buttons[GCInputLeftThumbstickButton], leftThumb)
        add(buttons[GCInputRightThumbstickButton], rightThumb)
        add(buttons[GCInputButtonMenu], start)
        add(buttons[GCInputButtonOptions], back)
        add(buttons[GCInputButtonHome], guide)
        add(dpad?.up, dpadUp)
        add(dpad?.down, dpadDown)
        add(dpad?.left, dpadLeft)
        add(dpad?.right, dpadRight)
        func axis(_ value: Float?) -> Float { min(max(value ?? 0, -1), 1) }
        return GamepadState(
            buttons: bits,
            lt: max(0, axis(buttons[GCInputLeftTrigger]?.value)),
            rt: max(0, axis(buttons[GCInputRightTrigger]?.value)),
            lx: axis(left?.xAxis.value),
            ly: axis(left?.yAxis.value),
            rx: axis(right?.xAxis.value),
            ry: axis(right?.yAxis.value))
    }
}
