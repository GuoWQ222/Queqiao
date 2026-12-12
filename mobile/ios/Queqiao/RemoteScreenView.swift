import AVFoundation
import AVKit
import Combine
import UIKit

/// The view the picture is shown in: its layer decodes and shows the frames.
final class PictureView: UIView {
    override class var layerClass: AnyClass { AVSampleBufferDisplayLayer.self }
    var displayLayer: AVSampleBufferDisplayLayer { layer as! AVSampleBufferDisplayLayer }
}

/// UIKit forwards this view's key presses to its superview. Only the superview implements UITextInput.
private final class HardwareKeyResponder: UIView {
    override var canBecomeFirstResponder: Bool { true }
    var onResign: (() -> Void)?

    @discardableResult
    override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        if resigned { onResign?() }
        return resigned
    }
}

/// The remote screen: the picture fitted into the view (zoomed with two fingers, moved with two, or in touch mode with
/// one while zoomed in), and the touches and typing turned into the PC's mouse and keys. Two ways to use the mouse:
/// touch (a finger is the pointer: tap to click where it lands) and mouse (the screen is a touchpad moving a pointer
/// drawn here). In touch mode with tablet touch on (`tabletTouch`, a PC that takes touch), every finger goes to the
/// PC as a finger on a touch screen instead.
final class RemoteScreenView: UIView, UIKeyInput, UIPointerInteractionDelegate {
    enum Mode { case touch, mouse }

    var mode: Mode = .touch {
        didSet { showPointer() }
    }

    /// Tablet touch mode (touch mode, a PC that takes touch): every finger on the picture goes to the PC as a finger
    /// on a touch screen (`Engine.touch`), so its programs get taps, pinches and swipes of their own; nothing is
    /// zoomed here then.
    var tabletTouch = false {
        didSet { if oldValue && !tabletTouch { liftTouches() } }
    }

    /// The virtual mouse is out (touch mode): the PC's pointer is drawn here, as its small touchpad moves it.
    var virtualMouse = false {
        didSet { showPointer() }
    }

    /// Movement instead of positions while the PC hides its pointer (the game mouse; on by default).
    var gameMouse = true

    /// Mouse counts per point of finger movement, times this, while moves go as movement (0.5 to 2.5).
    var sensitivity: CGFloat = 1

    /// How much of the view's bottom the keyboard panel covers (points): the picture may move up as far, and as the
    /// cover grows the place last pointed at moves above it.
    var coveredBottom: CGFloat = 0 {
        didSet {
            guard coveredBottom != oldValue else { return }
            if coveredBottom > oldValue { bringIntoSight() }
            setNeedsLayout()
        }
    }

    /// While moves go as movement: the PC hides its pointer (a game, a video) and the game mouse is on.
    private var relative: Bool { !engine.pointerVisible && gameMouse }

