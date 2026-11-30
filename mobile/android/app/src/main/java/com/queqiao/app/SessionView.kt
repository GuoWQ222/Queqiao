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
 * The remote screen: the decoded picture fitted into the view (zoomed and moved with two fingers), and the touches
 * and typing turned into the PC's mouse and keys. Two ways to use the mouse: touch (a finger is the
 * pointer: tap to click where it lands) and mouse (the screen is a touchpad moving a pointer drawn here, in that PC's
 * own pointer shape). While that PC hides its pointer (a game looking around, a video) moves go as movement, not as
 * positions ("smart mouse"). A mouse and a keyboard attached to the phone work as on a PC: the mouse
 * moves that PC's pointer, its buttons and wheel click and scroll, the keyboard's keys go as keys.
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

    // Every input to the PC goes through these.
    private fun move(x: Float, y: Float) {
        if (!viewOnly) engine.move(x, y)
    }

    private fun button(name: String, down: Boolean) {
        if (!viewOnly) engine.button(name, down)
    }

    private fun wheel(notches: Int) {
        if (!viewOnly) engine.wheel(notches)
    }

    private fun key(code: Int, down: Boolean, extended: Boolean = Keys.extended(code)) {
        if (!viewOnly) engine.key(code, extended, down)
    }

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

    /** Movement instead of positions while that PC's pointer is hidden. */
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
    /** The mouse kept inside the picture (pointer capture: the "immersive mouse", Ctrl+Alt+Enter). */
    private var immersive = false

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
    }

    override fun onDetachedFromWindow() {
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
                    pictureWidth = w
                    pictureHeight = h
                    layout.pictureWidth = w
                    layout.pictureHeight = h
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

    /** The picture placed again (after a zoom, a move, a new size): the renderer redraws the last frame there. */
    private fun layoutPicture() {
        if (width == 0 || height == 0) return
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

    /** The system's touch slop (a finger moved less is a tap, not a drag). */
    private val touchSlop = ViewConfiguration.get(context).scaledTouchSlop.toFloat()
    private val density = resources.displayMetrics.density

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) return mouseTouch(event)
        val x = event.x
        val y = event.y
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
                // Mouse mode: a second tap held right after a tap drags (the touchpad's double tap and drag).
                if (mode == Mode.Mouse && downTime - lastTapTime < DOUBLE_TAP_MS) {
                    dragging = true
                    press(true)
                } else {
                    postDelayed(longPress, LONG_PRESS_MS)
                }
                // Touch mode: the pointer to the finger (not while that PC hides it: a game's view would jump).
                if (mode == Mode.Touch && !relative) {
                    val (rx, ry) = toRemote(x, y)
                    move(rx, ry)
                }
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                removeCallbacks(longPress)
                fingers = event.pointerCount
                maxFingers = max(maxFingers, fingers)
                if (fingers == 2) {
                    if (leftDown && !dragging) press(false)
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
                if (!moved && hypot(x - downX, y - downY) > touchSlop) {
                    moved = true
                    removeCallbacks(longPress)
                    // Touch mode drags with the button down; while that PC hides its pointer a drag only moves (looks).
                    if (mode == Mode.Touch && !leftDown && !relative) press(true)
                }
                if (moved) {
                    val dt = max(1L, event.eventTime - lastTime)
                    when {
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
                        click("left")
                        lastTapTime = SystemClock.uptimeMillis()
                    }
                }
                if (leftDown) press(false)
                fingers = 0
                dragging = false
            }
        }
        return true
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

    /** Keeps the pointer in view while zoomed (mouse mode). */
    private fun followPointer() {
        if (zoom <= 1f) return
        val s = shown()
        val px = s.left + pointerX * s.width
        val py = s.top + pointerY * s.height
        val margin = 40f * density
        var changed = false
        if (px < margin) { panX += margin - px; changed = true }
        if (px > width - margin) { panX -= px - (width - margin); changed = true }
        if (py < margin) { panY += margin - py; changed = true }
        if (py > height - margin) { panY -= py - (height - margin); changed = true }
        if (changed) layoutPicture()
    }

    private fun onLongPress() {
        if (moved || fingers != 1) return
        performHapticFeedback(HAPTIC_FEEDBACK_ENABLED)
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

    // A mouse attached to the phone (USB, Bluetooth): it moves that PC's pointer where it points on the picture, its
    // buttons and wheel are that PC's. Its presses come as ACTION_BUTTON_PRESS (onGenericMotionEvent); its touch
    // events only move.

    private fun mouseTouch(event: MotionEvent): Boolean {
        requestFocus()
        mouseAt(event.x, event.y)
        return true
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (!event.isFromSource(InputDevice.SOURCE_CLASS_POINTER)) return super.onGenericMotionEvent(event)
        when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_HOVER_ENTER -> {
                if (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) mouseAt(event.x, event.y)
            }
            MotionEvent.ACTION_SCROLL -> mouseScroll(event)
            MotionEvent.ACTION_BUTTON_PRESS -> mouseButton(event.actionButton, true)
            MotionEvent.ACTION_BUTTON_RELEASE -> mouseButton(event.actionButton, false)
            else -> return super.onGenericMotionEvent(event)
        }
        return true
    }

    /** The mouse kept inside the picture (pointer capture): its movement comes relative, as a PC's does. */
    override fun onCapturedPointerEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP -> {
                if (event.x != 0f || event.y != 0f) {
                    if (relative) {
                        delta(event.x * sensitivity, event.y * sensitivity)
                    } else {
                        // That PC shows its pointer: the movement moves the pointer drawn here and that PC's.
                        val s = shown()
                        pointerX = (pointerX + event.x / s.width).coerceIn(0f, 1f)
                        pointerY = (pointerY + event.y / s.height).coerceIn(0f, 1f)
                        move(pointerX, pointerY)
                        overlay.invalidate()
                    }
                }
            }
            MotionEvent.ACTION_SCROLL -> mouseScroll(event)
            MotionEvent.ACTION_BUTTON_PRESS -> mouseButton(event.actionButton, true)
            MotionEvent.ACTION_BUTTON_RELEASE -> mouseButton(event.actionButton, false)
        }
        return true
    }

    override fun onPointerCaptureChange(hasCapture: Boolean) {
        super.onPointerCaptureChange(hasCapture)
        if (!hasCapture) immersive = false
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

    private fun mouseScroll(event: MotionEvent) {
        scrollRest += event.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120f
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

    private fun mouseButton(which: Int, down: Boolean) {
        val name = when (which) {
            MotionEvent.BUTTON_PRIMARY -> "left"
            MotionEvent.BUTTON_SECONDARY -> "right"
            MotionEvent.BUTTON_TERTIARY -> "middle"
            MotionEvent.BUTTON_BACK -> "x1"
            MotionEvent.BUTTON_FORWARD -> "x2"
            else -> return
        }
        button(name, down)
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
        if (hasWindowFocus) updateCapture()
    }

    // The keyboard: the phone's keyboard types into the PC.

    fun showKeyboard(show: Boolean) {
        val manager = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        if (show) {
            requestFocus()
            manager.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT)
        } else {
            manager.hideSoftInputFromWindow(windowToken, 0)
        }
    }

    override fun onCheckIsTextEditor(): Boolean = true

    /**
     * A plain text field to the phone's keyboard: every keyboard composes as it does
     * anywhere (Pinyin and other input methods, handwriting, voice), and only what it commits goes to the PC, as
     * typed text. (Until 2026-11-29 a password field without an editor: many keyboards switch to Latin letters and
     * stop composing in a password field, so Chinese could not be typed.) After each commit the field is empty again,
     * so the keyboard has nothing of its own to correct; deleting with nothing composed is the PC's Backspace.
     */
    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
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

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            // A mouse's right button can come as Back: it is the PC's right button here, not leaving the session.
            if (event.isFromSource(InputDevice.SOURCE_MOUSE)) return true
            return super.onKeyDown(keyCode, event)
        }
        return handleKey(event) || super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            if (event.isFromSource(InputDevice.SOURCE_MOUSE)) return true
            return super.onKeyUp(keyCode, event)
        }
        return handleKey(event) || super.onKeyUp(keyCode, event)
    }

    /**
     * A key: from a keyboard attached to the phone, as that PC's key going down and up ([Keys.forPhysical]); from the
     * soft keyboard, its own keys (Enter, Backspace, arrows) as keys and anything else as typed text.
     */
    private fun handleKey(event: KeyEvent): Boolean {
        val down = event.action == KeyEvent.ACTION_DOWN
        if (physical(event)) {
            // Ctrl+Alt+Enter: the mouse kept inside the picture, or let out.
            if (event.keyCode == KeyEvent.KEYCODE_ENTER && event.isCtrlPressed && event.isAltPressed) {
                if (down && event.repeatCount == 0) {
                    immersive = !immersive
                    updateCapture()
                }
                return true
            }
            val (code, extended) = Keys.forPhysical(event.keyCode) ?: return false
            key(code, down, extended)
            return true
        }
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
            if ((mode != Mode.Mouse && !mouseInUse) || pointerHidden) return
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
