import SwiftUI

/// The keyboard panel's pages: the phone's own keyboard, the shortcuts, the PC's keyboard.
enum KeyboardTab: String, CaseIterable {
    case input, shortcuts, pc

    var title: LocalizedStringKey {
        switch self {
        case .input: return "Input method"
        case .shortcuts: return "Shortcuts"
        case .pc: return "PC keyboard"
        }
    }
}

/// A key of the panel's PC keyboard: its set 1 scancode (`Keys.extended` says whether it is an E0 one; below 0: an
/// empty place), what it shows (`upper`: the character Shift makes, drawn above), its width in keys, and whether a
/// finger held on it repeats it, as a PC's keyboard does.
struct PcKey: Hashable {
    let label: String
    let code: Int
    var upper = ""
    var wide: CGFloat = 1
    var repeats = true
}

/// The PC keyboard's keys: the modifiers beside its two pages, the typing keys and the function keys.
enum PcKeyboardLayout {
    static let modifiers = [
        PcKey(label: "Ctrl", code: Keys.ctrl), PcKey(label: "Shift", code: Keys.shift),
        PcKey(label: "Alt", code: Keys.alt), PcKey(label: "Win", code: Keys.win),
    ]

    private static func row(_ labels: String, _ uppers: String, from first: Int) -> [PcKey] {
        let l = Array(labels)
        let u = Array(uppers)
        return l.indices.map { PcKey(label: String(l[$0]), code: first + $0, upper: $0 < u.count ? String(u[$0]) : "") }
    }

    /// The first page: punctuation, digits and letters (the US layout's keys; the PC's layout says what they type).
    static let typing: [[PcKey]] = [
        [
            PcKey(label: "-", code: 0x0C, upper: "_"), PcKey(label: "=", code: 0x0D, upper: "+"),
            PcKey(label: "[", code: 0x1A, upper: "{"), PcKey(label: "]", code: 0x1B, upper: "}"),
            PcKey(label: "\\", code: 0x2B, upper: "|"), PcKey(label: ";", code: 0x27, upper: ":"),
            PcKey(label: "'", code: 0x28, upper: "\""), PcKey(label: ",", code: 0x33, upper: "<"),
            PcKey(label: ".", code: 0x34, upper: ">"), PcKey(label: "/", code: 0x35, upper: "?"),
        ],
        row("1234567890", "!@#$%^&*()", from: 0x02),
        row("QWERTYUIOP", "", from: 0x10),
        row("ASDFGHJKL", "", from: 0x1E) + [PcKey(label: "⌫", code: Keys.backspace)],
        row("ZXCVBNM", "", from: 0x2C) + [
            PcKey(label: "Space", code: Keys.space, wide: 1.5), PcKey(label: "Enter", code: Keys.enter, wide: 1.5),
        ],
    ]

    /// The second page: Esc and the function keys, the editing and moving keys, the arrows.
    static let functions: [[PcKey]] = [
        [
            PcKey(label: "Esc", code: Keys.esc), PcKey(label: "Tab", code: Keys.tab),
            PcKey(label: "`", code: 0x29, upper: "~"), PcKey(label: "PrtSc", code: Keys.printScreen, repeats: false),
            PcKey(label: "ScrLk", code: Keys.scrollLock, repeats: false),
            PcKey(label: "Menu", code: Keys.menu, repeats: false),
        ],
        [
            PcKey(label: "F1", code: Keys.f[0]), PcKey(label: "F2", code: Keys.f[1]), PcKey(label: "F3", code: Keys.f[2]),
            PcKey(label: "Ins", code: Keys.insert), PcKey(label: "Home", code: Keys.home),
            PcKey(label: "PgUp", code: Keys.pageUp),
        ],
        [
            PcKey(label: "F4", code: Keys.f[3]), PcKey(label: "F5", code: Keys.f[4]), PcKey(label: "F6", code: Keys.f[5]),
            PcKey(label: "Del", code: Keys.delete), PcKey(label: "End", code: Keys.end),
            PcKey(label: "PgDn", code: Keys.pageDown),
        ],
        [
            PcKey(label: "F7", code: Keys.f[6]), PcKey(label: "F8", code: Keys.f[7]), PcKey(label: "F9", code: Keys.f[8]),
            PcKey(label: "Caps", code: Keys.capsLock, repeats: false), PcKey(label: "↑", code: Keys.up),
            PcKey(label: "", code: -1),
        ],
        [
            PcKey(label: "F10", code: Keys.f[9]), PcKey(label: "F11", code: Keys.f[10]),
            PcKey(label: "F12", code: Keys.f[11]), PcKey(label: "←", code: Keys.left),
            PcKey(label: "↓", code: Keys.down), PcKey(label: "→", code: Keys.right),
        ],
    ]