    private let engine = Engine.shared
    private let picture = PictureView()
    private let pointer = UIImageView()
    private var decoder: VideoDecoder?
    /// The PC's pointer shape and whether it shows one (the engine's), followed while the view is there.
    private var shape = RemotePointer()
    private var watching = Set<AnyCancellable>()
    private var pictureSize = CGSize(width: 16, height: 9)
    private var zoom: CGFloat = 1
    private var pan = CGPoint.zero
    private var pointerAt = CGPoint(x: 0.5, y: 0.5)
    /// The decoder told the picture's size (`pictureSize` is 16:9 until then).
    private var sized = false
    /// A zoom to put back (`restoreZoom`) once the picture's size is known: the zoom and the centre's point.
    private var pendingZoom: (CGFloat, CGPoint)?
    /// The zoom and the picture's offset as a touch gesture began: changed by it, `onZoomed` is told at its end.
    private var gestureFrom: (CGFloat, CGPoint) = (1, .zero)
    /// A finger's gesture changed the zoom or moved the zoomed picture: the zoom (1 = fitted) and the picture's point
    /// at the view's centre (0..1 each way), kept for the next session with this PC.
    var onZoomed: (CGFloat, CGPoint) -> Void = { _, _ in }

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        isMultipleTouchEnabled = true
        picture.displayLayer.videoGravity = .resize
        // The picture takes no touches: they land on this view, which takes every finger. The picture's own view
        // (multiple touch off, as a view is by default) took the first finger and dropped the second, so a pinch on
        // the picture did nothing (a user's report, 2026-12-06; one finger worked through the responder chain).
        picture.isUserInteractionEnabled = false
        addSubview(picture)
        pointer.image = RemoteScreenView.arrow()
        pointer.isHidden = true
        pointer.isUserInteractionEnabled = false
        addSubview(pointer)
        composingLabel.isHidden = true
        addSubview(composingLabel)
        addSubview(hardwareKeys)
        hardwareKeys.onResign = { [weak self] in self?.releaseHardwareKeys() }
        installPointerRecognizers()
        NotificationCenter.default.addObserver(self, selector: #selector(keyWindowChanged(_:)),
                                              name: UIWindow.didBecomeKeyNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(keyWindowChanged(_:)),
                                              name: UIWindow.didResignKeyNotification, object: nil)
        engine.$pointer.receive(on: DispatchQueue.main).sink { [weak self] shape in
            self?.shape = shape
            self?.pointer.image = shape.image ?? RemoteScreenView.arrow()
            self?.placePointer()
        }.store(in: &watching)
        engine.$pointerVisible.receive(on: DispatchQueue.main).sink { [weak self] _ in
            DispatchQueue.main.async { self?.showPointer() }
        }.store(in: &watching)
        accessibilityIdentifier = "picture"
        isAccessibilityElement = true
        decoder = VideoDecoder(layer: picture.displayLayer) { [weak self] size in
            guard let self, size.width > 0, size.height > 0 else { return }
            // A zoomed picture of another size (another screen of the PC) keeps the same point in the middle.
            let keep = self.sized && self.zoom > 1 ? self.centre() : nil
            self.pictureSize = size
            self.sized = true
            if let keep { self.zoomAt(self.zoom, keep) }
            self.setNeedsLayout()
        }
        makeSmallWindow()
    }

    required init?(coder: NSCoder) { fatalError("not from a storyboard") }

    // MARK: The small window

    /// The picture in a small window over other apps (iOS's picture in picture; the Android app's small window), from
    /// the layer the decoder feeds: live, so with no time line and no skipping. It goes on showing while the app is
    /// away; its button brings the session back.
    private var smallWindow: AVPictureInPictureController?
    // Only an explicit tap can request Home. Automatic PiP starts as the user
    // leaves for another app and must never redirect them away from that app.
    private var manualStart = false
    var onSmallWindowFailure: () -> Void = {}

    /// The small window opens by itself when the app leaves the screen (the More page's switch, while the picture
    /// shows).
    var smallWindowAuto = false {
        didSet { smallWindow?.canStartPictureInPictureAutomaticallyFromInline = smallWindowAuto }
    }

    /// The small window shows (from its opening to its closing).
    private(set) var smallWindowShown = false

    /// Told when the small window opens (true) or closes.
    var onSmallWindow: (Bool) -> Void = { _ in }

    private func makeSmallWindow() {
        guard smallWindow == nil, AVPictureInPictureController.isPictureInPictureSupported() else { return }
        let source = AVPictureInPictureController.ContentSource(sampleBufferDisplayLayer: picture.displayLayer,
                                                               playbackDelegate: self)
        let controller = AVPictureInPictureController(contentSource: source)
        controller.delegate = self
        controller.requiresLinearPlayback = true
        controller.canStartPictureInPictureAutomaticallyFromInline = smallWindowAuto
        smallWindow = controller
    }

    /// The phone has small windows (iPhones do; the Simulator does not).
    static var smallWindowSupported: Bool { AVPictureInPictureController.isPictureInPictureSupported() }

    /// The small window now; false where the phone has none, or before the picture is ready for one.
    @discardableResult
    func startSmallWindow() -> Bool {
        makeSmallWindow()
        if manualStart || smallWindowShown { return true }
        guard let window = smallWindow, window.isPictureInPicturePossible else { return false }
        manualStart = true
        window.startPictureInPicture()
        return true
    }

    func restoreFullScreen() {
        manualStart = false
        smallWindow?.stopPictureInPicture()
    }

    deinit { decoder?.stop() }

    func stop() {
        configureInput(active: false, keyboardPanel: false)
        restoreFullScreen()
        decoder?.stop()
    }

    // MARK: Placing the picture

    private func fitted() -> CGRect {
        let scale = min(bounds.width / pictureSize.width, bounds.height / pictureSize.height)
        let w = pictureSize.width * scale
        let h = pictureSize.height * scale
        return CGRect(x: (bounds.width - w) / 2, y: (bounds.height - h) / 2, width: w, height: h)
    }

    private func shown() -> CGRect {
        let f = fitted()
        let w = f.width * zoom
        let h = f.height * zoom
        return CGRect(x: f.minX - (w - f.width) / 2 + pan.x, y: f.minY - (h - f.height) / 2 + pan.y, width: w, height: h)
    }

    /// The picture kept in view: moved at most until its edges meet the view's; up further by what the keyboard
    /// panel covers of its bottom (`coveredBottom`), so that part can be brought above it.
    private func clampPan() {
        let f = fitted()
        let h = f.height * zoom
        let limitX = max(0, (f.width * zoom - bounds.width) / 2)
        let limitY = max(0, (h - bounds.height) / 2)
        // The picture's bottom with it moved up as far as without a cover, and what of it the cover hides then.
        let bottom = f.midY + h / 2 - limitY
        let hidden = max(0, bottom - (bounds.height - coveredBottom))
        pan.x = min(max(pan.x, -limitX), limitX)
        pan.y = min(max(pan.y, -limitY - hidden), limitY)
    }

    /// The place last pointed at (`sentY`) moved above the keyboard panel's cover, as far as the picture may move.
    private func bringIntoSight() {
        let s = shown()
        let y = s.minY + sentY * s.height
        let limit = bounds.height - coveredBottom - 48
        if y > limit {
            pan.y -= y - limit
            clampPan()
        }
    }

    /// The point of the picture at the view's centre, 0..1 each way: with `zoom`, where the picture is, in a form that
    /// holds for another view or picture size (the zoom kept for the next session with that PC; a new picture size).
    private func centre() -> CGPoint {
        let s = shown()
        guard s.width > 0, s.height > 0 else { return CGPoint(x: 0.5, y: 0.5) }
        return CGPoint(x: min(max((bounds.width / 2 - s.minX) / s.width, 0), 1),
                       y: min(max((bounds.height / 2 - s.minY) / s.height, 0), 1))
    }

    /// Zoomed to `to` (1...5) with the picture's point `at` (0..1) at the view's centre, then kept in view.
    private func zoomAt(_ to: CGFloat, _ at: CGPoint) {
        zoom = min(max(to, 1), 5)
        let f = fitted()
        // Centred, the picture's middle is at the view's: moving it by (0.5 - c) of its size brings c there.
        pan = CGPoint(x: f.width * zoom * (0.5 - min(max(at.x, 0), 1)),
                      y: f.height * zoom * (0.5 - min(max(at.y, 0), 1)))
        clampPan()
    }

    /// The zoom kept from the last session with this PC: `zoom` (1 = fitted) with the picture's point `at` (0..1) at
    /// the view's centre, as soon as the picture's size is known.
    func restoreZoom(_ zoom: CGFloat, _ at: CGPoint) {
        pendingZoom = (zoom, at)
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        placeComposing()
        if sized, bounds.width > 0, bounds.height > 0, let pending = pendingZoom {
            pendingZoom = nil
            zoomAt(pending.0, pending.1)
        }
        clampPan()
        let frame = shown()
        if picture.frame != frame {
            picture.frame = frame
            picturePointer.invalidate()
        }
        showPointer()
        placePointer()
        // The zoom, as VoiceOver says it and the UI test reads it (UITests/PinchTest.swift).
        accessibilityValue = "\(Int((zoom * 100).rounded()))%"
    }

    /// The pointer drawn at its place: the PC's own shape (a PC pixel `pointerScale` points, its hot spot at the
    /// place), or an arrow of our own until the PC sends one.
    private func placePointer() {
        let s = shown()
        let at = CGPoint(x: s.minX + pointerAt.x * s.width, y: s.minY + pointerAt.y * s.height)
        if let image = shape.image {
            let k = RemoteScreenView.pointerScale
            pointer.frame = CGRect(x: at.x - shape.hotX * k, y: at.y - shape.hotY * k,
                                   width: image.size.width * k, height: image.size.height * k)
        } else {
            pointer.frame = CGRect(x: at.x - 1, y: at.y - 1, width: 14, height: 22)
        }
    }

    /// Use the same remote bitmap and hot spot for a physical mouse as for the virtual mouse.
    private func showPointer() {
        let overPicture = lastPointer.map { pointerRegion.contains($0) } == true
        pointer.isHidden = !engine.pointerVisible || !(overPicture || mode == .mouse || virtualMouse)
    }

    /// The PC's pointer to `r` (0..1 on its screen), drawn there too.
    private func moveTo(_ r: CGPoint) {
        pointerAt = r
        sentY = r.y
        engine.move(r.x, r.y)
        placePointer()
    }

    /// The height last pointed at (0..1 on the PC's screen): kept above the keyboard panel.
    private var sentY: CGFloat = 0.5

    /// Relative movement in mouse counts, the fractions kept for the next move.
    private var deltaRest = CGPoint.zero

    private func delta(_ dx: CGFloat, _ dy: CGFloat) {
        guard !engine.viewOnly else { return }
        deltaRest.x += dx
        deltaRest.y += dy
        let x = Int(deltaRest.x)
        let y = Int(deltaRest.y)
        if x != 0 || y != 0 {
            deltaRest.x -= CGFloat(x)
            deltaRest.y -= CGFloat(y)
            engine.delta(x, y)
        }
    }

    /// A touchpad's finger moved by `dx`, `dy` points over `ms` milliseconds (the virtual mouse's pad): the PC's
    /// pointer moves as in mouse mode (faster for a faster finger; as movement while the PC hides its pointer).
    func nudgePointer(_ dx: CGFloat, _ dy: CGFloat, ms: Double) {
        guard !engine.viewOnly else { return }
        if relative {
            delta(dx * RemoteScreenView.countsPerPoint * sensitivity, dy * RemoteScreenView.countsPerPoint * sensitivity)
            return
        }
        let s = shown()
        guard s.width > 0, s.height > 0 else { return }
        let gain = RemoteScreenView.touchpadGain(hypot(dx, dy) / CGFloat(max(1, ms)))
        moveTo(CGPoint(x: min(max(pointerAt.x + dx / s.width * gain, 0), 1),
                       y: min(max(pointerAt.y + dy / s.height * gain, 0), 1)))
        followPointer()
    }

    /// Keeps the pointer in view while zoomed in or partly covered (mouse mode, the virtual mouse).
    private func followPointer() {
        let s = shown()
        let at = CGPoint(x: s.minX + pointerAt.x * s.width, y: s.minY + pointerAt.y * s.height)
        let margin: CGFloat = 40
        let bottom = bounds.height - coveredBottom - margin
        var moved = false
        if at.x < margin { pan.x += margin - at.x; moved = true }
        if at.x > bounds.width - margin { pan.x -= at.x - (bounds.width - margin); moved = true }
        if at.y < margin { pan.y += margin - at.y; moved = true }
        if at.y > bottom { pan.y -= at.y - bottom; moved = true }
        if moved {
            clampPan()
            setNeedsLayout()
        }
    }

    /// Mouse counts per point of finger movement at sensitivity 1, while moves go as movement.
    static let countsPerPoint: CGFloat = 3
    /// A PC pointer's pixel drawn this many points (a 32-pixel pointer about 19 points).
    static let pointerScale: CGFloat = 0.6

    /// The touchpad's gain for a finger moving `speed` points per millisecond: 1.2 slow, up to 3.2 for a fling.
    static func touchpadGain(_ speed: CGFloat) -> CGFloat { 1.2 + min(2, speed * 1.6) }

    private func toRemote(_ p: CGPoint) -> CGPoint {
        let s = shown()
        return CGPoint(x: min(max((p.x - s.minX) / s.width, 0), 1), y: min(max((p.y - s.minY) / s.height, 0), 1))
    }

    // MARK: External pointing devices

    private var hardware = HardwareInput()
    private var lastPointer: CGPoint? {
        didSet {
            // Claim the system cursor only once there is a physical mouse position to draw at.
            if (oldValue == nil) != (lastPointer == nil) {
                picturePointer.isEnabled = lastPointer != nil
            }
        }
    }
    private lazy var picturePointer = UIPointerInteraction(delegate: self)
    private var pointerRegion: CGRect { bounds.intersection(picture.frame) }

    func pointerInteraction(_ interaction: UIPointerInteraction, regionFor request: UIPointerRegionRequest,
                            defaultRegion: UIPointerRegion) -> UIPointerRegion? {
        let rect = pointerRegion
        guard interaction.isEnabled, rect.contains(request.location) else { return nil }
        return UIPointerRegion(rect: rect, identifier: "remote-picture")
    }

    func pointerInteraction(_ interaction: UIPointerInteraction, styleFor region: UIPointerRegion) -> UIPointerStyle? {
        .hidden()
    }

    private func installPointerRecognizers() {
        picturePointer.isEnabled = false
        addInteraction(picturePointer)
        let pointerType = NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(pointerHovered(_:)))
        hover.allowedTouchTypes = [pointerType]
        addGestureRecognizer(hover)
        for kind: UIScrollTypeMask in [.discrete, .continuous] {
            let scroll = UIPanGestureRecognizer(target: self, action: #selector(pointerScrolled(_:)))
            scroll.allowedScrollTypesMask = kind
            // Accept wheel and trackpad scrolling while clicks and drags stay with touchesBegan/Moved/Ended.
            scroll.allowedTouchTypes = []
            addGestureRecognizer(scroll)
        }
    }

    private func pointerMoved(to point: CGPoint) {
        guard inputActive, window?.isKeyWindow == true, !engine.viewOnly, !bounds.isEmpty else { return }
        let previous = lastPointer
        lastPointer = point
        if relative {
            if let previous {
                delta((point.x - previous.x) * Self.countsPerPoint * sensitivity,
                      (point.y - previous.y) * Self.countsPerPoint * sensitivity)
            }
        } else {
            moveTo(toRemote(point))
        }
        showPointer()
    }

    @objc private func pointerHovered(_ gesture: UIHoverGestureRecognizer) {
        switch gesture.state {
        case .began, .changed: pointerMoved(to: gesture.location(in: self))
        default:
            lastPointer = nil
            showPointer()
        }
    }

    @objc private func pointerScrolled(_ gesture: UIPanGestureRecognizer) {
        guard inputActive, window?.isKeyWindow == true, !engine.viewOnly,
              [.began, .changed, .ended].contains(gesture.state) else { return }
        if gesture.state == .began { pointerMoved(to: gesture.location(in: self)) }
        let distance = gesture.translation(in: self)
        gesture.setTranslation(.zero, in: self)
        hardware.scroll(distance, discrete: gesture.allowedScrollTypesMask == .discrete, send: engine.wheel)
    }

    /// Consume mouse touches before the finger gesture and tablet touch paths see them.
    private func fingerTouches(_ touches: Set<UITouch>, _ event: UIEvent?) -> Set<UITouch> {
        let fingers = touches.filter { $0.type != .indirectPointer }
        guard fingers.count != touches.count, let event, inputActive, window?.isKeyWindow == true,
              !engine.viewOnly, let pointer = touches.first(where: { $0.type == .indirectPointer }) else { return fingers }
        if pointer.phase != .cancelled { pointerMoved(to: pointer.location(in: self)) }
        switch pointer.phase {
        case .began:
            focusKeyboard()
            hardware.buttons(event.buttonMask.rawValue, down: true, send: engine.button)
        case .ended: hardware.buttons(event.buttonMask.rawValue, down: false, send: engine.button)
        case .cancelled: hardware.buttons(0, down: false, send: engine.button)
        default: break
        }
        return fingers
    }

    // MARK: Touches

    private var downTime = Date()
    private var downAt = CGPoint.zero
    private var last = CGPoint.zero
    private var fingers = 0
    private var mostFingers = 0
    private var moved = false
    private var leftDown = false
    private var lastTap = Date.distantPast
    /// When the finger last moved (its touch's timestamp): the touchpad's speed.
    private var lastTime: TimeInterval = 0
    private var pinchStart: CGFloat = 1
    private var zoomStart: CGFloat = 1
    private var twoStart = CGPoint.zero
    private var panStart = CGPoint.zero
    private var wheelRest: CGFloat = 0
    private var longPress: DispatchWorkItem?
    private let slop: CGFloat = 10

    /// The gesture is touch mode's in a zoomed-in picture (`pansPicture` when the finger came down, or when a pinch
    /// left one finger; a user's report, 2026-12-05: the zoomed picture moved only with two fingers): a finger's move
    /// moves the picture, as the phone's own photos do, and nothing goes to the PC; a tap still clicks where it lands.
    /// A hold makes the finger the PC's (`held`): lifted, a right click; moved, a drag with the left button from where
    /// it came down. At the whole picture a finger's move stays a drag, as before; so does a mouse's (an iPad's).
    private var zoomedTouch = false

    /// The hold came in a zoomed picture (`zoomedTouch`): a move now drags on the PC, a lift right-clicks.
    private var held = false

    /// A finger's move would move the picture (`zoomedTouch`): touch mode, zoomed in, a finger (not a mouse).
    private func pansPicture(_ touch: UITouch) -> Bool {
        mode == .touch && !relative && zoom > 1 && touch.type != .indirectPointer
    }

    /// The fingers on the picture now. The event lists every finger on the screen: one on the rail's tab or a button
    /// over the picture is none of them, so it never counts as a second finger here (a scroll or a zoom on the PC).
    private func active(_ event: UIEvent?) -> [UITouch] {
        (event?.allTouches ?? []).filter {
            $0.type != .indirectPointer && $0.phase != .ended && $0.phase != .cancelled
                && $0.view?.isDescendant(of: self) == true
        }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        let touches = fingerTouches(touches, event)
        guard !touches.isEmpty else { return }
        if tabletTouch && mode == .touch {
            focusKeyboard()
            fingersOnPc(event)
            return
        }
        let now = active(event)
        if fingers == 0, let touch = touches.first {
            focusKeyboard()
            gestureFrom = (zoom, pan)
            let p = touch.location(in: self)
            downTime = Date()
            downAt = p
            last = p
            lastTime = touch.timestamp
            moved = false
            mostFingers = 1
            zoomedTouch = pansPicture(touch)
            held = false
            if mode == .mouse && Date().timeIntervalSince(lastTap) < 0.3 {
                // Double tap and hold: drag (as a touchpad).
                press(true)
            } else {
                let work = DispatchWorkItem { [weak self] in self?.onLongPress() }
                longPress = work
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: work)
            }
            // Touch mode: the pointer to the finger (not while the PC hides it: a game's view would jump; nor in a
            // zoomed picture, where the finger may only move the picture: the pointer goes there on a tap or a hold).
            if mode == .touch && !zoomedTouch && !relative {
                moveTo(toRemote(p))
            }
        }
        fingers = now.count
        mostFingers = max(mostFingers, fingers)
        if fingers >= 2 {
            longPress?.cancel()
            if leftDown && mode == .touch { press(false) }
            // A second finger ends a hold's drag: it is a pinch or a two-finger move now.
            held = false
            let a = now[0].location(in: self)
            let b = now[1].location(in: self)
            pinchStart = hypot(a.x - b.x, a.y - b.y)
            zoomStart = zoom
            twoStart = CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2)
            panStart = pan
            last = twoStart
            wheelRest = 0
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard !fingerTouches(touches, event).isEmpty else { return }
        if tabletTouch && mode == .touch {
            fingersOnPc(event)
            return
        }
        let now = active(event)
        if now.count >= 2 {
            twoFingers(now[0].location(in: self), now[1].location(in: self))
            return
        }
        guard fingers == 1, let touch = now.first else { return }
        let p = touch.location(in: self)
        if zoomedTouch && !held {
            // The zoomed picture follows the finger from where it came down (in view only too: nothing goes to the PC).
            if !moved && hypot(p.x - downAt.x, p.y - downAt.y) > slop {
                moved = true
                longPress?.cancel()
                last = downAt
            }
            if moved {
                pan.x += p.x - last.x
                pan.y += p.y - last.y
                setNeedsLayout()
            }
            last = p
            return
        }
        // View only: one finger does nothing else (the drawn pointer stays where the PC's is); two still zoom and
        // move.
        guard !engine.viewOnly else { return }
        if !moved && hypot(p.x - downAt.x, p.y - downAt.y) > slop {
            moved = true
            longPress?.cancel()
            if zoomedTouch {
                // After the hold: the left button down where the finger came down, then the drag.
                moveTo(toRemote(downAt))
                press(true)
            } else if mode == .touch && !leftDown && !relative {
                // Touch mode drags with the button down; while the PC hides its pointer a drag only moves (looks).
                press(true)
            }
        }
        if moved {
            if relative {
                delta((p.x - last.x) * RemoteScreenView.countsPerPoint * sensitivity,
                      (p.y - last.y) * RemoteScreenView.countsPerPoint * sensitivity)
            } else if mode == .touch {
                moveTo(toRemote(p))
            } else {
                // Touchpad: the pointer moves by the finger's movement, faster for faster fingers (points per
                // millisecond, so the same at 60 and 120 Hz).
                let s = shown()
                let ms = max(1, (touch.timestamp - lastTime) * 1000)
                let gain = RemoteScreenView.touchpadGain(hypot(p.x - last.x, p.y - last.y) / CGFloat(ms))
                moveTo(CGPoint(x: min(max(pointerAt.x + (p.x - last.x) / s.width * gain, 0), 1),
                               y: min(max(pointerAt.y + (p.y - last.y) / s.height * gain, 0), 1)))
                followPointer()
            }
        }
        last = p
        lastTime = touch.timestamp
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        let touches = fingerTouches(touches, event)
        guard !touches.isEmpty else { return }
        if tabletTouch && mode == .touch {
            fingersOnPc(event)
            return
        }
        let still = active(event)
        let remaining = still.count
        if remaining == 1 && fingers >= 2, let stays = still.first {
            // One finger left: its moves go on from where it is, not from the two fingers' middle (the pointer jumped
            // by that in mouse mode). In a picture zoomed in by now, it moves the picture.
            let p = stays.location(in: self)
            last = p
            downAt = p
            zoomedTouch = pansPicture(stays)
        }
        fingers = remaining
        guard remaining == 0 else { return }
        longPress?.cancel()
        let quick = Date().timeIntervalSince(downTime) < 0.25
        if mostFingers == 2 && quick && !moved {
            click("right")
        } else if mostFingers == 1 {
            if leftDown {
                press(false)
            } else if !moved {
                if mode == .touch && !relative, let touch = touches.first {
                    moveTo(toRemote(touch.location(in: self)))
                }
                if held {
                    // A hold in a zoomed picture, lifted where it was: a right click there.
                    click("right")
                } else {
                    click("left")
                    lastTap = Date()
                }
            }
        }
        if leftDown { press(false) }
        held = false
        clampPan()
        if zoom != gestureFrom.0 || pan != gestureFrom.1 {
            onZoomed(zoom, centre())
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        let touches = fingerTouches(touches, event)
        guard !touches.isEmpty else { return }
        if tabletTouch && mode == .touch {
            liftTouches()
            return
        }
        touchesEnded(touches, with: event)
    }

    // MARK: Tablet touch

    /// Each finger's number for the PC (the lowest free one when it came down), while it is on the screen.
    private var touchIds: [ObjectIdentifier: Int] = [:]
    /// The fingers as last sent (number, x, y; 0..1 on the PC's screen).
    private var touchesSent: [(Int, CGFloat, CGFloat)] = []
    private var touchAgain: DispatchWorkItem?

    /// Each finger on the picture as a finger on the PC's screen: the list of all of them after each change (a finger
    /// lifted is left out of it). A finger off the picture (on the bars beside it) is not the PC's.
    private func fingersOnPc(_ event: UIEvent?) {
        let s = shown()
        let on = active(event)
        let keys = Set(on.map { ObjectIdentifier($0) })
        touchIds = touchIds.filter { keys.contains($0.key) }
        var now: [(Int, CGFloat, CGFloat)] = []
        for touch in on {
            let key = ObjectIdentifier(touch)
            let id = touchIds[key] ?? (0...).first { n in !touchIds.values.contains(n) }!
            touchIds[key] = id
            guard s.width > 0, s.height > 0 else { continue }
            let p = touch.location(in: self)
            let x = (p.x - s.minX) / s.width
            let y = (p.y - s.minY) / s.height
            if (0...1).contains(x) && (0...1).contains(y) { now.append((id, x, y)) }
        }
        now.sort { $0.0 < $1.0 }
        if now.isEmpty && touchesSent.isEmpty { return }
        if now.count == touchesSent.count
            && zip(now, touchesSent).allSatisfy({ $0.0 == $1.0 && $0.1 == $1.1 && $0.2 == $1.2 }) { return }
        sendTouches(now)
    }

    /// The fingers to the PC, and again every `touchAgainMs` while they rest (Windows lets go of still ones).
    private func sendTouches(_ now: [(Int, CGFloat, CGFloat)], cancel: Bool = false) {
        touchesSent = now
        touchAgain?.cancel()
        engine.touch(now, cancel: cancel)
        guard !now.isEmpty else { return }
        let again = DispatchWorkItem { [weak self] in
            guard let self, !self.touchesSent.isEmpty else { return }
            self.sendTouches(self.touchesSent)
        }
        touchAgain = again
        DispatchQueue.main.asyncAfter(deadline: .now() + RemoteScreenView.touchAgainMs / 1000, execute: again)
    }

    /// Every finger taken off the PC's screen without effect (the gesture went to the phone, the mode changed).
    private func liftTouches() {
        touchIds = [:]
        if !touchesSent.isEmpty { sendTouches([], cancel: true) }
    }

    /// Resting fingers sent again this often (the protocol's TOUCH_AGAIN_MS).
    private static let touchAgainMs = 100.0

    /// Two fingers: pinch zooms, moving together scrolls (or moves the zoomed picture).
    private func twoFingers(_ a: CGPoint, _ b: CGPoint) {
        let centre = CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2)
        let ratio = hypot(a.x - b.x, a.y - b.y) / max(1, pinchStart)
        if abs(ratio - 1) > 0.08 || zoom != zoomStart || zoom > 1 {
            moved = true
            zoom = min(max(zoomStart * ratio, 1), 5)
            pan = CGPoint(x: panStart.x + centre.x - twoStart.x, y: panStart.y + centre.y - twoStart.y)
            setNeedsLayout()
        } else {
            if abs(centre.y - twoStart.y) > slop { moved = true }
            if moved {
                // About one notch per 40 points, the way the fingers go (as the phone's own lists scroll).
                wheelRest += (centre.y - last.y) / 40 * 120
                let notches = Int(wheelRest)
                if notches != 0 {
                    engine.wheel(notches)
                    wheelRest -= CGFloat(notches)
                }
            }
        }
        last = centre
    }

    private func onLongPress() {
        guard !moved, fingers == 1, !engine.viewOnly else { return }
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        if zoomedTouch {
            // Zoomed in: the finger is the PC's from now on; what it does next says which button (`held`).
            held = true
            return
        }
        moved = true
        if mode == .touch && !relative {
            click("right")
        } else {
            // The left button down, a drag with the finger (while the PC hides its pointer, in touch mode too).
            press(true)
        }
    }

    private func press(_ down: Bool) {
        leftDown = down
        engine.button("left", down: down)
    }

    private func click(_ button: String) {
        engine.button(button, down: true)
        engine.button(button, down: false)
    }

    // MARK: Typing

    private let hardwareKeys = HardwareKeyResponder()
    private var inputActive = false
    private var keyboardShown = false

    func configureInput(active: Bool, keyboardPanel: Bool) {
        guard inputActive != active || keyboardShown != keyboardPanel else { return }
        inputActive = active
        keyboardShown = keyboardPanel
        focusKeyboard()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        focusKeyboard()
    }

    @objc private func keyWindowChanged(_ notification: Notification) {
        guard let changed = notification.object as? UIWindow, changed === window else { return }
        focusKeyboard()
    }

    private func focusKeyboard() {
        guard inputActive && window?.isKeyWindow == true else {
            hardware.release(key: engine.key, button: engine.button)
            lastPointer = nil
            showPointer()
            if isFirstResponder { resignFirstResponder() }
            if hardwareKeys.isFirstResponder { hardwareKeys.resignFirstResponder() }
            return
        }
        let target: UIView = keyboardShown ? self : hardwareKeys
        if !target.isFirstResponder { target.becomeFirstResponder() }
    }

    private func releaseHardwareKeys() {
        hardware.releaseKeys(send: engine.key)
    }

    // UIKit can look for another text responder when an overlay opens or the
    // phone rotates. Only the keyboard panel's Input page requests this IME.
    override var canBecomeFirstResponder: Bool {
        inputActive && keyboardShown && window?.isKeyWindow == true
    }

    /// The keyboard put away mid-composition: what it composed is kept as it stands, typed on the PC (as the Android
    /// app's).
    @discardableResult
    override func resignFirstResponder() -> Bool {
        releaseHardwareKeys()
        if !composing.isEmpty {
            let text = composed
            inputDelegate?.textWillChange(self)
            setComposing("", selection: NSRange(location: 0, length: 0))
            inputDelegate?.textDidChange(self)
            type(text)
        }
        return super.resignFirstResponder()
    }

    // The phone's keyboard composes here as in any text field (Pinyin and other input methods: UITextInput), and only
    // what it commits goes to the PC, as typed text; the composition is shown over the picture just above the
    // keyboard. Before, the view took keys only (UIKeyInput): an input method had nowhere to compose, so a letter on
    // the Pinyin keyboard did nothing (a user's report, 2026-12-06). As the Android app's (2026-11-29): after each
    // commit there is nothing here again, so the keyboard has nothing of its own to correct; deleting with nothing
    // composed is the PC's Backspace.

    /// What the phone's keyboard is composing (its marked text: Pinyin letters before a candidate is chosen).
    fileprivate var composing = ""
    /// The keyboard's selection in `composing` (UTF-16).
    fileprivate var composingSelection = NSRange(location: 0, length: 0)
    fileprivate let composingLabel = ComposingLabel()
    weak var inputDelegate: UITextInputDelegate?
    lazy var tokenizer: UITextInputTokenizer = UITextInputStringTokenizer(textInput: self)
    var markedTextStyle: [NSAttributedString.Key: Any]?

    /// The composition as text to type: without the marks a Pinyin keyboard puts between its syllables (U+2006, "ni hao"
    /// for nihao), which are not part of what was typed.
    fileprivate var composed: String { composing.replacingOccurrences(of: "\u{2006}", with: "") }

    fileprivate func setComposing(_ text: String, selection: NSRange) {
        composing = text
        let length = (text as NSString).length
        let start = max(0, min(selection.location, length))
        composingSelection = NSRange(location: start, length: max(0, min(selection.length, length - start)))
        placeComposing()
    }

    /// The composition just above what covers the view's bottom (the keyboard, the keyboard panel), in its middle.
    private func placeComposing() {
        composingLabel.isHidden = composing.isEmpty
        composingLabel.text = composing
        guard !composing.isEmpty, bounds.width > 0 else { return }
        let size = composingLabel.sizeThatFits(CGSize(width: bounds.width - 32, height: 80))
        let width = min(size.width, bounds.width - 32)
        let bottom = min(bounds.height - coveredBottom, keyboardLayoutGuide.layoutFrame.minY) - 8
        composingLabel.frame = CGRect(x: (bounds.width - width) / 2, y: bottom - size.height, width: width,
                                      height: size.height)
        bringSubviewToFront(composingLabel)
    }

    var hasText: Bool { true }
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var keyboardType: UIKeyboardType = .default
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no

    /// Text the keyboard commits (a key's letter, a chosen candidate in place of what was composed): typed on the PC.
    func insertText(_ text: String) {
        if !composing.isEmpty { setComposing("", selection: NSRange(location: 0, length: 0)) }
        type(text)
    }

    /// Within a composition its last character; with nothing composed, the PC's Backspace.
    func deleteBackward() {
        guard !composing.isEmpty else {
            tap(Keys.backspace)
            return
        }
        let text = composing as NSString
        let last = text.rangeOfComposedCharacterSequence(at: text.length - 1)
        setComposing(text.replacingCharacters(in: last, with: ""), selection: NSRange(location: last.location, length: 0))
    }

    /// Types `text` on the PC as characters, in any language and whatever the PC's keyboard layout (the agent types them
    /// as such: TypeText).
    func type(_ text: String) {
        if !text.isEmpty { engine.typeText(text) }
    }

    func tap(_ code: Int) {
        engine.key(code, down: true)
        engine.key(code, down: false)
    }

    /// Key combinations: all down in order, then up in reverse.
    func combo(_ codes: [Int]) {
        for c in codes { engine.key(c, down: true) }
        for c in codes.reversed() { engine.key(c, down: false) }
    }

    private func unhandledKeys(_ presses: Set<UIPress>, down: Bool) -> Set<UIPress> {
        guard inputActive, window?.isKeyWindow == true, !engine.viewOnly,
              isFirstResponder || hardwareKeys.isFirstResponder else { return presses }
        return presses.filter { press in
            guard let key = press.key else { return true }
            return !hardware.key(key.keyCode.rawValue, down: down, send: engine.key)
        }
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = unhandledKeys(presses, down: true)
        if !rest.isEmpty { super.pressesBegan(rest, with: event) }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = unhandledKeys(presses, down: false)
        if !rest.isEmpty { super.pressesEnded(rest, with: event) }
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = unhandledKeys(presses, down: false)
        if !rest.isEmpty { super.pressesCancelled(rest, with: event) }
    }

    /// The pointer drawn in mouse mode (the PC's own pointer is not in the picture).
    private static func arrow() -> UIImage {
        let size = CGSize(width: 14, height: 22)
        return UIGraphicsImageRenderer(size: size).image { context in
            let path = UIBezierPath()
            path.move(to: CGPoint(x: 1, y: 1))
            path.addLine(to: CGPoint(x: 1, y: 18))
            path.addLine(to: CGPoint(x: 5.5, y: 14))
            path.addLine(to: CGPoint(x: 8.5, y: 21))
            path.addLine(to: CGPoint(x: 11, y: 20))
            path.addLine(to: CGPoint(x: 8, y: 13))
            path.addLine(to: CGPoint(x: 13, y: 13))
            path.close()
            UIColor.white.setFill()
            path.fill()
            UIColor.black.setStroke()
            path.lineWidth = 1.2
            path.stroke()
            _ = context
        }
    }
}

