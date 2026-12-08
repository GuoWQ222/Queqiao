import SwiftUI

// The pieces of the session's controls: the rail's buttons, the control center's tiles, rows and segmented choices,
// the panel's shape and the gesture guide. Night-blue panels with gold for what is on or chosen (Theme.swift).

/// One choice of a segmented control: the value it stands for, its title and its accessibility identifier.
struct QChoice {
    let value: String
    let title: LocalizedStringKey
    let id: String
}

/// A segmented control: the choices side by side, the chosen one gold.
struct QSegmented: View {
    let choices: [QChoice]
    let selected: String
    let choose: (String) -> Void

    var body: some View {
        HStack(spacing: 4) {
            ForEach(choices, id: \.value) { choice in
                let on = choice.value == selected
                Button {
                    choose(choice.value)
                } label: {
                    Text(choice.title)
                        .font(.system(size: 14, weight: on ? .semibold : .regular))
                        .lineLimit(1)
                        .minimumScaleFactor(0.7)
                        // A long title ("By quality" of five) shrinks rather than touch the edges.
                        .padding(.horizontal, 4)
                        .foregroundColor(on ? Q.onGold : Q.nightText)
                        .frame(maxWidth: .infinity, minHeight: 36)
                        .background(on ? Q.gold : Color.clear)
                        .cornerRadius(8)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PlainButtonStyle())
                .accessibilityAddTraits(on ? .isSelected : [])
                .accessibilityIdentifier(choice.id)
            }
        }
        .padding(3)
        .background(Q.nightChip)
        .cornerRadius(10)
    }
}

/// A button of the quick rail: an icon (a symbol, or the magpie) above a short label; gold while what it opens is on.
struct QRailButton: View {
    let title: LocalizedStringKey
    let image: Image
    let symbol: Bool
    let on: Bool
    /// Its own column's width on the right-hand rail; nil in the bottom bar, where the buttons share the width.
    let width: CGFloat?
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: 4) {
                if symbol {
                    image
                        .font(.system(size: 20, weight: .medium))
                        .frame(height: 26)
                        .accessibilityHidden(true)
                } else {
                    image
                        .renderingMode(.original)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 26, height: 26)
                        .accessibilityHidden(true)
                }
                Text(title)
                    .font(.system(size: 11, weight: on ? .semibold : .regular))
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            .foregroundColor(on ? Q.gold : Q.nightText)
            .frame(width: width, height: 54)
            .frame(maxWidth: width == nil ? CGFloat.infinity : nil)
            .contentShape(Rectangle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityIdentifier(id)
    }
}

/// A square tile of the control center's quick row: an icon above its label, gold-bordered while on.
/// A quick tile: a quarter of its row (four to a row, as the Android app's), its icon over its name (two lines where a
/// quarter of a narrow phone is too little for it); gold while what it stands for is on; `dot`, a state's colour in
/// its corner (the network's delay).
struct QTile: View {
    let title: LocalizedStringKey
    let icon: String
    var tint: Color? = nil
    var on = false
    var dot: Color? = nil
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: 6) {
                Image(systemName: icon)
                    .font(.system(size: 22))
                    .frame(height: 26)
                    .foregroundColor(on ? Q.gold : (tint ?? Q.nightText))
                    .accessibilityHidden(true)
                Text(title)
                    .font(.system(size: 11))
                    .lineLimit(2)
                    .multilineTextAlignment(.center)
                    .minimumScaleFactor(0.8)
                    .foregroundColor(on ? Q.gold : Q.nightText)
                    .padding(.horizontal, 4)
            }
            .frame(maxWidth: .infinity)
            .frame(height: 76)
            .background(on ? Q.nightSelected : Q.nightChip)
            .overlay(alignment: .topTrailing) {
                if let dot {
                    Circle().fill(dot).frame(width: 7, height: 7).padding(7)
                }
            }
            .cornerRadius(14)
            .overlay(RoundedRectangle(cornerRadius: 14).stroke(on ? Q.gold : Color.clear, lineWidth: 1.5))
            .contentShape(Rectangle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityIdentifier(id)
    }
}

/// A row that opens a sub-page: icon, title, a short summary at the right and a chevron.
struct QNavRow: View {
    let title: LocalizedStringKey
    let icon: String
    let summary: String
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .font(.system(size: 16))
                    .foregroundColor(Q.gold)
                    .frame(width: 24)
                    .accessibilityHidden(true)
                Text(title).font(.system(size: 15)).foregroundColor(Q.nightText)
                Spacer(minLength: 8)
                if !summary.isEmpty {
                    Text(summary).font(.system(size: 13)).foregroundColor(Q.nightMuted).lineLimit(1)
                }
                Image(systemName: "chevron.right")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundColor(Q.nightMuted)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 48)
            .contentShape(Rectangle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityIdentifier(id)
    }
}

