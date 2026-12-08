import Foundation

@main
struct RailScreenSwipeTest {
    static func main() {
        func target(_ dy: CGFloat, _ vy: CGFloat = 0, dx: CGFloat = 0, vx: CGFloat = 0,
                    current: Int = 1, count: Int = 3) -> Int? {
            RailScreenSwipe.target(current: current, count: count, translation: CGSize(width: dx, height: dy),
                                  velocity: CGSize(width: vx, height: vy))
        }
        precondition(target(-65) == 2 && target(65) == 0)
        precondition(target(-90, current: 2) == 0 && target(90, current: 0) == 2)
        precondition(target(-20, -901) == 2 && target(20, 901) == 0)
        precondition(target(-64, -900) == nil && target(64, 900) == nil)
        precondition(target(-20, 1000) == nil && target(20, -1000) == nil)
        precondition(target(80, dx: 81) == nil && target(0, 1000) == nil)
        precondition(target(-16, -1000, vx: 1200) == nil)
        precondition(target(-100, count: 0) == nil && target(100, current: 0, count: 1) == nil)
        precondition(target(-100, current: 3) == nil)
        print("RAIL_SCREEN_SWIPE_PASS")
    }
}