/// The small window's live picture: always playing, no time line to move along, nothing to skip.
extension RemoteScreenView: AVPictureInPictureControllerDelegate, AVPictureInPictureSampleBufferPlaybackDelegate {
    func pictureInPictureControllerWillStartPictureInPicture(_ controller: AVPictureInPictureController) {
        smallWindowShown = true
        onSmallWindow(true)
    }

    func pictureInPictureControllerDidStartPictureInPicture(_ controller: AVPictureInPictureController) {
        guard manualStart else { return }
        manualStart = false
        #if QUEQIAO_SIDELOAD
        guard controller.isPictureInPictureActive, smallWindowShown, window?.windowScene?.activationState == .foregroundActive
        else { return }
        SmallWindowHome.returnIfActive()
        #endif
    }

    func pictureInPictureControllerDidStopPictureInPicture(_ controller: AVPictureInPictureController) {
        manualStart = false
        smallWindowShown = false
        onSmallWindow(false)
    }

    func pictureInPictureController(_ controller: AVPictureInPictureController,
                                    failedToStartPictureInPictureWithError error: Error) {
        let requested = manualStart
        manualStart = false
        smallWindowShown = false
        onSmallWindow(false)
        if requested { onSmallWindowFailure() }
    }

    func pictureInPictureController(
        _ controller: AVPictureInPictureController,
        restoreUserInterfaceForPictureInPictureStopWithCompletionHandler completion: @escaping (Bool) -> Void
    ) {
        // The session's screen is still there under it.
        completion(true)
    }