    static let pages = [typing, functions]
}

/// What the PC keyboard's fingers do on the PC (`send`: a key down or up). A key goes as a PC's key does: tapped, down
/// and up; held, down and again while it repeats, up when let go. Ctrl, Shift, Alt and Win are keys a finger holds
/// (one thumb on Ctrl, the other taps C), or with `combine` on, tapped once to stay down for the next key and let go
/// after it (tapped again before: forgotten). Nothing stays down on the PC once the panel is closed (`releaseAll`).
final class PcKeyPresses: ObservableObject {
    /// Combination keys: a tapped modifier waits for the next key (`latched`).
    @Published private(set) var combine = false
    /// The modifiers tapped while combining, in the order tapped, waiting for a key.
    @Published private(set) var latched: [Int] = []
    /// The modifiers a finger holds down now.
    @Published private(set) var holding: Set<Int> = []
    /// The keys a finger rests on now (shown pressed).
    @Published private(set) var touched: Set<Int> = []
    private let send: (Int, Bool) -> Void
    private var keysDown: [Int] = []
    /// The latched modifiers sent down for the keys down now.
    private var sentLatched: [Int] = []
    /// Each finger's key: its timer (the hold, then the repeats) and whether it went down as held.
    private var timers: [Int: Timer] = [:]
    private var held: Set<Int> = []

    /// How long a finger rests on a key before it goes down as held, then before it repeats, then between repeats.
    static let holdSeconds = 0.35
    static let repeatDelay = 0.35
    static let repeatEvery = 0.045

    init(send: @escaping (Int, Bool) -> Void) {
        self.send = send
    }

    func combining(_ on: Bool) {
        combine = on
        if !on { latched = [] }
    }

    /// A modifier shown as down (held by a finger, or waiting for the next key).
    func isDown(_ code: Int) -> Bool { holding.contains(code) || latched.contains(code) }

    func modifierDown(_ code: Int) {
        if combine {
            if let i = latched.firstIndex(of: code) { latched.remove(at: i) } else { latched.append(code) }
            return
        }
        guard !holding.contains(code) else { return }
        holding.insert(code)
        send(code, true)
    }

    func modifierUp(_ code: Int) {
        guard holding.remove(code) != nil else { return }
        send(code, false)
    }

    /// A key tapped: down and up, the latched modifiers around it.
    func tap(_ code: Int) {
        keyDown(code)
        keyUp(code)
    }

    /// A key going down (again for each repeat while held), the latched modifiers before it.
    private func keyDown(_ code: Int) {
        if sentLatched.isEmpty && !latched.isEmpty {
            sentLatched = latched
            for m in sentLatched { send(m, true) }
        }
        if !keysDown.contains(code) { keysDown.append(code) }
        send(code, true)
    }

    /// A key let go; once no key is down, the latched modifiers too (they were for that key).
    private func keyUp(_ code: Int) {
        guard let i = keysDown.firstIndex(of: code) else { return }
        keysDown.remove(at: i)
        send(code, false)
        if keysDown.isEmpty && !sentLatched.isEmpty {
            for m in sentLatched.reversed() { send(m, false) }
            sentLatched = []
            latched = []
        }
    }

