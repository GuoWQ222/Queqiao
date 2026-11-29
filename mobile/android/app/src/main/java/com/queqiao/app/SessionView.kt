package com.queqiao.app

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.os.SystemClock
import android.text.InputType
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/**
 * The remote screen: the decoded picture fitted into the view (zoomed and moved with two fingers), and the touches
 * and typing turned into the PC's mouse and keys. Two ways to use the mouse: touch (a finger is the
 * pointer: tap to click where it lands) and mouse (the screen is a touchpad moving a pointer drawn here).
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

    private fun key(code: Int, down: Boolean) {
        if (!viewOnly) engine.key(code, Keys.extended(code), down)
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

    // The pointer in mouse mode, 0..1 on the remote screen.
    private var pointerX = 0.5f
    private var pointerY = 0.5f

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

    override fun onTouchEvent(event: MotionEvent): Boolean {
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
                fingers = 1
                maxFingers = 1
                moved = false
                dragging = false
                // Mouse mode: a second tap held right after a tap drags (the touchpad's double tap and drag).
                if (mode == Mode.Mouse && downTime - lastTapTime < 300) {
                    dragging = true
                    press(true)
                } else {
                    postDelayed(longPress, 500)
                }
                if (mode == Mode.Touch) {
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
                    if (mode == Mode.Touch && !leftDown) press(true)
                }
                if (moved) {
                    if (mode == Mode.Touch) {
                        val (rx, ry) = toRemote(x, y)
                        move(rx, ry)
                    } else {
                        val s = shown()
                        // Touchpad: the pointer moves by the finger's movement, faster for fast moves.
                        val dx = (x - lastX) / s.width
                        val dy = (y - lastY) / s.height
                        val speed = hypot(x - lastX, y - lastY)
                        val gain = 1.2f + min(2f, speed / 25f)
                        pointerX = (pointerX + dx * gain).coerceIn(0f, 1f)
                        pointerY = (pointerY + dy * gain).coerceIn(0f, 1f)
                        move(pointerX, pointerY)
                        followPointer()
                        overlay.invalidate()
                    }
                }
                lastX = x
                lastY = y
            }
            MotionEvent.ACTION_POINTER_UP -> {
                fingers = event.pointerCount - 1
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                removeCallbacks(longPress)
                val quick = SystemClock.uptimeMillis() - downTime < 250
                if (maxFingers == 2 && quick && !moved) {
                    // Two-finger tap: right click.
                    click("right")
                } else if (maxFingers == 1) {
                    if (leftDown) {
                        press(false)
                    } else if (!moved) {
                        if (mode == Mode.Touch) {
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

    private val touchSlop = 12f * resources.displayMetrics.density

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
            // Scroll: about one notch per 40 dp, in the direction of the fingers (as a phone's own lists scroll).
            val dy = cy - lastY
            if (abs(cy - twoStartY) > touchSlop) moved = true
            if (moved) {
                wheelRest += dy / (40f * resources.displayMetrics.density) * 120f
                val notches = wheelRest.toInt()
                if (notches != 0) {
                    wheel(notches)
                    wheelRest -= notches
                }
            }
        }
        lastX = cx
        lastY = cy
    }

    /** Keeps the pointer in view while zoomed (mouse mode). */
    private fun followPointer() {
        if (zoom <= 1f) return
        val s = shown()
        val px = s.left + pointerX * s.width
        val py = s.top + pointerY * s.height
        val margin = 40f * resources.displayMetrics.density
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
        if (mode == Mode.Touch) {
            // Hold: right click where the finger is.
            click("right")
            moved = true
        } else {
            // Hold: the left button down, drag with the finger.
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

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or
            InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_ACTION_NONE
        return object : BaseInputConnection(this, false) {
            override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
                type(text.toString())
                return true
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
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
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK) return super.onKeyDown(keyCode, event)
        return handleKey(event) || super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK) return super.onKeyUp(keyCode, event)
        return handleKey(event) || super.onKeyUp(keyCode, event)
    }

    /** A key from a hardware keyboard or the soft keyboard's own keys. */
    private fun handleKey(event: KeyEvent): Boolean {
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

    /** The pointer drawn in mouse mode (the PC's own pointer is not in the picture). */
    private inner class Overlay(context: Context) : View(context) {
        private val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.WHITE }
        private val edge = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.BLACK
            style = Paint.Style.STROKE
            strokeWidth = 1.5f * resources.displayMetrics.density
        }
        private val arrow = Path()

        init {
            setWillNotDraw(false)
        }

        override fun onDraw(canvas: Canvas) {
            if (mode != Mode.Mouse) return
            val s = shown()
            val px = s.left + pointerX * s.width
            val py = s.top + pointerY * s.height
            val d = resources.displayMetrics.density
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
}
