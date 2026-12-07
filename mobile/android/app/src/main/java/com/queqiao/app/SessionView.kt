package com.queqiao.app

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.os.SystemClock
import android.text.InputType
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PointerIcon
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewConfiguration
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * The remote screen: the decoded picture fitted into the view (zoomed with two fingers, moved with two, or in touch
 * mode with one while zoomed in or partly under the keyboard), and the touches and typing turned into the PC's mouse
 * and keys. Two ways to use the mouse: touch (a finger is the pointer: tap to click where it lands) and mouse (the
 * screen is a touchpad moving a pointer drawn here, in that PC's own pointer shape). While that PC hides its pointer
 * (a game looking around, a video) moves go as movement, not as positions ("game mouse").
 *
 * A mouse, a touchpad and a keyboard attached to the phone work as on a PC. The mouse and the touchpad are told by
 * their source, not by the tool Android names (a touchpad's fingers come as fingers): they move that PC's pointer,
 * their buttons are that PC's (from the buttons' state, so no press counts twice), the wheel and a touchpad's
 * two-finger swipe scroll, a touchpad's pinch is Ctrl+wheel. The keyboard's keys are taken before the phone's input
 * method sees them ([dispatchKeyEventPreIme]): they go to that PC as keys, and that PC's own layout and input method
 * make the characters. The view is a text field to the input method only while the phone's own keyboard is asked for
 * ([showKeyboard]), so an input method never composes a keyboard's keys over the picture. Keys Android keeps for itself
 * (the Windows key alone, Alt+Tab, Win+letters) reach the view only through [KeyboardService], when the person
 * turned it on.
 *
 * The picture: a [VideoDecoder] for as long as the view is on a window, writing into its own texture, and a [Renderer]
 * drawing that onto the [SurfaceView], which always fills the view. The SurfaceView's surface changing (the phone
 * turned) or going (the app left the screen) only changes the renderer's window; fit, zoom and pan are where the
 * renderer draws the picture ([PictureLayout]), and touches are mapped back through the same rectangle.
 */
class SessionView(context: Context, private val engine: Engine) : FrameLayout(context) {
    enum class Mode { Touch, Mouse }

    var mode = Mode.Touch
        set(value) {
            field = value
            overlay.invalidate()
        }

    /** View only: nothing goes to the PC (taps, moves, scrolls, keys, text); zoom and pan of the picture still do. */
    @Volatile var viewOnly = false
        set(value) {
            field = value
            controllers.viewOnly = value
        }

    /** Game controllers attached to the phone, played on that PC where it takes them ([Controllers.limit]). */
    val controllers = Controllers(engine)

    /**
     * Tablet touch mode (touch mode, a PC that takes touch): every finger on the picture goes to that PC as a finger
     * on a touch screen ([Engine.touch]), so its programs get taps, pinches and swipes of their own; nothing is
     * zoomed here then.
     */
    var tabletTouch = false
        set(value) {
            if (field == value) return
            if (field) liftTouches()
            field = value
        }

    /** The virtual mouse is out (touch mode): that PC's pointer is drawn here, as the small touchpad moves it. */
    var virtualMouse = false
        set(value) {
            field = value
            overlay.invalidate()
        }

    // Every input to the PC goes through these.
    private fun move(x: Float, y: Float) {
        sentY = y
        if (!viewOnly) engine.move(x, y)
    }

    /** The height the pointer was last sent to (0..1 on the remote screen): where the typing goes, kept in sight. */
    private var sentY = 0.5f

    /**
     * How much of the view's bottom the keyboard panel or the phone's keyboard covers (pixels): the picture may move
     * up as far ([PictureLayout.coveredBottom]); as the cover grows, the place last pointed at (a tap in touch mode,
     * the pointer in mouse mode) is moved above it.
     */
    var coveredBottom = 0
        set(value) {
            if (field == value) return
            val growing = value > field
            field = value
            layout.coveredBottom = value.toFloat()
            if (growing) layout.bringIntoSight(sentY, 48f * density)
            layoutPicture()
        }

    private fun button(name: String, down: Boolean) {
        if (!viewOnly) engine.button(name, down)
    }

    private fun wheel(notches: Int) {
        if (!viewOnly) engine.wheel(notches)
    }

    private fun key(code: Int, down: Boolean, extended: Boolean = Keys.extended(code)) {
        if (viewOnly) return
        val held = code to extended
        if (down) heldKeys.add(held) else heldKeys.remove(held)
        engine.key(code, extended, down)
    }

    /** The keys down on that PC now: let go when the app loses the focus (Android took a shortcut's last key). */
    private val heldKeys = LinkedHashSet<Pair<Int, Boolean>>()

    /** Relative movement in mouse counts, the fractions kept for the next move. */
    private var deltaRestX = 0f
    private var deltaRestY = 0f

    private fun delta(dx: Float, dy: Float) {
        if (viewOnly) return
        deltaRestX += dx
        deltaRestY += dy
        val x = deltaRestX.toInt()
        val y = deltaRestY.toInt()
        if (x != 0 || y != 0) {
            deltaRestX -= x
            deltaRestY -= y
            engine.delta(x, y)
        }
    }

    private fun typeText(text: String) {
        if (!viewOnly) engine.typeText(text)
    }

    /** The picture's size (from the decoder), 0 until the first frame. */
    @Volatile var pictureWidth = 0
        private set
    @Volatile var pictureHeight = 0
        private set

    var onFramesShown: (Long) -> Unit = {}
    /**
     * A finger's gesture changed the zoom or moved the zoomed picture: the zoom (1 = fitted) and the picture's point at
     * the view's centre (0..1 each way), kept for the next session with this PC.
     */
    var onZoomed: (Float, Float, Float) -> Unit = { _, _, _ -> }
    /** A zoom to put back ([restoreZoom]) once the picture's size is known. */
    private var pendingZoom: Triple<Float, Float, Float>? = null
    /** The zoom and the picture's offset as a touch gesture began: changed by it, [onZoomed] is told at its end. */
    private var gestureFrom = Triple(1f, 0f, 0f)
    private val surface = SurfaceView(context)
    private val overlay = Overlay(context)
    private var decoder: VideoDecoder? = null
    private var renderer: Renderer? = null
    /** Times the picture was made again after GL failed (a few at most). */
    private var restarts = 0

    /** Where the picture is: fitted, zoomed (1 = fitted) and moved (its offset in view pixels). */
    private val layout = PictureLayout()

    /** Where the picture is drawn now, in view pixels (zoomed and moved; parts may lie outside the view): the tests. */
    val pictureArea: Area
        get() = layout.shown()
    private var zoom: Float
        get() = layout.zoom
        set(value) {
            layout.zoom = value
        }
    private var panX: Float
        get() = layout.panX
        set(value) {
            layout.panX = value
        }
    private var panY: Float
        get() = layout.panY
        set(value) {
            layout.panY = value
        }

    // The pointer in mouse mode (and of a mouse attached to the phone), 0..1 on the remote screen.
    private var pointerX = 0.5f
    private var pointerY = 0.5f

    /** That PC's pointer shape, drawn at the pointer ([RemotePointer.bitmap] null: an arrow of our own). */
    var remotePointer = RemotePointer()
        set(value) {
            field = value
            overlay.invalidate()
        }