    /// A finger came down on `key`: resting there it goes down as held, then repeats (where it does).
    func fingerDown(_ key: PcKey) {
        guard timers[key.code] == nil, !held.contains(key.code) else { return }
        touched.insert(key.code)
        timers[key.code] = Timer.scheduledTimer(withTimeInterval: PcKeyPresses.holdSeconds, repeats: false) { [weak self] _ in
            guard let self else { return }
            self.held.insert(key.code)
            self.keyDown(key.code)
            guard key.repeats else {
                self.timers[key.code] = nil
                return
            }
            self.timers[key.code] = Timer.scheduledTimer(withTimeInterval: PcKeyPresses.repeatDelay, repeats: false) { [weak self] _ in
                guard let self else { return }
                self.keyDown(key.code)
                self.timers[key.code] = Timer.scheduledTimer(withTimeInterval: PcKeyPresses.repeatEvery, repeats: true) { [weak self] _ in
                    self?.keyDown(key.code)
                }
            }
        }
    }

    /// The finger left `key`: `lifted` on it (a tap, or the end of a hold), or moved off it (a swipe: nothing sent
    /// unless it was held already).
    func fingerUp(_ key: PcKey, lifted: Bool) {
        timers.removeValue(forKey: key.code)?.invalidate()
        touched.remove(key.code)
        if held.remove(key.code) != nil {
            keyUp(key.code)
        } else if lifted {
            tap(key.code)
        }
    }

    /// Every key this keyboard has down on the PC let go, and the latched modifiers forgotten.
    func releaseAll() {
        timers.values.forEach { $0.invalidate() }
        timers = [:]
        held = []
        touched = []
        for code in keysDown.reversed() { keyUp(code) }
        for code in holding { send(code, false) }
        holding = []
        latched = []
    }
}

/// A shortcut of the Shortcuts page: its keys as shown, what it does, and its keys (or a command of the PC's).
struct Shortcut {
    let keys: String
    let name: LocalizedStringKey
    var codes: [Int] = []
    /// Sent as this command instead (Ctrl+Alt+Del, which the PC's service answers; the lock, as Windows locks for no
    /// sent Win+L).
    var command = ""

    /// The shortcuts, by use: editing, then Windows' own.
    static let all: [Shortcut] = [
        Shortcut(keys: "Ctrl+C", name: "Copy", codes: [Keys.ctrl, Keys.c]),
        Shortcut(keys: "Ctrl+V", name: "Paste", codes: [Keys.ctrl, Keys.v]),
        Shortcut(keys: "Ctrl+X", name: "Cut", codes: [Keys.ctrl, 0x2D]),
        Shortcut(keys: "Ctrl+A", name: "Select all", codes: [Keys.ctrl, 0x1E]),
        Shortcut(keys: "Ctrl+Z", name: "Undo", codes: [Keys.ctrl, Keys.z]),
        Shortcut(keys: "Ctrl+Y", name: "Redo", codes: [Keys.ctrl, 0x15]),
        Shortcut(keys: "Ctrl+S", name: "Save", codes: [Keys.ctrl, 0x1F]),
        Shortcut(keys: "Ctrl+F", name: "Find", codes: [Keys.ctrl, 0x21]),
        Shortcut(keys: "Caps Lock", name: "Caps lock", codes: [Keys.capsLock]),
        Shortcut(keys: "Win", name: "Start menu", codes: [Keys.win]),
        Shortcut(keys: "Win+D", name: "Show desktop", codes: [Keys.win, Keys.d]),
        Shortcut(keys: "Win+E", name: "File Explorer", codes: [Keys.win, 0x12]),
        Shortcut(keys: "Alt+Tab", name: "Switch apps", codes: [Keys.alt, Keys.tab]),
        Shortcut(keys: "Win+Tab", name: "Task view", codes: [Keys.win, Keys.tab]),
        Shortcut(keys: "Alt+F4", name: "Close window", codes: [Keys.alt, Keys.f[3]]),
        Shortcut(keys: "Ctrl+Shift+Esc", name: "Task Manager", codes: [Keys.ctrl, Keys.shift, Keys.esc]),
        Shortcut(keys: "Ctrl+Alt+Del", name: "Security options", command: "ctrl_alt_del"),
        Shortcut(keys: "Win+L", name: "Lock the PC", command: "lock"),
    ]
}

