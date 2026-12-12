package com.queqiao.app

import android.content.Context
import android.hardware.input.InputManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlin.math.abs
import kotlin.math.max

/**
 * Game controllers attached to the phone (Bluetooth, USB) played on that PC, where it takes them ([limit], from
 * that PC's word: [Engine.inputKinds]): each one, in the order it is first used, is that PC's controller 1 to 4, a
 * virtual Xbox controller there. Its buttons, triggers, sticks and pad go as XInput has them (A, B, X and Y by their
 * place: the bottom button is A); the state goes whenever it changes, and a neutral one when the app loses the focus,
 * so nothing stays held. A controller taken away goes away on that PC too. Rumble does not come back (yet).
 *
 * Android names a controller's buttons by key codes and its sticks by axes: the left stick is X and Y; the right one
 * Z and RZ on most controllers, RX and RY on others; the triggers LTRIGGER and RTRIGGER, or BRAKE and GAS; the pad
 * HAT_X and HAT_Y, or the D-pad's keys. Each axis's own flat part (the stick at rest) counts as the middle.
 */
class Controllers(private val engine: Engine) {
    /** A controller's state: XInput's button bits, triggers 0..1, sticks -1..1 (up and right positive). */
    data class State(
        val buttons: Int = 0,
        val lt: Float = 0f,
        val rt: Float = 0f,
        val lx: Float = 0f,
        val ly: Float = 0f,
        val rx: Float = 0f,
        val ry: Float = 0f,
    )

    /** How many controllers that PC plays (0: none; it said so, or it never said). */
    var limit = 0
        set(value) {
            field = value.coerceIn(0, MOST)
            for (slot in field until MOST) if (devices[slot] != NONE) drop(slot)
        }

    // The session picture or its controller page can receive pad events, including before the IME.
    var active = false
        set(value) {
            if (field && !value) release()
            field = value
        }

    /** View only: nothing goes to the PC, and the controllers' events are left to the phone. */
    var viewOnly = false
        set(value) {
            if (value && !field) release(gone = true)
            field = value
        }

    // Each of that PC's controllers: the phone's device on it, and the state sent, and the pad's keys held.
    private val devices = IntArray(MOST) { NONE }
    private val sent = Array(MOST) { State() }
    private val axes = Array(MOST) { State() }
    private val keys = IntArray(MOST)

    private val _assigned = MutableStateFlow<Map<Int, Int>>(emptyMap())
    /** The phone's controllers on that PC now: device id to that PC's number (0 to 3). */
    val assigned: StateFlow<Map<Int, Int>> = _assigned

    private val _received = MutableStateFlow<Set<Int>>(emptySet())
    val received: StateFlow<Set<Int>> = _received

    private fun markReceived(id: Int) {
        if (id !in _received.value) _received.value = _received.value + id
    }

    private var manager: InputManager? = null
    private val listener = object : InputManager.InputDeviceListener {
        override fun onInputDeviceAdded(deviceId: Int) {}
        override fun onInputDeviceChanged(deviceId: Int) {}
        override fun onInputDeviceRemoved(deviceId: Int) {
            _received.value = _received.value - deviceId
            val slot = devices.indexOf(deviceId)
            if (slot >= 0) drop(slot)
        }
    }

    /** Controllers taken away are seen (while the session's picture is on a window). */
    fun start(context: Context) {
        val inputs = context.getSystemService(Context.INPUT_SERVICE) as InputManager
        manager = inputs
        inputs.registerInputDeviceListener(listener, Handler(Looper.getMainLooper()))
    }

    fun stop() {
        manager?.unregisterInputDeviceListener(listener)
        manager = null
        _received.value = emptySet()
        release(gone = true)
    }

    /** Every controller at rest on that PC (the app lost the focus), or gone there too ([gone]: the session ends). */
    fun release(gone: Boolean = false) {
        for (slot in 0 until MOST) {
            if (devices[slot] == NONE) continue
            if (gone) {
                drop(slot)
            } else {
                axes[slot] = State()
                keys[slot] = 0
                send(slot)
            }
        }
    }