    func pictureInPictureController(_ controller: AVPictureInPictureController, setPlaying playing: Bool) {}

    func pictureInPictureControllerTimeRangeForPlayback(_ controller: AVPictureInPictureController) -> CMTimeRange {
        CMTimeRange(start: .negativeInfinity, duration: .positiveInfinity)
    }

    func pictureInPictureControllerIsPlaybackPaused(_ controller: AVPictureInPictureController) -> Bool { false }

    func pictureInPictureController(_ controller: AVPictureInPictureController,
                                    didTransitionToRenderSize newRenderSize: CMVideoDimensions) {}

    func pictureInPictureController(_ controller: AVPictureInPictureController, skipByInterval skipInterval: CMTime,
                                    completion completionHandler: @escaping () -> Void) {
        completionHandler()
    }
}

// MARK: Composing (UITextInput)

/// A place in the text being composed (its UTF-16 offset).
private final class ComposingPosition: UITextPosition {
    let offset: Int
    init(_ offset: Int) { self.offset = offset }
}

/// A stretch of the text being composed.
private final class ComposingRange: UITextRange {
    let from: ComposingPosition
    let to: ComposingPosition
    init(_ a: Int, _ b: Int) {
        from = ComposingPosition(min(a, b))
        to = ComposingPosition(max(a, b))
    }
    override var start: UITextPosition { from }
    override var end: UITextPosition { to }
    override var isEmpty: Bool { from.offset == to.offset }
}