    /** That PC hides its pointer (a game, a video): nothing drawn, and moves go as movement when [smartMouse]. */
    var pointerHidden = false
        set(value) {
            field = value
            overlay.invalidate()
            updateCapture()
        }

    /** Movement instead of positions while that PC's pointer is hidden (the "game mouse"; on by default). */
    var smartMouse = true

    /**
     * The session's frame rate: the phone's screen is asked to refresh at it (Android 11+), so a 90 or 120 Hz stream is
     * shown at that rate and a 30 one lets the screen rest.
     */
    var frameRate = 60
        set(value) {
            if (field == value) return
            field = value
            frameRateHint(surface.holder.surface)
        }

    private fun frameRateHint(target: android.view.Surface?) {
        if (android.os.Build.VERSION.SDK_INT < 30 || target == null || !target.isValid) return
        try {
            target.setFrameRate(frameRate.toFloat(), android.view.Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
        } catch (_: Exception) {
        }
    }

    /** Mouse counts per dp of finger movement while moves go as movement (the sensitivity setting, 0.25-3). */
    var sensitivity = 1f

    /** A mouse attached to the phone moved lately: its pointer is drawn and the phone's own pointer hidden. */
    private var mouseInUse = false
    /** The mouse kept inside the picture (pointer capture, "immersive mouse": Ctrl+Alt+Enter). */
    private var immersive = false

    /** The mouse kept inside the picture, as the Mice page switches it (and Ctrl+Alt+Enter). */
    var mouseKeptInside: Boolean
        get() = immersive
        set(value) {
            immersive = value
            updateCapture()
        }

    /** While moves go as movement. */
    private val relative: Boolean get() = pointerHidden && smartMouse

    init {
        addView(surface, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        addView(overlay, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        isFocusable = true
        isFocusableInTouchMode = true
        surface.holder.addCallback(object : SurfaceHolder.Callback2 {
            override fun surfaceCreated(holder: SurfaceHolder) {}

            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                // A new size (the phone turned) or a new surface: only the renderer's window changes; the decoder
                // goes on and needs no keyframe.
                renderer?.setWindow(holder.surface, width, height)
                frameRateHint(holder.surface)
            }

            override fun surfaceRedrawNeeded(holder: SurfaceHolder) {
                renderer?.redrawAndWait()
            }

            override fun surfaceRedrawNeededAsync(holder: SurfaceHolder, drawingFinished: Runnable) {
                // The last picture at the new size before the window shows it.
                renderer?.redraw(drawingFinished) ?: drawingFinished.run()
            }

            override fun surfaceDestroyed(holder: SurfaceHolder) {
                renderer?.dropWindow()
            }
        })
    }

    fun framesShown(): Long = decoder?.framesShown ?: 0

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        startPicture()
        controllers.start(context)
        // A keyboard's keys come to the focused view: this one from the start, not only after a first touch.
        post { if (!hasFocus()) requestFocus() }
        // A mouse's, a touchpad's and a controller's events as they come, not gathered once a frame (Android 11+).
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            requestUnbufferedDispatch(
                InputDevice.SOURCE_CLASS_POINTER or InputDevice.SOURCE_CLASS_TRACKBALL or
                    InputDevice.SOURCE_CLASS_JOYSTICK,
            )
        }
    }

    override fun onDetachedFromWindow() {
        letGo()
        liftTouches()
        removeCallbacks(touchesAgain)
        controllers.stop()
        KeyboardFilter.leave(this)
        stopPicture()
        super.onDetachedFromWindow()
    }

    private fun startPicture() {
        if (decoder != null) return
        var made: VideoDecoder? = null
        val newDecoder = VideoDecoder(engine.handle) { w, h ->
            post {
                // Only the decoder of now (a stopped one's last report is dropped).
                if (made != null && decoder === made) {
                    // A zoomed picture of another size (Super Screen, another screen of the PC) keeps the same
                    // point in the middle.
                    val keep = if (zoom > 1f && layout.pictureWidth > 0) layout.centre() else null
                    pictureWidth = w
                    pictureHeight = h
                    layout.pictureWidth = w
                    layout.pictureHeight = h
                    if (keep != null) layout.zoomAt(zoom, keep.first, keep.second)
                    layoutPicture()
                }
            }
        }
        made = newDecoder
        decoder = newDecoder
        var drawing: Renderer? = null
        val newRenderer = Renderer(newDecoder.texture) {
            post { if (drawing != null && renderer === drawing) restartPicture() }
        }
        drawing = newRenderer
        renderer = newRenderer
        newRenderer.place(layout.placement())
        // A surface already there (the picture made again): the new renderer draws on it.
        val holder = surface.holder
        if (holder.surface?.isValid == true) {
            val frame = holder.surfaceFrame
            renderer?.setWindow(holder.surface, frame.width(), frame.height())
        }
    }

    private fun stopPicture() {
        renderer?.stop()
        renderer = null
        decoder?.stop()
        decoder = null
    }

    /** GL failed: the decoder and the renderer made again, a few times at most. */
    private fun restartPicture() {
        if (decoder == null || restarts >= 3) return
        restarts++
        stopPicture()
        startPicture()
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        layout.viewWidth = w
        layout.viewHeight = h
        layoutPicture()
    }

    /** Where the picture is now (zoomed and moved), in view pixels. */
    private fun shown(): Area = layout.shown()

    /**
     * The zoom kept from the last session with this PC: [zoom] (1 = fitted) with the picture's point [cx], [cy] (0..1)
     * at the view's centre, as soon as the picture's size is known.
     */
    fun restoreZoom(zoom: Float, cx: Float, cy: Float) {
        pendingZoom = Triple(zoom, cx, cy)
        layoutPicture()
    }

    /** The picture placed again (after a zoom, a move, a new size): the renderer redraws the last frame there. */
    private fun layoutPicture() {
        if (width == 0 || height == 0) return
        val kept = pendingZoom
        if (kept != null && layout.pictureWidth > 0) {
            pendingZoom = null
            layout.zoomAt(kept.first, kept.second, kept.third)
        }
        layout.clampPan()
        renderer?.place(layout.placement())
        overlay.invalidate()
    }

    /** A view point on the remote screen, 0..1. */
    private fun toRemote(x: Float, y: Float): Pair<Float, Float> = layout.toRemote(x, y)

    // The gesture being made.
    private var downTime = 0L
    private var downX = 0f
    private var downY = 0f
    private var lastX = 0f
    private var lastY = 0f
    private var lastTime = 0L
    private var fingers = 0
    private var maxFingers = 0
    private var moved = false
    private var dragging = false
    private var leftDown = false
    private var pinchStart = 0f
    private var zoomStart = 1f
    private var twoStartX = 0f
    private var twoStartY = 0f
    private var panStartX = 0f
    private var panStartY = 0f
    private var wheelRest = 0f
    private var lastTapTime = 0L
    private val longPress = Runnable { onLongPress() }

    /**
     * The gesture is touch mode's in a picture larger than what is seen of it: zoomed in, or partly under the keyboard
     * ([pansPicture] when the finger came down, or when a pinch left one finger; a user's report, 2026-12-05: the
     * zoomed picture moved only with two fingers). A finger's move moves the picture, as a phone's own photos do, and
     * nothing goes to that PC; a tap still clicks where it lands. A hold makes the finger that PC's ([held]): lifted, a
     * right click; moved, a drag with the left button from where it came down. At the whole picture a finger's move
     * stays a drag, as before.
     */
    private var panTouch = false

