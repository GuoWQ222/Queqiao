import SwiftUI

// The mouse on the screen: in mouse mode its round buttons and wheel strip ("Show mouse buttons"), and in touch mode the
// virtual mouse, a small touchpad with the buttons and a wheel. Their sizes as the Android app's (the user,
// 2026-12-05: small, so that they are not pressed by mistake and leave more of the picture to tap).

/// The see-through grey of the buttons over the picture, pressed, and the pad's fill.
private let buttonFill = Color(red: 0.5, green: 0.5, blue: 0.5).opacity(0.6)
private let buttonPressed = Color(red: 0.63, green: 0.63, blue: 0.63).opacity(0.8)
private let padFill = Color(red: 0.125, green: 0.15, blue: 0.25).opacity(0.5)

/// The wheel's drag for one notch (120, as Windows counts a notch), and a drag shorter than a tap's.
private let wheelNotch: CGFloat = 24
private let wheelTap: CGFloat = 8

/// Which part of a drawn mouse is marked: its left or right button, its wheel, or none.
enum MousePart { case left, right, middle, none }

/// The mouse's buttons and wheel on the screen in mouse mode: a round left and right button side by side at the bottom,
/// and at the right edge a round middle button beside a wheel strip (drag it up or down as a wheel is rolled; a tap on
/// its upper or lower half is one notch). A button stays down while it is held, so a finger on the picture drags
/// meanwhile. Each group moves by its grip (the dots).
struct MouseButtons: View {
    let engine: Engine
    /// The phone on its side: the rail stands at the right edge (the buttons keep clear of it).
    let wide: Bool
    @State private var pair = CGSize.zero
    @State private var side = CGSize.zero

    var body: some View {
        ZStack {
            // Left and right, at the bottom (above the rail upright, which lies along the bottom).
            HStack(spacing: 0) {
                RoundMouseKey(part: .left, label: "Left", id: "mouse_left") { engine.button("left", down: $0) }
                Grip { pair = CGSize(width: pair.width + $0.width, height: pair.height + $0.height) }
                    .frame(width: 28, height: 28)
                RoundMouseKey(part: .right, label: "Right", id: "mouse_right") { engine.button("right", down: $0) }
            }
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("mouse_buttons")
            .offset(pair)
            .padding(.bottom, wide ? 16 : 80)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
            // The middle button and the wheel, at the right edge (left of the rail on the phone's side).
            VStack(spacing: 0) {
                Grip { side = CGSize(width: side.width + $0.width, height: side.height + $0.height) }
                    .frame(width: 48, height: 24)
                HStack(spacing: 8) {
                    RoundMouseKey(part: .middle, label: "Middle", id: "mouse_middle") { engine.button("middle", down: $0) }
                    WheelStrip(height: 112, width: 32, thumb: CGSize(width: 24, height: 40)) { engine.wheel($0) }
                }
            }
            .offset(side)
            .padding(.trailing, wide ? 84 : 12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
        }
    }
}

/// Where a group of buttons is moved from: dots on nothing, so the buttons only press. `moved`: by how much since
/// the last change.
private struct Grip: View {
    let moved: (CGSize) -> Void
    @State private var last = CGSize.zero

    var body: some View {
        Text("⋮⋮")
            .font(.system(size: 12))
            .foregroundColor(Color.white.opacity(0.7))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 2)
                .onChanged { drag in
                    moved(CGSize(width: drag.translation.width - last.width,
                                 height: drag.translation.height - last.height))
                    last = drag.translation
                }
                .onEnded { _ in last = .zero })
            .accessibilityHidden(true)
    }
}

/// A round mouse button: down while the finger is on it, up when it lifts (or the system takes the touch).
struct RoundMouseKey: View {
    let part: MousePart
    let label: LocalizedStringKey
    let id: String
    var size: CGFloat = 48
    let press: (Bool) -> Void
    @GestureState private var held = false

    var body: some View {
        MouseGlyph(part: part)
            .frame(width: size * 0.5, height: size * 0.5)
            .frame(width: size, height: size)
            .background(Circle().fill(held ? buttonPressed : buttonFill))
            .contentShape(Circle())
            .gesture(DragGesture(minimumDistance: 0).updating($held) { _, state, _ in state = true })
            .onChange(of: held) { press($0) }
            .accessibilityElement()
            .accessibilityLabel(Text(label))
            .accessibilityAddTraits(.isButton)
            .accessibilityAction {
                press(true)
                press(false)
            }
            .accessibilityIdentifier(id)
    }
}

/// A mouse seen from above, `part` marked in gold.
struct MouseGlyph: View {
    let part: MousePart