/// The text the phone's keyboard is composing, over the picture.
private final class ComposingLabel: UILabel {
    override init(frame: CGRect) {
        super.init(frame: frame)
        font = .systemFont(ofSize: 20)
        textColor = .white
        backgroundColor = UIColor(red: 0.08, green: 0.10, blue: 0.23, alpha: 0.92)
        layer.cornerRadius = 10
        clipsToBounds = true
        textAlignment = .center
        lineBreakMode = .byTruncatingHead
        isUserInteractionEnabled = false
        accessibilityIdentifier = "composing"
    }

    required init?(coder: NSCoder) { fatalError("not from a storyboard") }

    override func drawText(in rect: CGRect) { super.drawText(in: rect.insetBy(dx: 12, dy: 6)) }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let text = super.sizeThatFits(CGSize(width: size.width - 24, height: size.height))
        return CGSize(width: text.width + 24, height: text.height + 12)
    }
}

/// The document the keyboard sees is only what it is composing: empty between compositions.
extension RemoteScreenView: UITextInput {
    private var composingLength: Int { (composing as NSString).length }

    private func place(_ position: UITextPosition) -> Int {
        max(0, min((position as? ComposingPosition)?.offset ?? 0, composingLength))
    }

    private func stretch(_ range: UITextRange) -> NSRange {
        let a = place(range.start), b = place(range.end)
        return NSRange(location: min(a, b), length: abs(b - a))
    }