/// The shortcuts as tiles, `columns` a row: the keys, and below them what they do. `send`: one of them chosen.
struct ShortcutGrid: View {
    let columns: Int
    let tileHeight: CGFloat
    let send: (Shortcut) -> Void

    var body: some View {
        let rows = stride(from: 0, to: Shortcut.all.count, by: columns).map {
            Array(Shortcut.all[$0..<min($0 + columns, Shortcut.all.count)])
        }
        VStack(spacing: 8) {
            ForEach(0..<rows.count, id: \.self) { r in
                HStack(spacing: 8) {
                    ForEach(rows[r], id: \.keys) { shortcut in
                        Button {
                            send(shortcut)
                        } label: {
                            VStack(spacing: 2) {
                                Text(shortcut.keys).font(.system(size: 14)).foregroundColor(Q.nightText).lineLimit(1)
                                    .minimumScaleFactor(0.7)
                                Text(shortcut.name).font(.system(size: 12)).foregroundColor(Q.nightMuted).lineLimit(1)
                                    .minimumScaleFactor(0.7)
                            }
                            .padding(.horizontal, 4)
                            .frame(maxWidth: .infinity, minHeight: tileHeight, maxHeight: tileHeight)
                            .background(Q.nightChip)
                            .cornerRadius(10)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(PlainButtonStyle())
                        .accessibilityIdentifier("shortcut_\(shortcut.keys)")
                    }
                    ForEach(0..<(columns - rows[r].count), id: \.self) { _ in
                        Color.clear.frame(maxWidth: .infinity, minHeight: tileHeight, maxHeight: tileHeight)
                    }
                }
            }
        }
    }
}

/// The keyboard panel (the rail's keyboard button), at the screen's bottom: three pages under their tabs: the phone's
/// own keyboard (the tabs sit on it), the shortcuts, and the PC's keyboard on two pages a swipe apart (typing keys;
/// Esc, function, editing and arrow keys) with Ctrl, Shift, Alt and Win beside both.
struct KeyboardPanel: View {
    let wide: Bool
    let tab: KeyboardTab
    @ObservedObject var presses: PcKeyPresses
    let onTab: (KeyboardTab) -> Void
    let onClose: () -> Void
    let onCombine: (Bool) -> Void
    let onShortcut: (Shortcut) -> Void
    /// The screen's height: the keys take a part of it.
    let screenHeight: CGFloat

    var body: some View {
        let tabsHigh: CGFloat = wide ? 40 : 46
        let keysHigh = wide ? min(max(screenHeight * 0.52 - tabsHigh, 150), 230) : min(max(screenHeight * 0.4, 230), 320)
        VStack(spacing: 0) {
            tabs(high: tabsHigh)
            switch tab {
            case .input:
                EmptyView()
            case .shortcuts:
                ScrollView {
                    ShortcutGrid(columns: wide ? 6 : 3, tileHeight: wide ? 50 : 58, send: onShortcut).padding(8)
                }
                .frame(height: keysHigh)
                .accessibilityIdentifier("keyboard_shortcuts")
            case .pc:
                PcKeyboard(wide: wide, presses: presses, onCombine: onCombine).frame(height: keysHigh)
            }
        }
        .background(Q.night)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("keyboard_panel")
    }

