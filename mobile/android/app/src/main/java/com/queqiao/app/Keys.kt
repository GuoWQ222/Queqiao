package com.queqiao.app

import android.view.KeyEvent

/**
 * Keys by their set 1 scancodes (as the protocol sends them: the PC's keyboard layout decides the character). The
 * phone's keyboard gives characters; these are the US layout keys that make them.
 */
object Keys {
    const val SHIFT = 0x2A
    const val CTRL = 0x1D
    const val ALT = 0x38
    const val WIN = 0x5B // extended
    const val ESC = 0x01
    const val TAB = 0x0F
    const val ENTER = 0x1C
    const val BACKSPACE = 0x0E
    const val SPACE = 0x39
    const val DELETE = 0x53 // extended
    const val UP = 0x48 // extended
    const val DOWN = 0x50 // extended
    const val LEFT = 0x4B // extended
    const val RIGHT = 0x4D // extended
    const val HOME = 0x47 // extended
    const val END = 0x4F // extended
    const val PAGE_UP = 0x49 // extended
    const val PAGE_DOWN = 0x51 // extended
    const val INSERT = 0x52 // extended
    const val PRINT_SCREEN = 0x37 // extended
    const val MENU = 0x5D // extended
    const val CAPS_LOCK = 0x3A
    const val SCROLL_LOCK = 0x46

    /** F1..F12. */
    val F = intArrayOf(0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58)

    /** Which keys are extended (E0 prefix). */
    fun extended(scancode: Int): Boolean =
        scancode in setOf(WIN, DELETE, UP, DOWN, LEFT, RIGHT, HOME, END, PAGE_UP, PAGE_DOWN, INSERT, PRINT_SCREEN, MENU)

    private const val ROW1 = "1234567890-="
    private const val ROW1_SHIFTED = "!@#$%^&*()_+"
    private const val ROW2 = "qwertyuiop[]"
    private const val ROW2_SHIFTED = "QWERTYUIOP{}"
    private const val ROW3 = "asdfghjkl;'`"
    private const val ROW3_SHIFTED = "ASDFGHJKL:\"~"
    private const val ROW4 = "\\zxcvbnm,./"
    private const val ROW4_SHIFTED = "|ZXCVBNM<>?"

    // The scancodes of each row's keys, in the order of the strings above.
    private val ROW1_CODES = intArrayOf(0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D)
    private val ROW2_CODES = intArrayOf(0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B)
    private val ROW3_CODES = intArrayOf(0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29)
    private val ROW4_CODES = intArrayOf(0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35)

    /** The key and whether Shift is held for [c], or null if no key of the US layout types it. */
    fun forChar(c: Char): Pair<Int, Boolean>? {
        when (c) {
            ' ' -> return SPACE to false
            '\n' -> return ENTER to false
            '\t' -> return TAB to false
        }
        for ((plain, shifted, codes) in listOf(
            Triple(ROW1, ROW1_SHIFTED, ROW1_CODES),
            Triple(ROW2, ROW2_SHIFTED, ROW2_CODES),
            Triple(ROW3, ROW3_SHIFTED, ROW3_CODES),
            Triple(ROW4, ROW4_SHIFTED, ROW4_CODES),
        )) {
            val i = plain.indexOf(c)
            if (i >= 0) return codes[i] to false
            val j = shifted.indexOf(c)
            if (j >= 0) return codes[j] to true
        }
        return null
    }

    /**
     * A key of a keyboard attached to the phone (USB, Bluetooth) by its Android key code: the PC's scancode and whether
     * it is an extended one, or null for a key the PC has no counterpart of. Such keys go down and up as keys (not as
     * typed text): shortcuts (Ctrl+C) and held keys in games work, and the PC's own layout and input method decide
     * the characters.
     */
    fun forPhysical(code: Int, scanCode: Int = 0, backAsEsc: Boolean = false): Pair<Int, Boolean>? {
        // Some layouts translate Linux KEY_ESC (1) to Android Back. A keyboard that instead
        // emits a real Back needs an explicit choice. Never map synthetic navigation events.
        if (code == KeyEvent.KEYCODE_BACK && (scanCode == 1 || (scanCode > 0 && backAsEsc))) {
            return ESC to false
        }
        PHYSICAL[code]?.let { return it }
        return forKeyCode(code)?.let { it to extended(it) }
    }