    /** A finger's move would move the picture ([panTouch]): touch mode, that PC's pointer shown, the picture movable.
     */
    private fun pansPicture() = mode == Mode.Touch && !relative && layout.movable()

    /** The hold came in a picture a finger moves ([panTouch]): a move now drags on that PC, a lift right-clicks. */
    private var held = false

    /** The system's touch slop (a finger moved less is a tap, not a drag). */
    private val touchSlop = ViewConfiguration.get(context).scaledTouchSlop.toFloat()
    private val density = resources.displayMetrics.density

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) gestureFrom = Triple(zoom, panX, panY)
        val handled = touchEvent(event)
        if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) {
            if (Triple(zoom, panX, panY) != gestureFrom) {
                val (cx, cy) = layout.centre()
                onZoomed(zoom, cx, cy)
            }
        }
        return handled
    }

    private fun touchEvent(event: MotionEvent): Boolean {
        if (fromMouse(event)) return mouseTouch(event)
        val x = event.x
        val y = event.y
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            wheelSwipe = isSyntheticWheelDown(event, x, y)
            if (wheelSwipe) {
                padScrollX = 0f
                padScrollY = 0f
            }
        } else if (event.actionMasked == MotionEvent.ACTION_POINTER_DOWN || event.pointerCount > 1) {
            wheelSwipe = false
        }
        if (tabletTouch && mode == Mode.Touch && !wheelSwipe) {
            fingers(event)
            return true
        }
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                requestFocus()
                downTime = SystemClock.uptimeMillis()
                downX = x
                downY = y
                lastX = x
                lastY = y
                lastTime = event.eventTime
                fingers = 1
                maxFingers = 1
                moved = false
                dragging = false
                panTouch = pansPicture()
                held = false
                if (!wheelSwipe) {
                    // Mouse mode: a second tap held right after a tap drags (the touchpad's double tap and drag).
                    if (mode == Mode.Mouse && downTime - lastTapTime < DOUBLE_TAP_MS) {
                        dragging = true
                        press(true)
                    } else {
                        postDelayed(longPress, LONG_PRESS_MS)
                    }
                    // Touch mode: the pointer to the finger (not while that PC hides it: a game's view would jump; nor
                    // where the finger may only move the picture: the pointer goes there on a tap or a hold).
                    if (mode == Mode.Touch && !relative && !panTouch) {
                        val (rx, ry) = toRemote(x, y)
                        move(rx, ry)
                    }
                }
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                removeCallbacks(longPress)
                fingers = event.pointerCount
                maxFingers = max(maxFingers, fingers)
                if (fingers == 2) {
                    if (leftDown && !dragging) press(false)
                    // A second finger ends a hold's drag: it is a pinch or a two-finger move now.
                    held = false
                    pinchStart = spread(event)
                    zoomStart = zoom
                    twoStartX = (event.getX(0) + event.getX(1)) / 2
                    twoStartY = (event.getY(0) + event.getY(1)) / 2
                    panStartX = panX
                    panStartY = panY
                    lastY = twoStartY
                    lastX = twoStartX
                    lastTime = event.eventTime
                    wheelRest = 0f
                }
            }
            MotionEvent.ACTION_MOVE -> {
                if (fingers >= 2 && event.pointerCount >= 2) {
                    twoFingers(event)
                    return true
                }
                if (fingers != 1) return true
                if (wheelSwipe) {
                    if (!moved && (abs(x - downX) > 1f || abs(y - downY) > 1f)) {
                        moved = true
                        removeCallbacks(longPress)
                    }
                    padScroll(x - lastX, y - lastY)
                    lastX = x
                    lastY = y
                    lastTime = event.eventTime
                    return true
                }
                if (!moved && hypot(x - downX, y - downY) > touchSlop) {
                    moved = true
                    removeCallbacks(longPress)
                    if (isSyntheticWheelMove(event, x, y)) {
                        wheelSwipe = true
                        padScrollX = 0f
                        padScrollY = 0f
                        if (hasHover && !relative) {
                            val (hx, hy) = toRemote(lastHoverX, lastHoverY)
                            pointerX = hx
                            pointerY = hy
                            move(hx, hy)
                        }
                        padScroll(x - downX, y - downY)
                        lastX = x
                        lastY = y
                        lastTime = event.eventTime
                        return true
                    }
                    when {
                        // The picture follows the finger from where it came down.
                        panTouch && !held -> {
                            lastX = downX
                            lastY = downY
                        }
                        // After the hold: the left button down where the finger came down, then the drag.
                        panTouch -> {
                            val (rx, ry) = toRemote(downX, downY)
                            move(rx, ry)
                            press(true)
                        }
                        // Touch mode drags with the button down; while that PC hides its pointer a drag only moves
                        // (looks).
                        mode == Mode.Touch && !leftDown && !relative -> press(true)
                    }
                }
                if (moved) {
                    val dt = max(1L, event.eventTime - lastTime)
                    when {
                        panTouch && !held -> {
                            panX += x - lastX
                            panY += y - lastY
                            layoutPicture()
                        }
                        relative -> delta((x - lastX) / density * COUNTS_PER_DP * sensitivity,
                            (y - lastY) / density * COUNTS_PER_DP * sensitivity)
                        mode == Mode.Touch -> {
                            val (rx, ry) = toRemote(x, y)
                            move(rx, ry)
                        }
                        else -> {
                            val s = shown()
                            // Touchpad: the pointer moves by the finger's movement, faster for faster fingers (dp
                            // per ms, so the same on a 60 Hz and a 240 Hz touch screen).
                            val speed = hypot(x - lastX, y - lastY) / density / dt
                            val gain = touchpadGain(speed)
                            pointerX = (pointerX + (x - lastX) / s.width * gain).coerceIn(0f, 1f)
                            pointerY = (pointerY + (y - lastY) / s.height * gain).coerceIn(0f, 1f)
                            move(pointerX, pointerY)
                            followPointer()
                            overlay.invalidate()
                        }
                    }
                }
                lastX = x
                lastY = y
                lastTime = event.eventTime
            }
            MotionEvent.ACTION_POINTER_UP -> {
                fingers = event.pointerCount - 1
                if (fingers == 1) {
                    // One finger left: its moves go on from where it is, not from the two fingers' middle (the pointer
                    // jumped by that in mouse mode). In a picture a finger moves by now, it moves the picture.
                    val stays = if (event.actionIndex == 0) 1 else 0
                    lastX = event.getX(stays)
                    lastY = event.getY(stays)
                    downX = lastX
                    downY = lastY
                    lastTime = event.eventTime
                    panTouch = pansPicture()
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                removeCallbacks(longPress)
                val quick = SystemClock.uptimeMillis() - downTime < TWO_FINGER_TAP_MS
                if (maxFingers == 2 && quick && !moved) {
                    // Two-finger tap: right click.
                    click("right")
                } else if (maxFingers == 1) {
                    if (leftDown) {
                        press(false)
                    } else if (!moved && event.actionMasked == MotionEvent.ACTION_UP) {
                        if (mode == Mode.Touch && !relative) {
                            val (rx, ry) = toRemote(x, y)
                            move(rx, ry)
                        }
                        if (held) {
                            // A hold where a finger moves the picture, lifted where it was: a right click there.
                            click("right")
                        } else {
                            click("left")
                            lastTapTime = SystemClock.uptimeMillis()
                        }
                    }
                }
                if (leftDown) press(false)
                fingers = 0
                dragging = false
                held = false
                wheelSwipe = false
            }
        }
        return true
    }

    // Tablet touch mode: the fingers on the picture as they are now, sent again while they rest.
    private var touches: List<Triple<Int, Float, Float>> = emptyList()
    private val touchesAgain = Runnable { if (touches.isNotEmpty()) sendTouches(touches) }

    /**
     * Each finger on the picture as a finger on that PC's screen: the list of all of them after each change (a finger
     * going up is left out of it). A finger off the picture (on the bars beside it) is not that PC's.
     */
    private fun fingers(event: MotionEvent) {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) requestFocus()
        if (event.actionMasked == MotionEvent.ACTION_CANCEL) {
            liftTouches()
            return
        }
        val leaving = when (event.actionMasked) {
            MotionEvent.ACTION_UP -> -2
            MotionEvent.ACTION_POINTER_UP -> event.actionIndex
            else -> -1
        }
        val s = shown()
        val now = ArrayList<Triple<Int, Float, Float>>(event.pointerCount)
        if (leaving != -2 && s.width > 0f && s.height > 0f) {
            for (i in 0 until event.pointerCount) {
                if (i == leaving) continue
                val x = (event.getX(i) - s.left) / s.width
                val y = (event.getY(i) - s.top) / s.height
                if (x in 0f..1f && y in 0f..1f) now.add(Triple(event.getPointerId(i), x, y))
            }
        }
        if (now.isEmpty() && touches.isEmpty()) return
        if (now == touches && event.actionMasked == MotionEvent.ACTION_MOVE) return
        sendTouches(now)
    }

    private fun sendTouches(now: List<Triple<Int, Float, Float>>, cancel: Boolean = false) {
        touches = now
        removeCallbacks(touchesAgain)
        if (!viewOnly) engine.touch(now, cancel)
        if (now.isNotEmpty()) postDelayed(touchesAgain, TOUCH_AGAIN_MS)
    }

    /** Every finger taken off that PC's screen without effect (the gesture went to the phone, the mode changed). */
    private fun liftTouches() {
        if (touches.isNotEmpty()) sendTouches(emptyList(), cancel = true)
    }

    /**
     * The virtual mouse's touchpad moved by [dx], [dy] view pixels over [ms]: that PC's pointer moves as in mouse mode
     * (faster for a faster finger; as movement while that PC hides its pointer).
     */
    fun nudgePointer(dx: Float, dy: Float, ms: Long) {
        if (relative) {
            delta(dx / density * COUNTS_PER_DP * sensitivity, dy / density * COUNTS_PER_DP * sensitivity)
            return
        }
        val s = shown()
        if (s.width <= 0f || s.height <= 0f) return
        val gain = touchpadGain(hypot(dx, dy) / density / max(1L, ms))
        pointerX = (pointerX + dx / s.width * gain).coerceIn(0f, 1f)
        pointerY = (pointerY + dy / s.height * gain).coerceIn(0f, 1f)
        move(pointerX, pointerY)
        followPointer()
        overlay.invalidate()
    }

    private fun spread(event: MotionEvent): Float =
        hypot(event.getX(0) - event.getX(1), event.getY(0) - event.getY(1))

    /** Two fingers: pinch zooms, moving together scrolls (or moves the zoomed picture). */
    private fun twoFingers(event: MotionEvent) {
        val cx = (event.getX(0) + event.getX(1)) / 2
        val cy = (event.getY(0) + event.getY(1)) / 2
        val ratio = spread(event) / max(1f, pinchStart)
        if (abs(ratio - 1f) > 0.08f || zoom != zoomStart) {
            moved = true
            zoom = (zoomStart * ratio).coerceIn(1f, 5f)
            panX = panStartX + (cx - twoStartX)
            panY = panStartY + (cy - twoStartY)
            layoutPicture()
        } else if (zoom > 1f) {
            moved = true
            panX = panStartX + (cx - twoStartX)
            panY = panStartY + (cy - twoStartY)
            layoutPicture()
        } else {
            // Scroll: about one notch per 40 dp, in the direction of the fingers (as a phone's own lists scroll),
            // more for faster fingers, high-resolution steps.
            val dy = cy - lastY
            if (abs(cy - twoStartY) > touchSlop) moved = true
            if (moved) {
                val dt = max(1L, event.eventTime - lastTime)
                wheelRest += dy / (40f * density) * 120f * scrollBoost(abs(dy) / density / dt)
                val notches = wheelRest.toInt()
                if (notches != 0) {
                    wheel(notches)
                    wheelRest -= notches
                }
            }
        }
        lastX = cx
        lastY = cy
        lastTime = event.eventTime
    }

    /** Keeps the pointer in view while zoomed or partly covered (mouse mode): above the keyboard too. */
    private fun followPointer() {
        if (!layout.movable()) return
        val s = shown()
        val px = s.left + pointerX * s.width
        val py = s.top + pointerY * s.height
        val margin = 40f * density
        val bottom = height - coveredBottom - margin
        var changed = false
        if (px < margin) { panX += margin - px; changed = true }
        if (px > width - margin) { panX -= px - (width - margin); changed = true }
        if (py < margin) { panY += margin - py; changed = true }
        if (py > bottom) { panY -= py - bottom; changed = true }
        if (changed) layoutPicture()
    }

    private fun onLongPress() {
        if (moved || fingers != 1) return
        performHapticFeedback(HAPTIC_FEEDBACK_ENABLED)
        if (panTouch) {
            // The finger is that PC's from now on; what it does next says which button ([held]).
            held = true
            return
        }
        if (mode == Mode.Touch && !relative) {
            // Hold: right click where the finger is.
            click("right")
            moved = true
        } else {
            // Hold: the left button down, drag with the finger (while that PC hides its pointer, in touch mode too).
            press(true)
            dragging = true
            moved = true
        }
    }

    private fun press(down: Boolean) {
        leftDown = down
        button("left", down)
    }

    private fun click(button: String) {
        button(button, true)
        button(button, false)
    }

    // A mouse or a touchpad attached to the phone (USB, Bluetooth, a tablet's keyboard cover): it moves that PC's
    // pointer where it points on the picture, its buttons and wheel are that PC's.

    /**
     * A mouse's or a touchpad's event, by its source: a touchpad's fingers come as TOOL_TYPE_FINGER from the mouse
     * or touchpad source (its two-finger swipe as a finger dragged, its tap as a finger down and up), which the touch
     * gestures took for a finger on the screen: a swipe meant to scroll clicked and dragged instead.
     */
    private fun fromMouse(event: MotionEvent): Boolean {
        if (event.isFromSource(InputDevice.SOURCE_MOUSE) ||
            event.isFromSource(InputDevice.SOURCE_TOUCHPAD) ||
            event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE
        ) {
            return true
        }
        val dev = event.device ?: return false
        return event.getToolType(0) != MotionEvent.TOOL_TYPE_STYLUS &&
            (dev.supportsSource(InputDevice.SOURCE_MOUSE) || dev.supportsSource(InputDevice.SOURCE_TOUCHPAD)) &&
            !dev.supportsSource(InputDevice.SOURCE_TOUCHSCREEN)
    }

    // HarmonyOS tablet mouse-wheel touch emulation: rolling a physical mouse wheel on HarmonyOS tablets (e.g. MatePad)
    // can synthesize a 1-finger vertical touch swipe starting at the mouse cursor position. Without detecting it, Touch
    // mode presses the left mouse button and drags the cursor vertically, selecting text instead of scrolling.
    private var wheelSwipe = false
    private var lastHoverX = 0f
    private var lastHoverY = 0f
    private var hasHover = false

    private fun hasExternalMouse(): Boolean {
        if (mouseInUse || hasHover) return true
        for (id in InputDevice.getDeviceIds()) {
            val dev = InputDevice.getDevice(id) ?: continue
            if (!dev.isVirtual &&
                (dev.supportsSource(InputDevice.SOURCE_MOUSE) || dev.supportsSource(InputDevice.SOURCE_TOUCHPAD))
            ) {
                return true
            }
        }
        return false
    }

    private fun isSyntheticWheelDown(event: MotionEvent, x: Float, y: Float): Boolean {
        if (event.pointerCount != 1 || event.buttonState != 0 || event.getToolType(0) == MotionEvent.TOOL_TYPE_STYLUS) {
            return false
        }
        val dev = event.device
        if (event.deviceId <= 0 || dev == null || dev.isVirtual || !dev.supportsSource(InputDevice.SOURCE_TOUCHSCREEN)) {
            return true
        }
        if (hasHover && abs(x - lastHoverX) <= 18f * density && abs(y - lastHoverY) <= 56f * density) {
            return true
        }
        return false
    }

    private fun isSyntheticWheelMove(event: MotionEvent, x: Float, y: Float): Boolean {
        if (event.pointerCount != 1 || event.buttonState != 0 || event.getToolType(0) == MotionEvent.TOOL_TYPE_STYLUS) {
            return false
        }
        if (!hasExternalMouse()) return false
        val dx = abs(x - downX)
        val dy = abs(y - downY)
        return (dx < 0.1f && dy > touchSlop) || (dy < 0.1f && dx > touchSlop)
    }

    /** The mouse's buttons down on that PC now (MotionEvent.BUTTON_* bits), and when the secondary one last went down. */
    private var mouseButtonsDown = 0
    private var secondaryAt = 0L

    /**
     * Whether the mouse's press now under way began on the picture: its ACTION_DOWN came to this view, which Compose
     * gives it only where nothing drawn over the picture takes it (the control center, the scrim behind it, the rail,
     * its tab). A press's ACTION_BUTTON_PRESS does not tell: Compose passes such events on to the views by their place
     * alone, and this view lies under all it draws (a user's report, 2026-12-04: a mouse click on the control center's
     * "Screen touch" also clicked a link on the PC's page under it). Android sends ACTION_DOWN before ACTION_BUTTON_PRESS.
     */
    private var pressHere = false

    /**
     * The mouse's buttons as an event that is no touch says (ACTION_BUTTON_PRESS and _RELEASE, hover): they go down on
     * that PC only within a press begun here ([pressHere]), and come up whatever the press. A right click elsewhere still
     * counts as one for the Back some phones send with it ([mouseSideKey] drops that Back).
     */
    private fun mouseButtonsGeneric(state: Int) {
        if (pressHere) {
            mouseButtons(state)
            return
        }
        if (state and MotionEvent.BUTTON_SECONDARY != 0) secondaryAt = SystemClock.uptimeMillis()
        mouseButtons(state and mouseButtonsDown)
    }

    /**
     * The mouse's buttons as [state] says they are now: those that changed go down or up on that PC. Every event of a
     * mouse carries this state (a press comes as ACTION_DOWN and ACTION_BUTTON_PRESS both, through different paths), so
     * each change is sent once whatever path brought it.
     */
    private fun mouseButtons(state: Int) {
        val wanted = state and MOUSE_BUTTONS
        val changed = wanted xor mouseButtonsDown
        if (changed == 0) return
        for ((bit, name) in BUTTON_NAMES) {
            if (changed and bit == 0) continue
            val down = wanted and bit != 0
            if (down && bit == MotionEvent.BUTTON_SECONDARY) secondaryAt = SystemClock.uptimeMillis()
            button(name, down)
        }
        mouseButtonsDown = wanted
    }

    // A touchpad's gesture on the way (fingers, no button): where it was, whether it moved, its pinch so far.
    private var padLastX = 0f
    private var padLastY = 0f
    private var padDownAt = 0L
    private var padMoved = false
    private var padButtons = false
    private var padScrollX = 0f
    private var padScrollY = 0f
    private var padPinch = 0f

    private fun mouseTouch(event: MotionEvent): Boolean {
        requestFocus()
        if (event.actionMasked == MotionEvent.ACTION_DOWN) pressHere = true
        val finger = event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER ||
            event.isFromSource(InputDevice.SOURCE_TOUCHPAD) ||
            (event.buttonState == 0 && mouseButtonsDown == 0 && !padButtons)
        if (!finger) {
            lastHoverX = event.x
            lastHoverY = event.y
            hasHover = true
            mouseAt(event.x, event.y)
            mouseButtons(event.buttonState)
        } else {
            touchpad(event)
        }
        if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) {
            pressHere = false
            padButtons = false
        }
        return true
    }

    /**
     * A touchpad's fingers without a button: a two-finger swipe scrolls both ways (the fingers' movement, as the phone's
     * own lists follow it, so the phone's "reverse scrolling" setting holds), a pinch is Ctrl+wheel (zoom in most PC
     * programs), a tap (older Android: a finger down and up, no button) clicks. With a button (a click, a drag, or the
     * tap of Android 14 and later, which comes as the primary button) the pointer moves and the buttons follow.
     */
    private fun touchpad(event: MotionEvent) {
        val gesture = touchpadGesture(event)
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                padLastX = event.x
                padLastY = event.y
                padDownAt = event.eventTime
                padMoved = false
                padButtons = event.buttonState != 0
                padScrollX = 0f
                padScrollY = 0f
                padPinch = 0f
            }
            MotionEvent.ACTION_MOVE -> {
                val dx = event.x - padLastX
                val dy = event.y - padLastY
                if (dx != 0f || dy != 0f) padMoved = true
                padLastX = event.x
                padLastY = event.y
                if (event.buttonState != 0) padButtons = true
                when {
                    padButtons -> mouseAt(event.x, event.y)
                    gesture == Gesture.Pinch -> pinchWheel(event)
                    gesture == Gesture.Swipe -> padScroll(dx, dy)
                }
            }
            MotionEvent.ACTION_UP -> {
                val quick = event.eventTime - padDownAt < TOUCHPAD_TAP_MS
                if (!padButtons && !padMoved && quick && gesture == Gesture.Swipe && !touchpadClassified) {
                    mouseAt(event.x, event.y)
                    button("left", true)
                    button("left", false)
                }
            }
        }
        if (padButtons || event.buttonState != 0 || mouseButtonsDown != 0) mouseButtons(event.buttonState)
    }

    private enum class Gesture { Swipe, Pinch, Other }

    /** Whether Android said which gesture its touchpad makes (14 and later), and which. */
    private var touchpadClassified = false

    private fun touchpadGesture(event: MotionEvent): Gesture {
        if (android.os.Build.VERSION.SDK_INT >= 34) {
            val classification = event.classification
            val gesture = when {
                classification == MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE -> Gesture.Swipe
                classification == MotionEvent.CLASSIFICATION_PINCH -> Gesture.Pinch
                // Three or more fingers (Android's own gestures; the SDK names it from 35 on).
                classification == CLASSIFICATION_MULTI_FINGER_SWIPE -> Gesture.Other
                else -> null
            }
            touchpadClassified = gesture != null
            if (gesture != null) return gesture
            return if (event.pointerCount >= 2) Gesture.Other else Gesture.Swipe
        }
        touchpadClassified = false
        // Older Android: one finger dragged is the two-finger swipe; two or more apart, a pinch or a free gesture.
        return if (event.pointerCount >= 2) Gesture.Other else Gesture.Swipe
    }

    /** A touchpad's swipe: about one notch per 40 dp of the fingers, both ways (positive: up, and right). */
    private fun padScroll(dx: Float, dy: Float) {
        padScrollY += dy / (40f * density) * 120f
        padScrollX -= dx / (40f * density) * 120f
        val v = padScrollY.toInt()
        if (v != 0) {
            wheel(v)
            padScrollY -= v
        }
        val h = padScrollX.toInt()
        if (h != 0 && !viewOnly) {
            engine.wheel(h, true)
            padScrollX -= h
        }
    }

    /** A touchpad's pinch (Android 14+): Ctrl+wheel, a notch for each 10% of zoom. */
    private fun pinchWheel(event: MotionEvent) {
        if (android.os.Build.VERSION.SDK_INT < 34) return
        val factor = event.getAxisValue(MotionEvent.AXIS_GESTURE_PINCH_SCALE_FACTOR)
        if (factor <= 0f) return
        padPinch += kotlin.math.ln(factor) / kotlin.math.ln(1.1f) * 120f
        val notches = padPinch.toInt()
        if (notches == 0 || viewOnly) return
        padPinch -= notches
        key(Keys.CTRL, true)
        wheel(notches)
        key(Keys.CTRL, false)
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (event.isFromSource(InputDevice.SOURCE_JOYSTICK) && controllers.motion(event)) return true
        if (event.actionMasked == MotionEvent.ACTION_SCROLL) {
            mouseScroll(event)
            return true
        }
        val mouse = fromMouse(event)
        if (!mouse && !event.isFromSource(InputDevice.SOURCE_CLASS_POINTER)) return super.onGenericMotionEvent(event)
        when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_HOVER_ENTER -> {
                // A mouse's, or a touchpad's (its fingers are fingers): a stylus over the screen moves nothing.
                if (!mouse) return super.onGenericMotionEvent(event)
                lastHoverX = event.x
                lastHoverY = event.y
                hasHover = true
                mouseAt(event.x, event.y)
                mouseButtonsGeneric(event.buttonState)
            }
            MotionEvent.ACTION_HOVER_EXIT -> {
                if (!mouse) return super.onGenericMotionEvent(event)
                lastHoverX = event.x
                lastHoverY = event.y
                hasHover = true
            }
            MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_BUTTON_RELEASE -> {
                // A mouse's or a touchpad's (a stylus's buttons are not the PC's mouse buttons). One pressed on what
                // is drawn over the picture is not the PC's (pressHere); still taken here, so that Android makes no
                // Back of a right click.
                if (!mouse) return super.onGenericMotionEvent(event)
                lastHoverX = event.x
                lastHoverY = event.y
                hasHover = true
                if (pressHere) mouseAt(event.x, event.y)
                mouseButtonsGeneric(event.buttonState)
            }
            else -> return super.onGenericMotionEvent(event)
        }
        return true
    }

    // A captured touchpad (Android 14+ gives its fingers' own positions on the pad): where its first finger was.
    private var capturedPad: Pair<Float, Float>? = null
    private var capturedFingers = 0

    /** The mouse kept inside the picture (pointer capture): its movement comes relative, as a PC's does. */
    override fun onCapturedPointerEvent(event: MotionEvent): Boolean {
        if (event.isFromSource(InputDevice.SOURCE_TOUCHPAD)) {
            capturedTouchpad(event)
            return true
        }
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP -> {
                if (event.x != 0f || event.y != 0f) capturedMove(event.x, event.y)
            }
            MotionEvent.ACTION_SCROLL -> mouseScroll(event)
        }
        mouseButtons(event.buttonState)
        return true
    }

    private fun capturedMove(dx: Float, dy: Float) {
        if (relative) {
            delta(dx * sensitivity, dy * sensitivity)
        } else {
            // That PC shows its pointer: the movement moves the pointer drawn here and that PC's.
            val s = shown()
            pointerX = (pointerX + dx / s.width).coerceIn(0f, 1f)
            pointerY = (pointerY + dy / s.height).coerceIn(0f, 1f)
            move(pointerX, pointerY)
            overlay.invalidate()
        }
    }

    /** A captured touchpad: one finger moves, two scroll; its button (a click of the pad) is the left one. */
    private fun capturedTouchpad(event: MotionEvent) {
        val fingers = if (event.actionMasked == MotionEvent.ACTION_UP) 0 else event.pointerCount
        val at = if (fingers > 0) event.getX(0) to event.getY(0) else null
        val before = capturedPad
        if (before != null && at != null && fingers == capturedFingers) {
            val dx = at.first - before.first
            val dy = at.second - before.second
            if (fingers == 1) capturedMove(dx, dy) else if (fingers == 2) padScroll(dx, dy)
        }
        capturedPad = at
        capturedFingers = fingers
        mouseButtons(event.buttonState)
    }

    override fun onPointerCaptureChange(hasCapture: Boolean) {
        super.onPointerCaptureChange(hasCapture)
        if (!hasCapture) immersive = false
        capturedPad = null
    }

    private fun mouseAt(x: Float, y: Float) {
        if (!mouseInUse) {
            mouseInUse = true
            updateCapture()
        }
        val (rx, ry) = toRemote(x, y)
        pointerX = rx
        pointerY = ry
        if (!relative) move(rx, ry)
        overlay.invalidate()
    }

    private var scrollRest = 0f
    private var scrollRestH = 0f

    /** The wheel: one notch of a mouse's is 120 (a fine-stepping wheel gives parts of one), both ways. */
    private fun mouseScroll(event: MotionEvent) {
        val vAxis = event.getAxisValue(MotionEvent.AXIS_VSCROLL).let {
            if (it != 0f) it else event.getAxisValue(MotionEvent.AXIS_SCROLL)
        }
        scrollRest += vAxis * 120f
        scrollRestH += event.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120f
        val v = scrollRest.roundToInt()
        if (v != 0) {
            wheel(v)
            scrollRest -= v
        }
        val h = scrollRestH.roundToInt()
        if (h != 0 && !viewOnly) {
            engine.wheel(h, true)
            scrollRestH -= h
        }
    }

    /**
     * A mouse's side buttons as keys (KEYCODE_BACK and KEYCODE_FORWARD from the mouse's source, which Android sends
     * with or instead of the buttons): that PC's back and forward buttons, never the phone's Back (leaving the
     * session). Some phones also send Back for the right button: a Back right after it is dropped.
     */
    private fun mouseSideKey(event: KeyEvent) {
        val back = event.keyCode == KeyEvent.KEYCODE_BACK
        val bit = if (back) MotionEvent.BUTTON_BACK else MotionEvent.BUTTON_FORWARD
        val down = event.action == KeyEvent.ACTION_DOWN
        if (back && down && (mouseButtonsDown and MotionEvent.BUTTON_SECONDARY != 0 ||
                SystemClock.uptimeMillis() - secondaryAt < RIGHT_AS_BACK_MS)
        ) {
            return
        }
        when {
            down && event.repeatCount == 0 && mouseButtonsDown and bit == 0 -> mouseButtons(mouseButtonsDown or bit)
            !down && mouseButtonsDown and bit != 0 -> mouseButtons(mouseButtonsDown and bit.inv())
        }
    }

    /** The phone's own pointer is hidden over the picture: that PC's is drawn (or hidden) here. */
    override fun onResolvePointerIcon(event: MotionEvent, pointerIndex: Int): PointerIcon =
        PointerIcon.getSystemIcon(context, PointerIcon.TYPE_NULL)

    /**
     * Pointer capture on while the mouse is wanted inside the picture: Ctrl+Alt+Enter ([immersive]), or a mouse in use
     * while that PC hides its pointer (a game reads movement: the phone's screen edge must not stop it).
     */
    private fun updateCapture() {
        val want = immersive || (mouseInUse && relative)
        if (want && hasWindowFocus() && !hasPointerCapture()) {
            requestPointerCapture()
        } else if (!want && hasPointerCapture()) {
            releasePointerCapture()
        }
    }

    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (hasWindowFocus) {
            updateCapture()
            KeyboardFilter.enter(this)
        } else {
            // Android took the focus (a shortcut it keeps, the notification shade, another app): nothing stays held.
            letGo()
            liftTouches()
            controllers.release()
            KeyboardFilter.leave(this)
        }
    }

    /** Every key and mouse button down on that PC let go. */
    private fun letGo() {
        for ((code, extended) in heldKeys.toList()) engine.key(code, extended, false)
        heldKeys.clear()
        winForMeta = false
        metaDown = false
        if (mouseButtonsDown != 0) {
            for ((bit, name) in BUTTON_NAMES) if (mouseButtonsDown and bit != 0) engine.button(name, false)
            mouseButtonsDown = 0
        }
    }

    // The keyboard: the phone's own keyboard types text into the PC; a keyboard attached to the phone sends keys.

    /** The phone's own keyboard is asked for: only then is the view a text field to the input method. */
    private var softKeyboard = false

    /** A keyboard attached to the phone was typed on while the phone's own keyboard was up: it was put away. */
    var onKeyboardTyped: () -> Unit = {}

    fun showKeyboard(show: Boolean) {
        val manager = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        softKeyboard = show
        if (show) {
            requestFocus()
            manager.restartInput(this)
            manager.showSoftInput(this, 0)
        } else {
            manager.hideSoftInputFromWindow(windowToken, 0)
            // The input method lets go of the view: a keyboard's keys are never its to compose.
            manager.restartInput(this)
        }
    }

    override fun onCheckIsTextEditor(): Boolean = softKeyboard

    /**
     * While the phone's keyboard is asked for, a plain text field to it: every keyboard composes as it does anywhere
     * (Pinyin and other input methods, handwriting, voice), and only what it commits goes to the PC, as typed text.
     * (Until 2026-11-29 a password field without an editor: many keyboards switch to Latin letters and stop composing
     * in a password field, so Chinese could not be typed.) After each commit the field is empty again, so the keyboard
     * has nothing of its own to correct; deleting with nothing composed is the PC's Backspace. Otherwise no field at
     * all: until 2026-12-03 the view was always one, and an input method (a Pinyin one most of all) composed a
     * keyboard's keys over the picture.
     */
    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        if (!softKeyboard) return null
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_ACTION_NONE
        outAttrs.initialSelStart = 0
        outAttrs.initialSelEnd = 0
        return Typing()
    }

    private inner class Typing : BaseInputConnection(this@SessionView, true) {
        private fun clear() {
            val text = editable ?: return
            BaseInputConnection.removeComposingSpans(text)
            text.clear()
        }

        override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
            clear()
            sendTyped(text.toString())
            return true
        }

        override fun finishComposingText(): Boolean {
            // What the keyboard was composing is kept as it stands: typed on the PC.
            val text = editable
            val composed = if (text != null) {
                val start = BaseInputConnection.getComposingSpanStart(text)
                val end = BaseInputConnection.getComposingSpanEnd(text)
                if (start in 0 until end) text.subSequence(start, end).toString() else ""
            } else {
                ""
            }
            clear()
            if (composed.isNotEmpty()) sendTyped(composed)
            return true
        }

        override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
            val text = editable
            if (text != null && text.isNotEmpty()) return super.deleteSurroundingText(beforeLength, afterLength)
            repeat(max(1, beforeLength)) { tap(Keys.BACKSPACE) }
            repeat(afterLength) { tap(Keys.DELETE) }
            return true
        }

        override fun sendKeyEvent(event: KeyEvent): Boolean {
            handleKey(event)
            return true
        }

        override fun performEditorAction(actionCode: Int): Boolean {
            tap(Keys.ENTER)
            return true
        }
    }

    /** Text a keyboard committed: a new line is the Enter key, the rest typed as characters. */
    private fun sendTyped(text: String) {
        val lines = text.split('\n')
        lines.forEachIndexed { i, line ->
            if (line.isNotEmpty()) type(line)
            if (i < lines.size - 1) tap(Keys.ENTER)
        }
    }

    /** A keyboard's keys before the input method sees them ([hardwareKey]). */
    override fun dispatchKeyEventPreIme(event: KeyEvent): Boolean =
        hardwareKey(event) || super.dispatchKeyEventPreIme(event)

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean =
        hardwareKey(event) || handleKey(event) || super.onKeyDown(keyCode, event)

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean =
        hardwareKey(event) || handleKey(event) || super.onKeyUp(keyCode, event)

    /** The Windows key sent down for keys that came with Meta held while Android kept the Meta key's own events. */
    private var winForMeta = false
    /** The Meta key's own events came (through [KeyboardService]): it is the Windows key itself. */
    private var metaDown = false

    /**
     * A key of a keyboard attached to the phone, or a mouse's side button: true when it went to that PC (in view only
     * mode a keyboard's keys are left to the phone). Called before the input method
     * ([dispatchKeyEventPreIme]), and by [KeyboardService] before Android's own shortcuts.
     *
     * Keys go down and up as that PC's keys ([Keys.forPhysical]), repeats as repeats. Ctrl+Alt+Enter keeps the mouse
     * inside the picture or lets it out. Android keeps the Meta (Windows) key's own events without the service, but
     * the keys typed with it come with Meta held: the Windows key is sent down before such a key and up after it, so
     * Win+E, Win+R, Win+Shift+S and the like still work.
     */
    fun hardwareKey(event: KeyEvent): Boolean {
        if (controllers.key(event)) return true
        val code = event.keyCode
        if ((code == KeyEvent.KEYCODE_BACK || code == KeyEvent.KEYCODE_FORWARD) &&
            event.isFromSource(InputDevice.SOURCE_MOUSE)
        ) {
            if (!viewOnly) mouseSideKey(event)
            return true
        }
        if (viewOnly || !physical(event) || event.action == KeyEvent.ACTION_MULTIPLE) return false
        val down = event.action == KeyEvent.ACTION_DOWN
        if (code == KeyEvent.KEYCODE_ENTER && event.isCtrlPressed && event.isAltPressed) {
            if (down && event.repeatCount == 0) {
                immersive = !immersive
                updateCapture()
            }
            return true
        }
        val (scancode, extended) = Keys.forPhysical(code) ?: return false
        if (softKeyboard && down) {
            showKeyboard(false)
            onKeyboardTyped()
        }
        val meta = code == KeyEvent.KEYCODE_META_LEFT || code == KeyEvent.KEYCODE_META_RIGHT
        if (meta) {
            metaDown = down
        } else if (!metaDown) {
            val metaHeld = event.metaState and KeyEvent.META_META_ON != 0
            if (metaHeld && down && !winForMeta) {
                key(Keys.WIN, true)
                winForMeta = true
            } else if (!metaHeld && winForMeta) {
                key(Keys.WIN, false)
                winForMeta = false
            }
        }
        key(scancode, down, extended)
        // The Windows key let go with the key typed with it: Android may keep the Meta key's release too.
        if (!down && winForMeta && !KeyEvent.isModifierKey(code)) {
            key(Keys.WIN, false)
            winForMeta = false
        }
        return true
    }

    /** The phone's own keyboard's keys (Enter, Backspace, arrows) as keys; anything else it sends as typed text. */
    private fun handleKey(event: KeyEvent): Boolean {
        if (physical(event)) return false
        val down = event.action == KeyEvent.ACTION_DOWN
        val code = Keys.forKeyCode(event.keyCode)
        if (code != null) {
            key(code, down)
            return true
        }
        if (event.action == KeyEvent.ACTION_DOWN) {
            val c = event.unicodeChar
            if (c != 0) {
                type(String(Character.toChars(c)))
                return true
            }
        }
        return event.action == KeyEvent.ACTION_UP && event.unicodeChar != 0
    }

    /** A key of a real keyboard (not a soft keyboard's key events, not a phone's own buttons). */
    private fun physical(event: KeyEvent): Boolean {
        val device = event.device ?: return false
        return !device.isVirtual && event.isFromSource(InputDevice.SOURCE_KEYBOARD) &&
            device.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC
    }

    /**
     * Types [text] on the PC as characters, in any language and whatever the PC's keyboard layout (the agent types them
     * as such: TypeText).
     */
    fun type(text: String) {
        if (text.isNotEmpty()) typeText(text)
    }

    fun tap(code: Int) {
        key(code, true)
        key(code, false)
    }

    /** Key combinations: all keys down in order, then up in reverse. */
    /** A key of the keyboard panel down or up on that PC (let go with the others if the app loses the focus). */
    fun pcKey(code: Int, down: Boolean) = key(code, down)

    fun combo(vararg codes: Int) {
        for (c in codes) key(c, true)
        for (c in codes.reversed()) key(c, false)
    }

    /**
     * The pointer drawn in mouse mode and for a mouse attached to the phone (that PC's own pointer is not in the
     * picture): that PC's pointer shape when it sent one, about the size it has there on a phone's screen; nothing
     * while that PC hides it.
     */
    private inner class Overlay(context: Context) : View(context) {
        private val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.WHITE }
        private val edge = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.BLACK
            style = Paint.Style.STROKE
            strokeWidth = 1.5f * resources.displayMetrics.density
        }
        private val bitmapPaint = Paint(Paint.FILTER_BITMAP_FLAG)
        private val arrow = Path()
        private val source = Rect()
        private val target = RectF()

        init {
            setWillNotDraw(false)
        }

        override fun onDraw(canvas: Canvas) {
            if ((mode != Mode.Mouse && !mouseInUse && !virtualMouse) || pointerHidden) return
            val s = shown()
            val px = s.left + pointerX * s.width
            val py = s.top + pointerY * s.height
            val d = resources.displayMetrics.density
            val bitmap = remotePointer.bitmap
            if (bitmap != null) {
                val scale = d * POINTER_DP_PER_PIXEL
                source.set(0, 0, bitmap.width, bitmap.height)
                target.set(
                    px - remotePointer.hotX * scale, py - remotePointer.hotY * scale,
                    px + (bitmap.width - remotePointer.hotX) * scale, py + (bitmap.height - remotePointer.hotY) * scale,
                )
                canvas.drawBitmap(bitmap, source, target, bitmapPaint)
                return
            }
            arrow.reset()
            arrow.moveTo(px, py)
            arrow.lineTo(px, py + 18 * d)
            arrow.lineTo(px + 4.5f * d, py + 14 * d)
            arrow.lineTo(px + 8 * d, py + 21 * d)
            arrow.lineTo(px + 10.5f * d, py + 20 * d)
            arrow.lineTo(px + 7.2f * d, py + 13 * d)
            arrow.lineTo(px + 13 * d, py + 13 * d)
            arrow.close()
            canvas.drawPath(arrow, fill)
            canvas.drawPath(arrow, edge)
        }
    }

    companion object {
        /** MotionEvent's classification of a touchpad's swipe with three or more fingers (Android 14). */
        private const val CLASSIFICATION_MULTI_FINGER_SWIPE = 4
        /** A touchpad's tap (older Android: a finger down and up from the mouse's source) is shorter than this. */
        const val TOUCHPAD_TAP_MS = 300L
        /** A mouse's Back this soon after its right button is the right button's echo (some phones send both). */
        const val RIGHT_AS_BACK_MS = 300L
        /** The mouse's buttons, as that PC names them. */
        private val BUTTON_NAMES = listOf(
            MotionEvent.BUTTON_PRIMARY to "left",
            MotionEvent.BUTTON_SECONDARY to "right",
            MotionEvent.BUTTON_TERTIARY to "middle",
            MotionEvent.BUTTON_BACK to "x1",
            MotionEvent.BUTTON_FORWARD to "x2",
        )
        private val MOUSE_BUTTONS = BUTTON_NAMES.fold(0) { all, (bit, _) -> all or bit }
        /** Resting fingers sent again this often (the protocol's TOUCH_AGAIN_MS: Windows lets go of still ones). */
        const val TOUCH_AGAIN_MS = 100L
        const val LONG_PRESS_MS = 500L
        const val DOUBLE_TAP_MS = 300L
        const val TWO_FINGER_TAP_MS = 250L
        /** Mouse counts per dp of finger movement at sensitivity 1, while moves go as movement. */
        const val COUNTS_PER_DP = 3f
        /** A PC pointer's pixel drawn this many dp (a 32-pixel pointer about 19 dp). */
        const val POINTER_DP_PER_PIXEL = 0.6f

        /** The touchpad's gain for a finger moving [speed] dp per ms: 1.2 slow, up to 3.2 for a fling. */
        fun touchpadGain(speed: Float): Float = 1.2f + min(2f, speed * 1.6f)

        /** Two-finger scrolling's speed-up for fingers moving [speed] dp per ms. */
        fun scrollBoost(speed: Float): Float = when {
            speed < 0.6f -> 1f
            speed < 1.2f -> 2f
            else -> 3f
        }
    }
}