    func text(in range: UITextRange) -> String? {
        (composing as NSString).substring(with: stretch(range))
    }

    /// Within a composition, a change to it; with none, text to type.
    func replace(_ range: UITextRange, withText text: String) {
        guard !composing.isEmpty else {
            type(text)
            return
        }
        let at = stretch(range)
        setComposing((composing as NSString).replacingCharacters(in: at, with: text),
                     selection: NSRange(location: at.location + (text as NSString).length, length: 0))
    }

    var selectedTextRange: UITextRange? {
        get { ComposingRange(composingSelection.location, NSMaxRange(composingSelection)) }
        set {
            guard let range = newValue else { return }
            composingSelection = stretch(range)
        }
    }

    var markedTextRange: UITextRange? {
        composing.isEmpty ? nil : ComposingRange(0, composingLength)
    }

    func setMarkedText(_ markedText: String?, selectedRange: NSRange) {
        setComposing(markedText ?? "", selection: selectedRange)
    }

    /// The composition kept as it stands: typed on the PC.
    func unmarkText() {
        let text = composed
        setComposing("", selection: NSRange(location: 0, length: 0))
        type(text)
    }

    var beginningOfDocument: UITextPosition { ComposingPosition(0) }
    var endOfDocument: UITextPosition { ComposingPosition(composingLength) }

