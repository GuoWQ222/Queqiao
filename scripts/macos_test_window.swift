// The test window of scripts/run_macos_e2e.sh (docs/MACOS.md): a window in the middle of the Mac's main screen with a
// text field filling it, so the viewer's click at the screen's middle lands in it and what is typed arrives there. It
// writes what it gets to the log named on its command line, one line each: "ready", "click <x> <y>",
// "wheel <dy> precise <true|false> phase <phase>", "magnify <amount> phase <phase>", "rotate <degrees> phase <phase>"
// (a trackpad's gestures; phases as NSEvent.Phase's raw values: 1 began, 4 changed, 8 ended, 16 cancelled),
// "key <virtual key code>", "text <everything typed so far>". Every mouse press, release and wheel turn the Mac sees
// is logged too, also those that go to another window ("mouse ... for another app"), with where the pointer was in
// both coordinate systems, and the first pointer moves: a click that misses the text view says where it went. A clock
// and three colour bars keep the picture changing and easy to recognise in the received picture.
// Build: swiftc -O -o test_window scripts/macos_test_window.swift
import AppKit

let logPath = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/tmp/queqiao_test_window.log"
FileManager.default.createFile(atPath: logPath, contents: nil)
let logFile = FileHandle(forWritingAtPath: logPath)

func log(_ line: String) {
    logFile?.seekToEndOfFile()
    logFile?.write((line.replacingOccurrences(of: "\n", with: "\\n") + "\n").data(using: .utf8)!)
}

final class TypedView: NSTextView {
    override func mouseDown(with event: NSEvent) {
        let point = NSEvent.mouseLocation
        log("click \(Int(point.x)) \(Int(point.y))")
        super.mouseDown(with: event)
    }

    override func scrollWheel(with event: NSEvent) {
        log("wheel \(event.scrollingDeltaY) precise \(event.hasPreciseScrollingDeltas) phase \(event.phase.rawValue)")
        super.scrollWheel(with: event)
    }

    override func magnify(with event: NSEvent) {
        log("magnify \(event.magnification) phase \(event.phase.rawValue)")
    }

    override func rotate(with event: NSEvent) {
        log("rotate \(event.rotation) phase \(event.phase.rawValue)")
    }

    override func keyDown(with event: NSEvent) {
        log("key \(event.keyCode)")
        super.keyDown(with: event)
    }

    override func didChangeText() {
        super.didChangeText()
        log("text \(string)")
    }

    // The first click of an inactive window counts as a click too.
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

/// A mouse event as a log line: its kind, where it happened in Quartz's coordinates (origin top left, as the injector
/// posts), where the pointer is now in Cocoa's (origin bottom left, as "ready" and "click" say), the click count, and
/// the window it went to.
func describe(_ event: NSEvent, _ whose: String) -> String {
    let cocoa = NSEvent.mouseLocation
    let quartz = event.cgEvent?.location ?? .zero
    let kind: String
    switch event.type {
    case .leftMouseDown: kind = "left down"
    case .leftMouseUp: kind = "left up"
    case .rightMouseDown: kind = "right down"
    case .rightMouseUp: kind = "right up"
    case .scrollWheel: kind = "wheel"
    case .mouseMoved: kind = "move"
    default: kind = "event \(event.type.rawValue)"
    }
    var line = "mouse \(kind) for \(whose) at \(Int(quartz.x)) \(Int(quartz.y)) from the top left (pointer now \(Int(cocoa.x)) \(Int(cocoa.y)) from the bottom left)"
    if [.leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp].contains(event.type) {
        line += " clicks \(event.clickCount)"
    }
    if let window = event.window {
        line += " window \"\(window.title)\""
    }
    return line
}

final class Delegate: NSObject, NSApplicationDelegate {
    var window: NSWindow!
    var clock: NSTextField!
    /// Pointer moves logged so far (only the first few: the session sends one).
    var movesLogged = 0

    func logged(_ event: NSEvent, _ whose: String) {
        if event.type == .mouseMoved {
            movesLogged += 1
            if movesLogged > 5 { return }
        }
        log(describe(event, whose))
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let screen = NSScreen.main?.frame ?? NSRect(x: 0, y: 0, width: 1280, height: 800)
        let size = NSSize(width: screen.width * 0.6, height: screen.height * 0.6)
        let frame = NSRect(x: screen.midX - size.width / 2, y: screen.midY - size.height / 2,
                           width: size.width, height: size.height)
        window = NSWindow(contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.title = "Queqiao test window"
        window.level = .floating
        let content = NSView(frame: NSRect(origin: .zero, size: size))
        // Red, green and blue bars along the top.
        for (index, colour) in [NSColor.systemRed, NSColor.systemGreen, NSColor.systemBlue].enumerated() {
            let bar = NSView(frame: NSRect(x: CGFloat(index) * size.width / 3, y: size.height - 60,
                                           width: size.width / 3, height: 60))
            bar.wantsLayer = true
            bar.layer?.backgroundColor = colour.cgColor
            content.addSubview(bar)
        }
        clock = NSTextField(labelWithString: "")
        clock.font = NSFont.monospacedDigitSystemFont(ofSize: 32, weight: .bold)
        clock.frame = NSRect(x: 20, y: size.height - 110, width: size.width - 40, height: 44)
        content.addSubview(clock)
        let text = TypedView(frame: NSRect(x: 0, y: 0, width: size.width, height: size.height - 120))
        text.font = NSFont.systemFont(ofSize: 28)
        text.isRichText = false
        content.addSubview(text)
        window.contentView = content
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(text)
        NSApp.activate(ignoringOtherApps: true)
        Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
            let formatter = DateFormatter()
            formatter.dateFormat = "HH:mm:ss.S"
            self?.clock.stringValue = "Queqiao macOS e2e  " + formatter.string(from: Date())
        }
        let watched: NSEvent.EventTypeMask = [
            .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp, .scrollWheel, .mouseMoved,
        ]
        window.acceptsMouseMovedEvents = true
        NSEvent.addLocalMonitorForEvents(matching: watched) { [weak self] event in
            self?.logged(event, "this app")
            return event
        }
        NSEvent.addGlobalMonitorForEvents(matching: watched) { [weak self] event in
            self?.logged(event, "another app")
        }
        log("ready \(Int(frame.midX)) \(Int(frame.midY))")
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let delegate = Delegate()
app.delegate = delegate
app.run()