    /** A controller's sticks, triggers or hat moved: true when it went to that PC. */
    fun motion(event: MotionEvent): Boolean {
        if (!active || !event.isFromSource(InputDevice.SOURCE_JOYSTICK) || event.actionMasked != MotionEvent.ACTION_MOVE) return false
        val device = event.device ?: return false
        if (!isController(device)) return false
        val rightZ = device.getMotionRange(MotionEvent.AXIS_Z, event.source) != null &&
            device.getMotionRange(MotionEvent.AXIS_RZ, event.source) != null
        fun axis(code: Int, invert: Boolean = false): Float {
            val value = event.getAxisValue(code)
            val flat = device.getMotionRange(code, event.source)?.flat ?: 0f
            return if (abs(value) <= flat) 0f else (if (invert) -value else value).coerceIn(-1f, 1f)
        }
        val state = State(
            lt = max(axis(MotionEvent.AXIS_LTRIGGER), axis(MotionEvent.AXIS_BRAKE)).coerceAtLeast(0f),
            rt = max(axis(MotionEvent.AXIS_RTRIGGER), axis(MotionEvent.AXIS_GAS)).coerceAtLeast(0f),
            lx = axis(MotionEvent.AXIS_X),
            ly = axis(MotionEvent.AXIS_Y, invert = true),
            rx = axis(if (rightZ) MotionEvent.AXIS_Z else MotionEvent.AXIS_RX),
            ry = axis(if (rightZ) MotionEvent.AXIS_RZ else MotionEvent.AXIS_RY, invert = true),
            // The hat, as the pad's arrows.
            buttons = hat(axis(MotionEvent.AXIS_HAT_X), axis(MotionEvent.AXIS_HAT_Y)),
        )
        val moving = state != State()
        if (moving) markReceived(device.id)
        val slot = slotFor(device, assign = moving) ?: return false
        axes[slot] = state
        send(slot)
        return true
    }

    /** A controller's button: true when it went to that PC (Android then never sees it: no Back from B). */
    fun key(event: KeyEvent): Boolean {
        if (!active || event.action !in KeyEvent.ACTION_DOWN..KeyEvent.ACTION_UP) return false
        val device = event.device ?: return false
        val bit = BUTTONS[event.keyCode] ?: TRIGGER_KEYS[event.keyCode] ?: return false
        if (!isController(device)) return false
        val fromPad = event.isFromSource(InputDevice.SOURCE_GAMEPAD) || event.isFromSource(InputDevice.SOURCE_JOYSTICK) ||
            event.isFromSource(InputDevice.SOURCE_DPAD)
        // Some HID layouts report the pad's face/shoulder buttons as keyboard events.
        // D-pad arrows are also normal keyboard arrows; leave those to the keyboard path.
        if (!fromPad && !(event.isFromSource(InputDevice.SOURCE_KEYBOARD) && KeyEvent.isGamepadButton(event.keyCode))) return false
        val down = event.action == KeyEvent.ACTION_DOWN
        if (down) markReceived(device.id)
        val slot = slotFor(device, assign = down) ?: return false
        keys[slot] = if (down) keys[slot] or bit else keys[slot] and bit.inv()
        send(slot)
        return true
    }

    /** That PC's number for this controller (the next free one when it is new there), or null: not played. */
    private fun slotFor(device: InputDevice, assign: Boolean): Int? {
        if (limit == 0 || viewOnly) return null
        val known = devices.indexOf(device.id)
        if (known in 0 until limit) return known
        if (!assign) return null
        val free = (0 until limit).firstOrNull { devices[it] == NONE } ?: return null
        devices[free] = device.id
        _assigned.value = _assigned.value + (device.id to free)
        return free
    }

    private fun send(slot: Int) {
        val pad = axes[slot]
        val held = keys[slot]
        val state = pad.copy(
            buttons = pad.buttons or (held and (LT_KEY or RT_KEY).inv()),
            lt = if (held and LT_KEY != 0) 1f else pad.lt,
            rt = if (held and RT_KEY != 0) 1f else pad.rt,
        )
        if (state == sent[slot]) return
        sent[slot] = state
        engine.gamepad(slot, state)
    }

    /** A touchscreen layout uses a free slot alongside attached controllers. */
    internal fun mappedPad(state: State) {
        if (limit == 0 || viewOnly) return
        val known = devices.indexOf(TOUCH_PAD)
        val slot = if (known >= 0) known else {
            if (state == State()) return
            (0 until limit).firstOrNull { devices[it] == NONE } ?: return
        }
        devices[slot] = TOUCH_PAD
        axes[slot] = state
        send(slot)
    }

    internal fun releaseMappedPad() {
        val slot = devices.indexOf(TOUCH_PAD)
        if (slot >= 0) drop(slot)
    }

    private fun drop(slot: Int) {
        val id = devices[slot]
        devices[slot] = NONE
        sent[slot] = State()
        axes[slot] = State()
        keys[slot] = 0
        _assigned.value = _assigned.value - id
        engine.gamepadGone(slot)
    }

