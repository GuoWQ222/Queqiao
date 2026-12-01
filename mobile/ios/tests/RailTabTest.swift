// The put-away rail's tab (Queqiao/RailTab.swift), tested with Swift on its own (no Simulator: on a Mac, or a Linux
// machine with Swift's toolchain), as the Android app's RailTabTest.kt tests RailTab.kt (the same cases; here the
// tab is 40 points and sits half past the safe area's edge, at most 12 points past the screen's), from the repository:
//   swiftc mobile/ios/Queqiao/RailTab.swift mobile/ios/tests/RailTabTest.swift -o /tmp/rail_tab_test &&
//   /tmp/rail_tab_test
import Foundation

@main
struct RailTabTest {
    static var failures = 0

    static func check(_ ok: Bool, _ what: String) {
        if !ok {
            print("FAILED: \(what)")
            failures += 1
        }
    }

    static func near(_ a: CGFloat, _ b: CGFloat, _ tolerance: CGFloat = 1e-3) -> Bool { abs(a - b) <= tolerance }

    static func at(_ x: CGFloat, _ y: CGFloat, _ actual: CGPoint, _ what: String) {
        check(near(actual.x, x) && near(actual.y, y), "\(what): \(actual), wanted (\(x), \(y))")
    }

    static func place(_ edge: TabEdge, _ along: CGFloat, _ actual: TabPlace?, _ what: String) {
        check(actual?.edge == edge && near(actual?.along ?? -1, along, 1e-4),
              "\(what): \(actual?.saved ?? "nil"), wanted \(edge) \(along)")
    }

    /// A 1000 x 500 safe area, the screen going `left`... beyond it; a 40 point tab, 12 points from the corners.
    static func room(_ width: CGFloat = 1000, _ height: CGFloat = 500, left: CGFloat = 0, top: CGFloat = 0,
                     right: CGFloat = 0, bottom: CGFloat = 0) -> TabRoom {
        TabRoom(size: CGSize(width: width, height: height), left: left, top: top, right: right, bottom: bottom)
    }

    static func main() {
        // The default: the middle of the rail's own edge; half the tab past the safe area's edge where the screen goes
        // on beyond it, 12 points past the screen's edge where it does not.
        place(.right, 0.5, TabPlace.standard(wide: true), "on its side, the default")
        place(.bottom, 0.5, TabPlace.standard(wide: false), "upright, the default")
        at(1000, 250, room(right: 47).center(TabPlace.standard(wide: true)), "right middle, an inset beyond")
        at(1000 - 20 + 12, 250, room().center(TabPlace.standard(wide: true)), "right middle, the screen's edge")
        at(500, 500 - 20 + 20, room(bottom: 34).center(TabPlace.standard(wide: false)), "bottom middle")
        at(1000 - 20 + 15, 250, room(right: 3).center(TabPlace.standard(wide: true)), "right middle, a small inset")

        // Kept as text and read back.
        for p in [TabPlace(edge: .left, along: 0), TabPlace(edge: .top, along: 0.25), TabPlace(edge: .bottom, along: 1),
                  TabPlace(edge: .right, along: 0.123456)] {
            place(p.edge, p.along, TabPlace(saved: p.saved), "read back \(p.saved)")
        }
        check(TabPlace.standard(wide: true).saved == "right 0.5", "saved as \"right 0.5\"")
        for bad in ["", "right", "middle 0.5", "left x", "left 0.5 1", "left nan", "left inf"] {
            check(TabPlace(saved: bad) == nil, "\"\(bad)\" is no place")
        }
        place(.top, 1, TabPlace(saved: "top 7"), "past the end")
        place(.top, 0, TabPlace(saved: "top -2"), "before the start")

        // No insets: across, the tab's centre sits 8 points inside an edge (20 half, 12 past it); along, 32 from the
        // corners (20 half, 12 margin): the sides span 32...468 (436), the top and the bottom 32...968 (936).
        place(.left, (200 - 32) / 436, room().snap(CGPoint(x: 100, y: 200)), "near the left")
        place(.right, (400 - 32) / 436, room().snap(CGPoint(x: 930, y: 400)), "near the right")
        place(.top, (700 - 32) / 936, room().snap(CGPoint(x: 700, y: 60)), "near the top")
        place(.bottom, (300 - 32) / 936, room().snap(CGPoint(x: 300, y: 420)), "near the bottom")

        // In a corner: within the edge's reach; ties go to the right, the bottom, the left, then the top.
        place(.left, 0, room().snap(CGPoint(x: 2, y: 14)), "past the top left corner")
        place(.bottom, 1, room().snap(CGPoint(x: 995, y: 499)), "past the bottom right corner")
        check(room().snap(CGPoint(x: 40, y: 40)).edge == .left, "a tie of the left and the top")
        check(room().snap(CGPoint(x: 960, y: 460)).edge == .right, "a tie of the right and the bottom")

        // A moving tab stays between its places on the four edges.
        at(8, 8, room().clamp(CGPoint(x: -100, y: -100)), "held past the top left")
        at(992, 492, room().clamp(CGPoint(x: 2000, y: 900)), "held past the bottom right")
        at(300, 200, room().clamp(CGPoint(x: 300, y: 200)), "held inside")

        // A room too small for the tab: its middle.
        at(20, 8, room(40, 30).center(TabPlace(edge: .top, along: 0)), "small, the top")
        at(8, 15, room(40, 30).center(TabPlace(edge: .left, along: 1)), "small, the left")
        place(.left, 0.5, room(40, 30).snap(CGPoint(x: 0, y: 15)), "small, let go")

        // Turned: the same share of the edge.
        let turned = room(844, 390, left: 47, right: 47, bottom: 21).snap(CGPoint(x: 820, y: 300))
        place(.right, (300 - 32) / (390 - 64), turned, "on its side")
        let upright = room(390, 844, top: 47, bottom: 34)
        at(390 - 8, 32 + turned.along * (844 - 64), upright.center(turned), "turned upright")

        // Every place leaves the tab whole along its edge and stays where it is let go.
        func random(_ range: ClosedRange<CGFloat>) -> CGFloat { CGFloat.random(in: range) }
        for _ in 0..<2000 {
            let r = room(random(300...1400), random(300...1400), left: random(0...60), top: random(0...60),
                         right: random(0...60), bottom: random(0...60))
            let p = r.snap(CGPoint(x: random(-200...1600), y: random(-200...1600)))
            let c = r.center(p)
            let what = "room \(r.size), \(p.saved)"
            check(p.along >= 0 && p.along <= 1, what)
            if p.edge.sideways {
                check(c.y - 20 >= 12 - 1e-3 && c.y + 20 <= r.size.height - 12 + 1e-3, "\(what): along")
            } else {
                check(c.x - 20 >= 12 - 1e-3 && c.x + 20 <= r.size.width - 12 + 1e-3, "\(what): along")
            }
            let again = r.snap(c)
            check(again.edge == p.edge && near(again.along, p.along), "\(what): let go where it is")
        }

        print(failures == 0 ? "RAIL_TAB_PASS" : "RAIL_TAB_FAIL \(failures)")
        exit(failures == 0 ? 0 : 1)
    }
}