    private func tabs(high: CGFloat) -> some View {
        HStack(spacing: 0) {
            ForEach(KeyboardTab.allCases, id: \.self) { each in
                let chosen = each == tab
                Button {
                    if !chosen { onTab(each) }
                } label: {
                    VStack(spacing: 4) {
                        Text(each.title)
                            .font(.system(size: 15, weight: chosen ? .bold : .regular))
                            .foregroundColor(chosen ? Q.gold : Q.nightText)
                            .lineLimit(1)
                            .minimumScaleFactor(0.7)
                        Rectangle().fill(chosen ? Q.gold : Q.night).frame(width: 28, height: 2)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PlainButtonStyle())
                .accessibilityAddTraits(chosen ? .isSelected : [])
                .accessibilityIdentifier("keyboard_tab_\(each.rawValue)")
            }
            Button(action: onClose) {
                Image(systemName: "xmark")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundColor(Q.nightText)
                    .frame(width: 36, height: 36)
                    .contentShape(Circle())
            }
            .buttonStyle(PlainButtonStyle())
            .accessibilityLabel(Text("Close the keyboard"))
            .accessibilityIdentifier("keyboard_close")
        }
        .padding(.horizontal, 8)
        .frame(height: high)
    }
}

/// The PC's keyboard: its two pages a swipe apart (or a tap on their dots), the combination switch and Ctrl, Shift,
/// Alt and Win on top of them upright, in a column beside them on the phone's side.
private struct PcKeyboard: View {
    let wide: Bool
    @ObservedObject var presses: PcKeyPresses
    let onCombine: (Bool) -> Void
    @State private var page = 0

    var body: some View {
        let gap: CGFloat = wide ? 4 : 5
        let font: CGFloat = wide ? 14 : 16
        Group {
            if wide {
                HStack(spacing: gap) {
                    VStack(spacing: gap) {
                        CombineSwitch(on: presses.combine, action: onCombine)
                        ForEach(PcKeyboardLayout.modifiers, id: \.code) { key in
                            ModifierKey(key: key, presses: presses, font: font)
                        }
                        Spacer().frame(height: 6)
                    }
                    .frame(width: 92)
                    pages(gap: gap, font: font)
                }
            } else {
                VStack(spacing: gap) {
                    HStack(spacing: gap) {
                        CombineSwitch(on: presses.combine, action: onCombine).frame(maxWidth: .infinity)
                            .layoutPriority(1)
                        ForEach(PcKeyboardLayout.modifiers, id: \.code) { key in
                            ModifierKey(key: key, presses: presses, font: font)
                        }
                    }
                    .frame(maxHeight: .infinity)
                    pages(gap: gap, font: font).frame(maxHeight: .infinity).layoutPriority(5)
                }
            }
        }
        .padding(6)
    }

    private func pages(gap: CGFloat, font: CGFloat) -> some View {
        VStack(spacing: gap) {
            VStack(spacing: gap) {
                ForEach(0..<PcKeyboardLayout.pages[page].count, id: \.self) { r in
                    // Each key its share of the row's width (Space and Enter one and a half).
                    GeometryReader { space in
                        let row = PcKeyboardLayout.pages[page][r]
                        let units = row.reduce(0) { $0 + $1.wide }
                        let unit = (space.size.width - gap * CGFloat(row.count - 1)) / max(units, 1)
                        HStack(spacing: gap) {
                            ForEach(row, id: \.self) { key in
                                KeyCap(key: key, presses: presses, font: font).frame(width: max(0, unit * key.wide))
                            }
                        }
                    }
                }
            }
            .accessibilityIdentifier("pc_pager")
            // A swipe across the keys turns the page (each key sends nothing when its finger moves off).
            .simultaneousGesture(DragGesture(minimumDistance: 30).onEnded { drag in
                let dx = drag.translation.width
                guard abs(dx) > 60, abs(dx) > abs(drag.translation.height) else { return }
                page = dx < 0 ? min(page + 1, PcKeyboardLayout.pages.count - 1) : max(page - 1, 0)
            })
            HStack(spacing: 6) {
                ForEach(0..<PcKeyboardLayout.pages.count, id: \.self) { i in
                    Capsule().fill(i == page ? Q.gold : Q.nightMuted).frame(width: i == page ? 16 : 6, height: 6)
                        .padding(.vertical, 4)
                        .contentShape(Rectangle())
                        .onTapGesture { page = i }
                }
            }
            .frame(height: 14)
            .accessibilityElement()
            .accessibilityLabel(Text("PC keyboard"))
            .accessibilityValue(Text("\(page + 1) / \(PcKeyboardLayout.pages.count)"))
            .accessibilityAdjustableAction { direction in
                page = direction == .increment ? min(page + 1, PcKeyboardLayout.pages.count - 1) : max(page - 1, 0)
            }
        }
    }
}

private struct CombineSwitch: View {
    let on: Bool
    let action: (Bool) -> Void

