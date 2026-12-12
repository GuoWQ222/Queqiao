package com.queqiao.app

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.AccessibilityServiceInfo
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.provider.Settings
import android.view.KeyEvent
import android.view.accessibility.AccessibilityEvent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * "Queqiao keyboard", an accessibility service the person may turn on (Settings, Accessibility): a keyboard attached
 * to the phone can then send shortcuts Android would otherwise handle before the app sees them.
 * The system decides which events are available to the service.
 *
 * Android asks an accessibility service that filters keys before its own shortcuts. This one asks only while a
 * session's picture has the focus ([KeyboardFilter.enter]) and then takes only what that picture takes
 * ([SessionView.hardwareKey]: a real keyboard's keys that the PC has, a mouse's side buttons); the volume and power
 * keys, the phone's own buttons and everything outside a session go on as always. It reads nothing on the screen
 * (no window content, no events) and keeps nothing.
 */
class KeyboardService : AccessibilityService() {
    override fun onServiceConnected() {
        super.onServiceConnected()
        connected = this
        KeyboardFilter.update()
    }

    override fun onUnbind(intent: Intent?): Boolean {
        if (connected === this) connected = null
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        if (connected === this) connected = null
        super.onDestroy()
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {}

    override fun onInterrupt() {}

    override fun onKeyEvent(event: KeyEvent): Boolean = KeyboardFilter.take(event)

    /** Keys asked for (a session's picture has the focus) or not: Android then passes them by without a detour. */
    fun filter(on: Boolean) {
        val info = serviceInfo ?: return
        val flag = AccessibilityServiceInfo.FLAG_REQUEST_FILTER_KEY_EVENTS
        val flags = if (on) info.flags or flag else info.flags and flag.inv()
        if (flags == info.flags) return
        info.flags = flags
        serviceInfo = info
    }

    companion object {
        /** The service while Android has it running (turned on in the settings). Main thread only. */
        var connected by mutableStateOf<KeyboardService?>(null)
            private set

        /** Turned on in the phone's accessibility settings (running or not yet). */
        fun turnedOn(context: Context): Boolean {
            val name = ComponentName(context, KeyboardService::class.java)
            val on = Settings.Secure.getString(context.contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES)
            return on?.split(':')?.any { ComponentName.unflattenFromString(it) == name } == true
        }

        /** The phone's accessibility settings, where the person turns it on or off. */
        fun openSettings(context: Context) {
            try {
                context.startActivity(
                    Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                )
            } catch (_: Exception) {
            }
        }
    }
}

/**
 * Which session picture takes a keyboard's keys from [KeyboardService]: the one whose window has the focus. Main
 * thread only (the service's callbacks come there too).
 */
object KeyboardFilter {
    private var front: SessionView? = null

    fun enter(view: SessionView) {
        front = view
        update()
    }

    fun leave(view: SessionView) {
        if (front === view) front = null
        update()
    }

    /** The service asks for keys while a session's picture has the focus, and only then. */
    fun update() {
        KeyboardService.connected?.filter(front != null)
    }

    /** A key from the service: true when the picture took it for that PC (Android and the app then never see it). */
    fun take(event: KeyEvent): Boolean {
        val view = front ?: return false
        if (!view.isAttachedToWindow || !view.isShown || !view.hasWindowFocus() || !view.isFocused) return false
        return view.hardwareKey(event)
    }
}
