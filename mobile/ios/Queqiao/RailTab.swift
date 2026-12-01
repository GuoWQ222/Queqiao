import Foundation

// Where the put-away rail's magpie tab sits and where a drag of it ends (the Android app's RailTab.kt, the same rules):
// an edge of the screen and a share of it, the nearest edge taken when it is let go.

/// The screen's edge the put-away rail's tab sits on.
enum TabEdge: String, CaseIterable {
    case left, top, right, bottom

    /// The left or the right side: the tab's place along it goes from top to bottom.
    var sideways: Bool { self == .left || self == .right }
}

/// Where the tab sits: an edge and how far along it, 0...1 (left to right along the top and the bottom, top to bottom
/// along the sides). Kept upright and on its side each, as text ("right 0.5", as the Android app keeps it).
struct TabPlace: Equatable {
    let edge: TabEdge
    let along: CGFloat

    init(edge: TabEdge, along: CGFloat) {
        self.edge = edge
        self.along = min(max(along, 0), 1)
    }

    /// A kept place, or nil when there is none or it cannot be read.
    init?(saved: String) {
        let parts = saved.split(separator: " ")
        guard parts.count == 2, let edge = TabEdge(rawValue: String(parts[0])), let along = Double(parts[1]),
              along.isFinite else { return nil }
        self.init(edge: edge, along: CGFloat(along))
    }

    var saved: String { "\(edge.rawValue) \(Double(along))" }

    /// Where it sits until it is moved: the middle of the rail's own edge (the right on its side, else the bottom).
    static func standard(wide: Bool) -> TabPlace { TabPlace(edge: wide ? .right : .bottom, along: 0.5) }
}

/// The room the tab moves in: the safe area (`size`, the controls' coordinates, 0 at its top left) and the screen
/// beyond it on each side (`left`, `top`, `right`, `bottom`). The tab sits half past the safe area's edge, at most 12
/// points past the screen's own edge where there is no inset (so most of it stays to be tapped), and keeps `margin`
/// from the safe area's corners along an edge (a screen's rounded corners): any place on any edge leaves it whole
/// along its edge, whatever the size is now (after the phone turned, in a window of another size, above the keyboard).
struct TabRoom {
    let size: CGSize
    let left: CGFloat
    let top: CGFloat
    let right: CGFloat
    let bottom: CGFloat
    var tab: CGFloat = 40
    var margin: CGFloat = 12

    private var half: CGFloat { tab / 2 }

    private func inset(_ edge: TabEdge) -> CGFloat {
        switch edge {
        case .left: return left
        case .top: return top
        case .right: return right
        case .bottom: return bottom
        }
    }

    /// The tab's centre across an edge: on the safe area's edge, moved half the tab past it (less where the screen
    /// ends sooner).
    private func across(_ edge: TabEdge) -> CGFloat {
        let out = min(half, inset(edge) + 12)
        switch edge {
        case .left: return half - out
        case .top: return half - out
        case .right: return size.width - half + out
        case .bottom: return size.height - half + out
        }
    }

    /// The range of the tab's centre along an edge (its middle only, when the room is too small for the tab).
    private func span(_ edge: TabEdge) -> ClosedRange<CGFloat> {
        let length = edge.sideways ? size.height : size.width
        let start = half + margin
        let end = length - half - margin
        return end >= start ? start...end : (start + end) / 2...(start + end) / 2
    }

    /// The tab's centre at `place`.
    func center(_ place: TabPlace) -> CGPoint {
        let span = span(place.edge)
        let along = span.lowerBound + (span.upperBound - span.lowerBound) * place.along
        let across = across(place.edge)
        return place.edge.sideways ? CGPoint(x: across, y: along) : CGPoint(x: along, y: across)
    }

    /// The tab's centre while a finger moves it: anywhere between where it would sit on each of the four edges.
    func clamp(_ point: CGPoint) -> CGPoint {
        let minX = across(.left), maxX = across(.right), minY = across(.top), maxY = across(.bottom)
        return CGPoint(x: maxX >= minX ? min(max(point.x, minX), maxX) : (minX + maxX) / 2,
                       y: maxY >= minY ? min(max(point.y, minY), maxY) : (minY + maxY) / 2)
    }

    /// Where the tab let go with its centre at `point` goes: the nearest place it can sit on any edge, so it keeps its
    /// position along that edge and slides the least. Ties go to the right, the bottom, the left, then the top.
    func snap(_ point: CGPoint) -> TabPlace {
        var best = TabPlace.standard(wide: true)
        var bestDistance = CGFloat.greatestFiniteMagnitude
        for edge in [TabEdge.right, .bottom, .left, .top] {
            let span = span(edge)
            let along = min(max(edge.sideways ? point.y : point.x, span.lowerBound), span.upperBound)
            let across = across(edge)
            let distance = edge.sideways ? hypot(point.x - across, point.y - along)
                : hypot(point.x - along, point.y - across)
            if distance < bestDistance {
                bestDistance = distance
                let length = span.upperBound - span.lowerBound
                best = TabPlace(edge: edge, along: length > 0 ? (along - span.lowerBound) / length : 0.5)
            }
        }
        return best
    }
}