/// A row that does something at once (lock the PC, Ctrl+Alt+Del).
struct QActionRow: View {
    let title: LocalizedStringKey
    let icon: String
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .font(.system(size: 16))
                    .foregroundColor(Q.gold)
                    .frame(width: 24)
                    .accessibilityHidden(true)
                Text(title).font(.system(size: 15)).foregroundColor(Q.nightText)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 48)
            .contentShape(Rectangle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityIdentifier(id)
    }
}

/// One of a list of choices where one is chosen (the PC's screens).
struct QRadioRow: View {
    let title: String
    let selected: Bool
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: selected ? "largecircle.fill.circle" : "circle")
                    .font(.system(size: 18))
                    .foregroundColor(selected ? Q.gold : Q.nightMuted)
                    .accessibilityHidden(true)
                Text(title).font(.system(size: 15)).foregroundColor(Q.nightText)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 46)
            .contentShape(Rectangle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier(id)
    }
}

/// A switch with its title and, under it, a muted line saying what it does.
struct QSwitchRow: View {
    let title: LocalizedStringKey
    var caption: LocalizedStringKey? = nil
    let isOn: Binding<Bool>
    let id: String

    var body: some View {
        Toggle(isOn: isOn) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.system(size: 15)).foregroundColor(Q.nightText)
                if let caption = caption {
                    Text(caption)
                        .font(.system(size: 12))
                        .foregroundColor(Q.nightMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .toggleStyle(SwitchToggleStyle(tint: Q.gold))
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .accessibilityIdentifier(id)
    }
}

/// A label and its value side by side (the Network page).
struct QValueRow: View {
    let title: LocalizedStringKey
    let value: String
    let id: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(title).font(.system(size: 14)).foregroundColor(Q.nightMuted)
            Spacer(minLength: 8)
            Text(value)
                .font(.system(size: 14))
                .foregroundColor(Q.nightText)
                .multilineTextAlignment(.trailing)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier(id)
    }
}

/// The thin line between the rows of a card.
struct QRowDivider: View {
    var body: some View {
        Rectangle().fill(Q.night.opacity(0.6)).frame(height: 1).padding(.leading, 14)
    }
}

/// The control center's outline: all four corners rounded beside the rail, only the top two as a sheet above it.
struct PanelShape: Shape {
    let radius: CGFloat
    let allCorners: Bool

    func path(in rect: CGRect) -> Path {
        let corners: UIRectCorner = allCorners ? .allCorners : [.topLeft, .topRight]
        return Path(UIBezierPath(roundedRect: rect, byRoundingCorners: corners,
                                 cornerRadii: CGSize(width: radius, height: radius)).cgPath)
    }
}

/// The gesture guide: two short steps on a card over the dimmed session, Next then Got it. Shown once when the first
/// picture arrives, and again from the control center's "Gesture guide".
struct GestureGuide: View {
    private let done: () -> Void
    @State private var step = 0

    init(done: @escaping () -> Void) {
        self.done = done
    }

    var body: some View {
        ZStack {
            Color.black.opacity(0.72).ignoresSafeArea()
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 10) {
                    Image(systemName: step == 0 ? "hand.tap" : "cursorarrow")
                        .font(.system(size: 22))
                        .foregroundColor(Q.gold)
                        .accessibilityHidden(true)
                    Text(title).font(.system(size: 18, weight: .bold)).foregroundColor(Q.nightText)
                }
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(0..<rows.count, id: \.self) { i in
                        HStack(alignment: .top, spacing: 10) {
                            Circle().fill(Q.gold).frame(width: 6, height: 6).padding(.top, 7)
                            Text(rows[i])
                                .font(.system(size: 15))
                                .foregroundColor(Q.nightText)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
                HStack(spacing: 6) {
                    ForEach(0..<2, id: \.self) { i in
                        Circle().fill(i == step ? Q.gold : Q.nightChip).frame(width: 7, height: 7)
                    }
                }
                .frame(maxWidth: .infinity)
                .accessibilityHidden(true)
                GoldButton(title: step == 0 ? "Next" : "Got it") {
                    if step == 0 {
                        step = 1
                    } else {
                        done()
                    }
                }
                .accessibilityIdentifier(step == 0 ? "guide_next" : "guide_done")
            }
            .padding(20)
            .frame(maxWidth: 420)
            .background(Q.night)
            .cornerRadius(16)
            .padding(16)
        }
    }

    private var title: LocalizedStringKey {
        step == 0 ? "Touch mode" : "Two fingers and mouse mode"
    }

    private var rows: [LocalizedStringKey] {
        if step == 0 {
            return [
                "Tap - click where you touch",
                "Hold - right click",
                "Drag - drag",
                "Two-finger tap - right click",
            ]
        }
        return [
            "Two fingers - scroll, pinch to zoom",
            "In landscape, swipe up or down on the right toolbar to switch displays",
            "Zoomed in - drag to move the picture; hold, then drag, to drag",
            "Mouse mode - move the pointer like a touchpad, tap to click, hold to drag",
        ]
    }
}
