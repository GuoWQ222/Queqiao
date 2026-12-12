import CoreGraphics
import Foundation

/// State held by the remote picture while a physical keyboard or pointing device controls it.
struct HardwareInput {
    private var heldKeys: [Int: Int] = [:]  // HID usage to remote scancode
    private var heldButtons = 0
    private var wheelRemainder = CGPoint.zero

    mutating func key(_ usage: Int, down: Bool, send: (Int, Bool) -> Void) -> Bool {
        guard let code = Keys.forHID(usage) else { return false }
        if down {
            // The two sides of a modifier can map to the same remote scancode.
            let repeatPress = heldKeys[usage] != nil
            if repeatPress || !heldKeys.values.contains(code) { send(code, true) }
            heldKeys[usage] = code
        } else if heldKeys.removeValue(forKey: usage) != nil && !heldKeys.values.contains(code) {
            send(code, false)
        }
        return true
    }

    mutating func buttons(_ mask: Int, down: Bool, send: (String, Bool) -> Void) {
        // iPadOS 15+ includes the released button in an end event's mask.
        let next: Int
        if down {
            next = heldButtons | mask
        } else {
            next = mask == 0 ? 0 : heldButtons & ~mask
        }
        for (index, name) in ["left", "right", "middle", "x1", "x2"].enumerated() {
            let bit = 1 << index
            if (heldButtons ^ next) & bit != 0 { send(name, next & bit != 0) }
        }
        heldButtons = next
    }

    mutating func scroll(_ distance: CGPoint, discrete: Bool, send: (Int, Bool) -> Void) {
        // UIKit reports content motion. The protocol's positive directions are up and right.
        if discrete {
            if distance.y != 0 { send(distance.y > 0 ? 120 : -120, false) }
            if distance.x != 0 { send(distance.x < 0 ? 120 : -120, true) }
        } else {
            // As for a two-finger scroll on the picture, 40 points correspond to one notch.
            wheelRemainder.x -= distance.x * 3
            wheelRemainder.y += distance.y * 3
            let x = Int(wheelRemainder.x), y = Int(wheelRemainder.y)
            if y != 0 { send(y, false) }
            if x != 0 { send(x, true) }
            wheelRemainder.x -= CGFloat(x)
            wheelRemainder.y -= CGFloat(y)
        }
    }

    mutating func releaseKeys(send: (Int, Bool) -> Void) {
        for code in Set(heldKeys.values) { send(code, false) }
        heldKeys.removeAll()
    }

    mutating func release(key: (Int, Bool) -> Void, button: (String, Bool) -> Void) {
        releaseKeys(send: key)
        buttons(0, down: false, send: button)
        wheelRemainder = .zero
    }
}