    func textRange(from fromPosition: UITextPosition, to toPosition: UITextPosition) -> UITextRange? {
        ComposingRange(place(fromPosition), place(toPosition))
    }

    func position(from position: UITextPosition, offset: Int) -> UITextPosition? {
        let next = ((position as? ComposingPosition)?.offset ?? 0) + offset
        return (0...composingLength).contains(next) ? ComposingPosition(next) : nil
    }

    func position(from position: UITextPosition, in direction: UITextLayoutDirection, offset: Int) -> UITextPosition? {
        switch direction {
        case .left, .up: return self.position(from: position, offset: -offset)
        default: return self.position(from: position, offset: offset)
        }
    }

    func compare(_ position: UITextPosition, to other: UITextPosition) -> ComparisonResult {
        let a = place(position), b = place(other)
        return a < b ? .orderedAscending : a > b ? .orderedDescending : .orderedSame
    }

    func offset(from: UITextPosition, to toPosition: UITextPosition) -> Int {
        place(toPosition) - place(from)
    }

    func position(within range: UITextRange, farthestIn direction: UITextLayoutDirection) -> UITextPosition? {
        switch direction {
        case .left, .up: return range.start
        default: return range.end
        }
    }

    func characterRange(byExtending position: UITextPosition, in direction: UITextLayoutDirection) -> UITextRange? {
        switch direction {
        case .left, .up: return ComposingRange(0, place(position))
        default: return ComposingRange(place(position), composingLength)
        }
    }