    var body: some View {
        Canvas { context, size in
            let w = size.width * 0.62
            let h = size.height * 0.9
            let left = (size.width - w) / 2
            let top = (size.height - h) / 2
            let line = size.width * 0.07
            let split = top + h * 0.42
            let mid = left + w / 2
            let body = Path(roundedRect: CGRect(x: left, y: top, width: w, height: h), cornerRadius: w / 2)
            switch part {
            case .left, .right:
                // The marked half of the top, inside the body's outline.
                var inside = context
                inside.clip(to: body)
                inside.fill(Path(CGRect(x: part == .left ? left : mid, y: top, width: w / 2, height: split - top)),
                            with: .color(Q.gold))
            case .middle:
                context.fill(Path(roundedRect: CGRect(x: mid - w * 0.09, y: top + h * 0.1, width: w * 0.18,
                                                      height: h * 0.26), cornerRadius: w * 0.09),
                             with: .color(Q.gold))
            case .none:
                break
            }
            context.stroke(body, with: .color(.white), lineWidth: line)
            var lines = Path()
            lines.move(to: CGPoint(x: left, y: split))
            lines.addLine(to: CGPoint(x: left + w, y: split))
            if part != .middle {
                lines.move(to: CGPoint(x: mid, y: top))
                lines.addLine(to: CGPoint(x: mid, y: split))
            }
            context.stroke(lines, with: .color(.white), lineWidth: line)
        }
        .accessibilityHidden(true)
    }
}

/// The wheel: a strip with a thumb that follows the finger. A drag scrolls (up rolls it away from the person: the page
/// goes up; 120 per `wheelNotch`); a tap on the upper or lower half is one notch that way.
struct WheelStrip: View {
    var height: CGFloat = 200
    var width: CGFloat = 48
    var thumb = CGSize(width: 40, height: 72)
    let wheel: (Int) -> Void
    @State private var offset: CGFloat = 0
    @State private var lastY: CGFloat?
    @State private var rest: CGFloat = 0
    @State private var travelled: CGFloat = 0

    var body: some View {
        let travel = (height - thumb.height) / 2
        let arrow = max(8, thumb.height * 13 / 72)
        ZStack {
            RoundedRectangle(cornerRadius: width * 0.3).fill(buttonFill)
            VStack(spacing: 0) {
                Text("▲").font(.system(size: arrow)).foregroundColor(Q.gold)
                Spacer(minLength: 0)
                Circle().fill(Q.gold).frame(width: thumb.height * 8 / 72, height: thumb.height * 8 / 72)
                Spacer(minLength: 0)
                Text("▼").font(.system(size: arrow)).foregroundColor(Q.gold)
            }
            .padding(.vertical, 4)
            .frame(width: thumb.width, height: thumb.height)
            .background(RoundedRectangle(cornerRadius: thumb.width * 0.3).fill(Q.night.opacity(0.55)))
            .overlay(RoundedRectangle(cornerRadius: thumb.width * 0.3)
                .stroke(Color.white.opacity(0.85), lineWidth: thumb.width < 32 ? 1.5 : 2))
            .offset(y: offset)
        }
        .frame(width: width, height: height)
        .contentShape(Rectangle())
        .gesture(DragGesture(minimumDistance: 0)
            .onChanged { drag in
                let y = drag.location.y
                if let before = lastY {
                    let dy = y - before
                    travelled += abs(dy)
                    offset = min(max(offset + dy, -travel), travel)
                    rest += -dy / wheelNotch * 120
                    let notches = Int(rest)
                    if notches != 0 {
                        wheel(notches)
                        rest -= CGFloat(notches)
                    }
                }
                lastY = y
            }
            .onEnded { drag in
                if travelled < wheelTap { wheel(drag.startLocation.y < height / 2 ? 120 : -120) }
                lastY = nil
                rest = 0
                travelled = 0
                withAnimation(.easeOut(duration: 0.15)) { offset = 0 }
            })
        .accessibilityElement()
        .accessibilityLabel(Text("Wheel"))
        .accessibilityAdjustableAction { direction in
            wheel(direction == .increment ? 120 : -120)
        }
        .accessibilityIdentifier("mouse_wheel")
    }
}

