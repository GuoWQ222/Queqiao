package com.queqiao.app

import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.viewinterop.AndroidView
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeNotNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Use the emulator's physical keyboard id. Injected system Back has a virtual id and must stay local. */
@RunWith(AndroidJUnit4::class)
class SessionKeyboardTest {
    @get:Rule val rule = createAndroidComposeRule<ComponentActivity>()

    @Test fun pictureInAlreadyFocusedWindowTakesPhysicalKeysAndReleasesThemForLocalUi() {
        val keyboard = InputDevice.getDeviceIds().asSequence().mapNotNull { InputDevice.getDevice(it) }.firstOrNull {
            !it.isVirtual && it.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC &&
                it.supportsSource(InputDevice.SOURCE_KEYBOARD)
        }
        assumeNotNull(keyboard)
        val activity = rule.activity
        rule.waitUntil(5_000) { activity.hasWindowFocus() }
        lateinit var view: SessionView
        rule.setContent {
            AndroidView(factory = {
                SessionView(it, Engine.get(it)).also { picture ->
                    view = picture
                    picture.keyboardActive = true
                }
            })
        }
        fun press(code: Int, scan: Int, down: Boolean, meta: Int = 0): KeyEvent {
            val now = SystemClock.uptimeMillis()
            return KeyEvent(now, now, if (down) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP,
                code, 0, meta, keyboard!!.id, scan, 0, InputDevice.SOURCE_KEYBOARD)
        }
        rule.runOnIdle {
            assertTrue(view.isFocused && view.hasWindowFocus())
            val meta = KeyEvent.META_META_ON or KeyEvent.META_META_LEFT_ON
            assertTrue(KeyboardFilter.take(press(KeyEvent.KEYCODE_META_LEFT, 125, true, meta)))
            assertTrue(KeyboardFilter.take(press(KeyEvent.KEYCODE_TAB, 15, true, meta)))
            assertTrue(KeyboardFilter.take(press(KeyEvent.KEYCODE_TAB, 15, false, meta)))
            assertTrue(KeyboardFilter.take(press(KeyEvent.KEYCODE_META_LEFT, 125, false)))
            for (down in listOf(true, false)) {
                assertTrue(activity.dispatchKeyEvent(press(KeyEvent.KEYCODE_BACK, 1, down)))
                assertFalse(KeyboardFilter.take(press(KeyEvent.KEYCODE_BACK, 158, down)))
            }
            view.keyboardBackAsEsc = true
            for (down in listOf(true, false)) {
                assertTrue(KeyboardFilter.take(press(KeyEvent.KEYCODE_BACK, 158, down)))
                assertFalse(KeyboardFilter.take(KeyEvent(if (down) 0 else 1, KeyEvent.KEYCODE_BACK)))
            }
            view.keyboardActive = false
            assertFalse(KeyboardFilter.take(press(KeyEvent.KEYCODE_ESCAPE, 1, true)))
            view.keyboardActive = true
            assertTrue(KeyboardFilter.take(press(KeyEvent.KEYCODE_ESCAPE, 1, true)))
            assertTrue(KeyboardFilter.take(press(KeyEvent.KEYCODE_ESCAPE, 1, false)))
        }
    }
}