    func baseWritingDirection(for position: UITextPosition,
                              in direction: UITextStorageDirection) -> NSWritingDirection { .natural }

    func setBaseWritingDirection(_ writingDirection: NSWritingDirection, for range: UITextRange) {}

    /// Where the composition shows (an input method may put its candidates by it).
    func firstRect(for range: UITextRange) -> CGRect {
        composingLabel.isHidden ? caretRect(for: endOfDocument) : composingLabel.frame
    }

    func caretRect(for position: UITextPosition) -> CGRect {
        if !composingLabel.isHidden {
            return CGRect(x: composingLabel.frame.maxX - 12, y: composingLabel.frame.minY + 6, width: 2,
                          height: composingLabel.frame.height - 12)
        }
        let bottom = min(bounds.height - coveredBottom, keyboardLayoutGuide.layoutFrame.minY) - 8
        return CGRect(x: bounds.midX, y: bottom - 24, width: 2, height: 24)
    }

    func selectionRects(for range: UITextRange) -> [UITextSelectionRect] { [] }

    func closestPosition(to point: CGPoint) -> UITextPosition? { endOfDocument }

    func closestPosition(to point: CGPoint, within range: UITextRange) -> UITextPosition? { range.end }

    func characterRange(at point: CGPoint) -> UITextRange? { nil }
}