/// The virtual mouse, in touch mode: a small touchpad over the picture with the mouse's buttons, for the moments a
/// finger on the picture is not enough (hovering, a precise spot, a right click where the finger would cover it).
/// Moving a finger on the pad moves the PC's pointer (drawn on the picture, faster for a faster finger); a tap on the
/// pad is a left click. Beside it a wheel; below it the left, middle and right buttons (each down while held, so the
/// pad drags meanwhile). The bar on top moves the panel; "–" folds it into a round button that opens it again.
/// Fingers on the picture beside it still touch where they land.
struct VirtualMouse: View {
    let engine: Engine
    let wide: Bool
    /// The pad's finger moved by (dx, dy) points over a time in milliseconds (`RemoteScreenView.nudgePointer`).
    let nudge: (CGFloat, CGFloat, Double) -> Void
    @State private var place = CGSize.zero
    @State private var open = true
    @State private var padLast: CGPoint?
    @State private var padLastAt = Date()
    @State private var padStart = Date()
    @State private var padMoved: CGFloat = 0
    /// The folded button's drag so far (a short one is a tap that opens it).
    @State private var foldedDrag = CGSize.zero

    var body: some View {
        Group {
            if open { panel } else { folded }
        }
        .offset(place)
        .padding(.leading, 12)
        .padding(.bottom, wide ? 0 : 80)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: wide ? .leading : .bottomLeading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("virtual_mouse")
    }

    private func moveBy(_ d: CGSize) {
        place = CGSize(width: place.width + d.width, height: place.height + d.height)
    }

    /// Folded: a round button that opens it again, and moves it when dragged.
    private var folded: some View {
        MouseGlyph(part: .none)
            .frame(width: 28, height: 28)
            .frame(width: 52, height: 52)
            .background(Circle().fill(padFill))
            .overlay(Circle().stroke(Color.white.opacity(0.6), lineWidth: 1.5))
            .contentShape(Circle())
            .gesture(DragGesture(minimumDistance: 0)
                .onChanged { drag in
                    moveBy(CGSize(width: drag.translation.width - foldedDrag.width,
                                  height: drag.translation.height - foldedDrag.height))
                    foldedDrag = drag.translation
                }
                .onEnded { drag in
                    if hypot(drag.translation.width, drag.translation.height) < 10 { open = true }
                    foldedDrag = .zero
                })
            .accessibilityElement()
            .accessibilityLabel(Text("Virtual mouse"))
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { open = true }
            .accessibilityIdentifier("virtual_mouse_open")
    }

    private var panel: some View {
        VStack(spacing: 8) {
            // The bar: drag to move, "–" to fold.
            HStack(spacing: 0) {
                Grip(moved: moveBy).frame(height: 24)
                Button {
                    open = false
                } label: {
                    Text("–").font(.system(size: 16)).foregroundColor(.white).frame(width: 28, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PlainButtonStyle())
                .accessibilityLabel(Text("Fold"))
                .accessibilityIdentifier("virtual_mouse_fold")
            }
            // The pad, and the wheel beside it.
            HStack(spacing: 8) {
                RoundedRectangle(cornerRadius: 12)
                    .fill(Color.white.opacity(0.12))
                    .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.white.opacity(0.4), lineWidth: 1))
                    .frame(height: 120)
                    .contentShape(Rectangle())
                    .gesture(padGesture)
                    .accessibilityElement()
                    .accessibilityLabel(Text("Touchpad"))
                    .accessibilityIdentifier("virtual_mouse_pad")
                WheelStrip(height: 120) { engine.wheel($0) }
            }
            // The buttons.
            HStack {
                RoundMouseKey(part: .left, label: "Left", id: "virtual_left") { engine.button("left", down: $0) }
                Spacer(minLength: 0)
                RoundMouseKey(part: .middle, label: "Middle", id: "virtual_middle", size: 40) {
                    engine.button("middle", down: $0)
                }
                Spacer(minLength: 0)
                RoundMouseKey(part: .right, label: "Right", id: "virtual_right") { engine.button("right", down: $0) }
            }
        }
        .padding(8)
        .frame(width: 220)
        .background(RoundedRectangle(cornerRadius: 16).fill(padFill))
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(Color.white.opacity(0.35), lineWidth: 1))
    }

    /// The pad: the finger's moves move the PC's pointer; a short touch that did not move is a left click.
    private var padGesture: some Gesture {
        DragGesture(minimumDistance: 0)
            .onChanged { drag in
                let now = Date()
                if let last = padLast {
                    let dx = drag.location.x - last.x
                    let dy = drag.location.y - last.y
                    padMoved += hypot(dx, dy)
                    if dx != 0 || dy != 0 { nudge(dx, dy, now.timeIntervalSince(padLastAt) * 1000) }
                } else {
                    padStart = now
                    padMoved = 0
                }
                padLast = drag.location
                padLastAt = now
            }
            .onEnded { _ in
                if Date().timeIntervalSince(padStart) < 0.25 && padMoved < 10 {
                    engine.button("left", down: true)
                    engine.button("left", down: false)
                }
                padLast = nil
            }
    }
}
