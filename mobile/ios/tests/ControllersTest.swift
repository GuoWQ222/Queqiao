// From mobile/ios on an Apple silicon Mac with an iOS simulator running:
//   xcrun --sdk iphonesimulator swiftc -target arm64-apple-ios15.0-simulator \
//     -sdk "$(xcrun --sdk iphonesimulator --show-sdk-path)" Queqiao/Controllers.swift tests/ControllersTest.swift -o /tmp/controllers
//   xcrun simctl spawn booted /tmp/controllers
// Writable GameController snapshots drive the real element handlers. Only the outbound engine is a test double.
import Foundation
import GameController

final class Engine {
    static let shared = Engine()
    var viewOnly = false
    var frames: [(Int, GamepadState)] = []
    var removed: [Int] = []
    func gamepad(_ slot: Int, _ state: GamepadState) { frames.append((slot, state)) }
    func gamepadGone(_ slot: Int) { removed.append(slot) }
}

@main
struct ControllersTest {
    static func main() {
        func check(_ ok: Bool, _ name: String) {
            guard ok else {
                FileHandle.standardError.write(Data("FAILED \(name)\n".utf8))
                exit(1)
            }
            print("passed \(name)")
        }
        func pump() { RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.12)) }
        let engine = Engine()
        let model = Controllers(engine: engine)
        model.start()
        let micro = GCController.withMicroGamepad()
        let full = GCController.withExtendedGamepad()
        let microPad = micro.microGamepad!
        let fullPad = full.extendedGamepad!
        let notifications = NotificationCenter.default
        for device in [micro, full] {
            notifications.post(name: .GCControllerDidConnect, object: device)
        }
        notifications.post(name: .GCControllerDidConnect, object: micro)
        check(model.attached.filter { $0 === micro }.count == 1, "duplicate connection is ignored")
        microPad.buttonA.setValue(1)
        pump()
        check(Controllers.state(of: micro.physicalInputProfile).buttons == Controllers.a, "micro A mapping")
        check(model.received.contains(ObjectIdentifier(micro)) && model.assigned.isEmpty && engine.frames.isEmpty, "input detected when host has no slots")
        model.limit = 2
        microPad.buttonA.setValue(0)
        pump()
        check(model.assigned.isEmpty, "first release does not allocate")
        microPad.buttonX.setValue(1)
        pump()
        check(engine.frames.last?.0 == 0 && engine.frames.last?.1.buttons == Controllers.x, "micro X on slot 0")
        microPad.buttonX.setValue(0)
        pump()
        check(engine.frames.last?.1 == GamepadState(), "micro button release")
        microPad.dpad.setValueForXAxis(-1, yAxis: 0)
        pump()
        check(engine.frames.last?.1.buttons == Controllers.dpadLeft, "micro D-pad")
        fullPad.buttonB.setValue(1)
        fullPad.leftTrigger.setValue(0.625)
        fullPad.rightThumbstick.setValueForXAxis(-0.5, yAxis: 0.75)
        pump()
        let expected = GamepadState(buttons: Controllers.b, lt: 0.625, rx: -0.5, ry: 0.75)
        check(engine.frames.last?.0 == 1 && engine.frames.last?.1 == expected, "extended buttons trigger and stick on slot 1")
        fullPad.buttonB.setValue(0)
        fullPad.leftTrigger.setValue(0)
        fullPad.rightThumbstick.setValueForXAxis(0, yAxis: 0)
        pump()
        check(engine.frames.last?.1 == GamepadState(), "extended neutral")
        fullPad.leftThumbstick.setValueForXAxis(0.75, yAxis: -0.25)
        pump()
        check(engine.frames.last?.1 == GamepadState(lx: 0.75, ly: -0.25), "stick alone reports changes")
        fullPad.rightTrigger.setValue(0.5)
        pump()
        check(engine.frames.last?.1.rt == 0.5, "trigger alone reports changes")
        model.limit = 1
        check(engine.removed == [1] && model.assigned.count == 1, "capability reduction releases excess slot")
        model.viewOnly = true
        let count = engine.frames.count
        microPad.buttonA.setValue(1)
        pump()
        check(engine.frames.count == count && engine.frames.last?.1 == GamepadState(), "view only neutralizes and suppresses forwarding")
        notifications.post(name: .GCControllerDidDisconnect, object: micro)
        check(model.received.contains(ObjectIdentifier(micro)) == false && engine.removed == [1, 0], "disconnect clears local and remote state")
        model.viewOnly = false
        microPad.buttonA.setValue(0)
        pump()
        check(engine.frames.count == count && !model.received.contains(ObjectIdentifier(micro)), "detached input ignored")
        fullPad.buttonY.setValue(1)
        pump()
        check(engine.frames.last?.0 == 0 && engine.frames.last?.1.buttons == Controllers.y, "remaining pad reuses a free slot")
        model.stop()
        let stopped = engine.frames.count
        fullPad.buttonY.setValue(0)
        pump()
        check(engine.frames.count == stopped && model.assigned.isEmpty && model.received.isEmpty &&
              model.attached.isEmpty && engine.removed == [1, 0, 0], "session stop removes handlers and remote slots")
        print("CONTROLLER_CHECK_PASS")
    }
}