    private val PHYSICAL: Map<Int, Pair<Int, Boolean>> = HashMap<Int, Pair<Int, Boolean>>().apply {
        // Letters A..Z in Android's order, then their set 1 scancodes.
        val letters = intArrayOf(
            0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32,
            0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
        )
        for (i in letters.indices) put(KeyEvent.KEYCODE_A + i, letters[i] to false)
        // Digits 0..9 (0 is the last key of the row).
        for (i in 1..9) put(KeyEvent.KEYCODE_0 + i, (0x01 + i) to false)
        put(KeyEvent.KEYCODE_0, 0x0B to false)
        put(KeyEvent.KEYCODE_MINUS, 0x0C to false)
        put(KeyEvent.KEYCODE_EQUALS, 0x0D to false)
        put(KeyEvent.KEYCODE_LEFT_BRACKET, 0x1A to false)
        put(KeyEvent.KEYCODE_RIGHT_BRACKET, 0x1B to false)
        put(KeyEvent.KEYCODE_BACKSLASH, 0x2B to false)
        put(KeyEvent.KEYCODE_SEMICOLON, 0x27 to false)
        put(KeyEvent.KEYCODE_APOSTROPHE, 0x28 to false)
        put(KeyEvent.KEYCODE_GRAVE, 0x29 to false)
        put(KeyEvent.KEYCODE_COMMA, 0x33 to false)
        put(KeyEvent.KEYCODE_PERIOD, 0x34 to false)
        put(KeyEvent.KEYCODE_SLASH, 0x35 to false)
        // The right-hand modifiers are their own keys.
        put(KeyEvent.KEYCODE_SHIFT_RIGHT, 0x36 to false)
        put(KeyEvent.KEYCODE_CTRL_RIGHT, CTRL to true)
        put(KeyEvent.KEYCODE_ALT_RIGHT, ALT to true)
        put(KeyEvent.KEYCODE_META_RIGHT, 0x5C to true)
        put(KeyEvent.KEYCODE_CAPS_LOCK, 0x3A to false)
        put(KeyEvent.KEYCODE_NUM_LOCK, 0x45 to false)
        put(KeyEvent.KEYCODE_SCROLL_LOCK, 0x46 to false)
        put(KeyEvent.KEYCODE_INSERT, 0x52 to true)
        put(KeyEvent.KEYCODE_SYSRQ, 0x37 to true)
        put(KeyEvent.KEYCODE_MENU, 0x5D to true)
        // The number pad.
        put(KeyEvent.KEYCODE_NUMPAD_0, 0x52 to false)
        val pad = intArrayOf(0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49)
        for (i in pad.indices) put(KeyEvent.KEYCODE_NUMPAD_1 + i, pad[i] to false)
        put(KeyEvent.KEYCODE_NUMPAD_DOT, 0x53 to false)
        put(KeyEvent.KEYCODE_NUMPAD_ADD, 0x4E to false)
        put(KeyEvent.KEYCODE_NUMPAD_SUBTRACT, 0x4A to false)
        put(KeyEvent.KEYCODE_NUMPAD_MULTIPLY, 0x37 to false)
        put(KeyEvent.KEYCODE_NUMPAD_DIVIDE, 0x35 to true)
        put(KeyEvent.KEYCODE_NUMPAD_ENTER, ENTER to true)
    }

    /** The scancode of an Android key code (a hardware keyboard, or the soft keyboard's own keys), or null. */
    fun forKeyCode(code: Int): Int? = when (code) {
        KeyEvent.KEYCODE_DEL -> BACKSPACE
        KeyEvent.KEYCODE_FORWARD_DEL -> DELETE
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> ENTER
        KeyEvent.KEYCODE_TAB -> TAB
        KeyEvent.KEYCODE_ESCAPE -> ESC
        KeyEvent.KEYCODE_SPACE -> SPACE
        KeyEvent.KEYCODE_DPAD_UP -> UP
        KeyEvent.KEYCODE_DPAD_DOWN -> DOWN
        KeyEvent.KEYCODE_DPAD_LEFT -> LEFT
        KeyEvent.KEYCODE_DPAD_RIGHT -> RIGHT
        KeyEvent.KEYCODE_MOVE_HOME -> HOME
        KeyEvent.KEYCODE_MOVE_END -> END
        KeyEvent.KEYCODE_PAGE_UP -> PAGE_UP
        KeyEvent.KEYCODE_PAGE_DOWN -> PAGE_DOWN
        KeyEvent.KEYCODE_SHIFT_LEFT, KeyEvent.KEYCODE_SHIFT_RIGHT -> SHIFT
        KeyEvent.KEYCODE_CTRL_LEFT, KeyEvent.KEYCODE_CTRL_RIGHT -> CTRL
        KeyEvent.KEYCODE_ALT_LEFT, KeyEvent.KEYCODE_ALT_RIGHT -> ALT
        KeyEvent.KEYCODE_META_LEFT, KeyEvent.KEYCODE_META_RIGHT -> WIN
        in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> F[code - KeyEvent.KEYCODE_F1]
        else -> null
    }
}