    var body: some View {
        Button {
            action(!on)
        } label: {
            HStack(spacing: 6) {
                Image(systemName: on ? "checkmark.square.fill" : "square")
                    .font(.system(size: 15))
                    .foregroundColor(on ? Q.gold : Q.nightMuted)
                Text("Combine")
                    .font(.system(size: 13))
                    .foregroundColor(on ? Q.gold : Q.nightText)
                    .lineLimit(1)
                    .minimumScaleFactor(0.7)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityIdentifier("pc_combine")
    }
}

/// Ctrl, Shift, Alt or Win: down while a finger holds it, or (combining) tapped to wait for the next key.
private struct ModifierKey: View {
    let key: PcKey
    @ObservedObject var presses: PcKeyPresses
    let font: CGFloat
    @GestureState private var held = false

    var body: some View {
        let down = presses.isDown(key.code)
        Text(key.label)
            .font(.system(size: font))
            .foregroundColor(down ? Q.night : Q.nightText)
            .lineLimit(1)
            .minimumScaleFactor(0.6)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(RoundedRectangle(cornerRadius: 7).fill(down ? Q.gold : Q.nightChip))
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0).updating($held) { _, state, _ in state = true })
            .onChange(of: held) { on in
                if on { presses.modifierDown(key.code) } else { presses.modifierUp(key.code) }
            }
            .accessibilityElement()
            .accessibilityLabel(Text(key.label))
            .accessibilityAddTraits(.isButton)
            .accessibilityAction {
                presses.modifierDown(key.code)
                presses.modifierUp(key.code)
            }
            .accessibilityIdentifier("pc_mod_\(key.label)")
    }
}

/// A key: tapped, it goes down and up when the finger lifts; a finger resting on it puts it down, then it repeats
/// until the finger lifts. A finger that moves off before that is a swipe to the other page: nothing is sent.
private struct KeyCap: View {
    let key: PcKey
    @ObservedObject var presses: PcKeyPresses
    let font: CGFloat
    /// The finger is on the key now (its gesture began, not yet ended or moved off).
    @State private var down = false

    var body: some View {
        if key.code < 0 {
            Color.clear.frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            Group {
                if key.upper.isEmpty {
                    Text(key.label).font(.system(size: font))
                } else {
                    VStack(spacing: 0) {
                        Text(key.upper).font(.system(size: font * 0.7)).foregroundColor(Q.nightMuted)
                        Text(key.label).font(.system(size: font))
                    }
                }
            }
            .foregroundColor(Q.nightText)
            .lineLimit(1)
            .minimumScaleFactor(0.6)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(RoundedRectangle(cornerRadius: 7)
                .fill(presses.touched.contains(key.code) ? Q.nightSelected : Q.nightChip))
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0)
                .onChanged { drag in
                    if !down && hypot(drag.translation.width, drag.translation.height) < 10 {
                        down = true
                        presses.fingerDown(key)
                    } else if down && hypot(drag.translation.width, drag.translation.height) > 10 {
                        // Moved off: a swipe, nothing sent (a key held already goes up).
                        down = false
                        presses.fingerUp(key, lifted: false)
                    }
                }
                .onEnded { drag in
                    if down { presses.fingerUp(key, lifted: hypot(drag.translation.width, drag.translation.height) <= 10) }
                    down = false
                })
            .accessibilityElement()
            .accessibilityLabel(Text(key.label))
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { presses.tap(key.code) }
            .accessibilityIdentifier("pc_key_\(key.label)")
        }
    }
}