    companion object {
        /** That PC's controllers at most (the protocol's MAX_GAMEPADS). */
        const val MOST = 4
        private const val NONE = Int.MIN_VALUE
        private const val TOUCH_PAD = Int.MIN_VALUE + 1

        // XInput's bits (the protocol's GamepadState).
        const val DPAD_UP = 0x0001
        const val DPAD_DOWN = 0x0002
        const val DPAD_LEFT = 0x0004
        const val DPAD_RIGHT = 0x0008
        const val START = 0x0010
        const val BACK = 0x0020
        const val LEFT_THUMB = 0x0040
        const val RIGHT_THUMB = 0x0080
        const val LEFT_SHOULDER = 0x0100
        const val RIGHT_SHOULDER = 0x0200
        const val GUIDE = 0x0400
        const val A = 0x1000
        const val B = 0x2000
        const val X = 0x4000
        const val Y = 0x8000
        // Triggers that come as keys (a controller without trigger axes): not XInput bits, full when held.
        private const val LT_KEY = 0x10000
        private const val RT_KEY = 0x20000

        private val BUTTONS = mapOf(
            KeyEvent.KEYCODE_BUTTON_A to A,
            KeyEvent.KEYCODE_BUTTON_B to B,
            KeyEvent.KEYCODE_BUTTON_X to X,
            KeyEvent.KEYCODE_BUTTON_Y to Y,
            KeyEvent.KEYCODE_BUTTON_L1 to LEFT_SHOULDER,
            KeyEvent.KEYCODE_BUTTON_R1 to RIGHT_SHOULDER,
            KeyEvent.KEYCODE_BUTTON_THUMBL to LEFT_THUMB,
            KeyEvent.KEYCODE_BUTTON_THUMBR to RIGHT_THUMB,
            KeyEvent.KEYCODE_BUTTON_START to START,
            KeyEvent.KEYCODE_BUTTON_SELECT to BACK,
            KeyEvent.KEYCODE_BUTTON_MODE to GUIDE,
            KeyEvent.KEYCODE_DPAD_UP to DPAD_UP,
            KeyEvent.KEYCODE_DPAD_DOWN to DPAD_DOWN,
            KeyEvent.KEYCODE_DPAD_LEFT to DPAD_LEFT,
            KeyEvent.KEYCODE_DPAD_RIGHT to DPAD_RIGHT,
        )
        private val TRIGGER_KEYS = mapOf(
            KeyEvent.KEYCODE_BUTTON_L2 to LT_KEY,
            KeyEvent.KEYCODE_BUTTON_R2 to RT_KEY,
        )

        private fun hat(x: Float, y: Float): Int =
            (if (x < -0.5f) DPAD_LEFT else 0) or (if (x > 0.5f) DPAD_RIGHT else 0) or
                (if (y < -0.5f) DPAD_UP else 0) or (if (y > 0.5f) DPAD_DOWN else 0)

        /** A game controller (a gamepad or a joystick), not the phone's own buttons nor a keyboard. */
        fun isController(device: InputDevice?): Boolean {
            if (device == null || device.isVirtual) return false
            if (device.supportsSource(InputDevice.SOURCE_GAMEPAD) || device.supportsSource(InputDevice.SOURCE_JOYSTICK)) return true
            // A button-only HID pad can advertise just a keyboard. Require actual gamepad keys.
            return external(device) && device.supportsSource(InputDevice.SOURCE_KEYBOARD) &&
                device.hasKeys(KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_B,
                    KeyEvent.KEYCODE_BUTTON_X, KeyEvent.KEYCODE_BUTTON_Y).any { it }
        }

        /** Attached to the phone (not its own screen, buttons or sensors): Android 10+ says; before, not virtual. */
        fun external(device: InputDevice): Boolean =
            !device.isVirtual && (Build.VERSION.SDK_INT < 29 || device.isExternal)

        /** The phone's devices now: its controllers, keyboards, and mice and touchpads (each by name). */
        fun attached(context: Context): Attached {
            val inputs = context.getSystemService(Context.INPUT_SERVICE) as InputManager
            val all = inputs.inputDeviceIds.toList().mapNotNull { inputs.getInputDevice(it) }.filter { external(it) }
            return Attached(
                controllers = all.filter { isController(it) },
                keyboards = all.filter {
                    it.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC &&
                        it.supportsSource(InputDevice.SOURCE_KEYBOARD)
                },
                mice = all.filter {
                    it.supportsSource(InputDevice.SOURCE_MOUSE) || it.supportsSource(InputDevice.SOURCE_TOUCHPAD)
                },
            )
        }
    }

    /** The phone's attached devices by kind ([attached]). */
    data class Attached(
        val controllers: List<InputDevice> = emptyList(),
        val keyboards: List<InputDevice> = emptyList(),
        val mice: List<InputDevice> = emptyList(),
    )
}
