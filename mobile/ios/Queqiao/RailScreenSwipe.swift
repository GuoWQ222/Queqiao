import Foundation

enum RailScreenSwipe {
    /// One display per completed vertical drag. A short flick must finish in the direction it travelled.
    static func target(current: Int, count: Int, translation: CGSize, velocity: CGSize) -> Int? {
        guard count > 1, (0..<count).contains(current) else { return nil }
        let dy = translation.height
        guard abs(dy) > abs(translation.width) else { return nil }
        let vy = velocity.height
        let flick = abs(vy) > 900 && abs(vy) > abs(velocity.width) && vy.sign == dy.sign
        guard abs(dy) > 64 || flick else { return nil }
        if dy < 0 { return current == count - 1 ? 0 : current + 1 }
        return current == 0 ? count - 1 : current - 1
    }
}
