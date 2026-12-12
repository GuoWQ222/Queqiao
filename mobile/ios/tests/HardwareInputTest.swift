// From mobile/ios: swiftc Queqiao/{HardwareInput,Keys}.swift tests/HardwareInputTest.swift -o /tmp/input && /tmp/input
import Foundation

@main
struct HardwareInputTest {
    static func main() {
        var input = HardwareInput()
        var events: [String] = []
        func key(_ code: Int, _ down: Bool) { events.append("key \(code) \(down)") }
        func mouse(_ name: String, _ down: Bool) { events.append("\(name) \(down)") }
        func wheel(_ delta: Int, _ horizontal: Bool) { events.append("\(horizontal ? "x" : "y") \(delta)") }
        func expect(_ expected: [String]) {
            precondition(events == expected, "\(events) != \(expected)")
            events.removeAll()
        }

        // A held key may repeat. Either physical Shift keeps the remote Shift held.
        for usage in [0xe1, 0xe5, 4, 4] { precondition(input.key(usage, down: true, send: key)) }
        for usage in [0xe1, 4, 0xe5] { precondition(input.key(usage, down: false, send: key)) }
        expect(["key 42 true", "key 30 true", "key 30 true", "key 30 false", "key 42 false"])
        precondition(!input.key(0xffff, down: true, send: key))

        // Exercise the physical usages separately from iPadOS shortcut routing.
        for usage in [0x29, 0x2B] {
            precondition(input.key(usage, down: true, send: key))
            precondition(input.key(usage, down: false, send: key))
        }
        expect(["key 1 true", "key 1 false", "key 15 true", "key 15 false"])
        for command in [0xe3, 0xe7] {
            for usage in [command, 0x2b] { precondition(input.key(usage, down: true, send: key)) }
            for usage in [0x2b, command] { precondition(input.key(usage, down: false, send: key)) }
            expect(["key 91 true", "key 15 true", "key 15 false", "key 91 false"])
        }
        precondition(Keys.extended(Keys.win) && !Keys.extended(Keys.tab) && !Keys.extended(Keys.esc))
        print("Esc, Tab and left/right Command-Tab HID event sequences passed")

        // Right click while dragging with the primary button, including UIKit's nonempty release mask.
        input.buttons(1, down: true, send: mouse)
        input.buttons(3, down: true, send: mouse)
        input.buttons(2, down: false, send: mouse)
        input.buttons(1, down: false, send: mouse)
        expect(["left true", "right true", "right false", "left false"])

        // A focus loss releases held inputs once. Late key or mouse up events are harmless.
        _ = input.key(0xe3, down: true, send: key)
        input.buttons(2, down: true, send: mouse)
        input.release(key: key, button: mouse)
        input.release(key: key, button: mouse)
        _ = input.key(0xe3, down: false, send: key)
        input.buttons(2, down: false, send: mouse)
        expect(["key 91 true", "right true", "key 91 false", "right false"])

        input.scroll(CGPoint(x: -1, y: 2), discrete: true, send: wheel)
        input.scroll(CGPoint(x: 1, y: -2), discrete: true, send: wheel)
        expect(["y 120", "x 120", "y -120", "x -120"])
        for _ in 0..<2 { input.scroll(CGPoint(x: 0.25, y: -0.25), discrete: false, send: wheel) }
        expect(["y -1", "x -1"])
        print("Hardware key, button, focus release and wheel checks passed")
    }
}
