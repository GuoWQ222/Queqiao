package com.queqiao.app

import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build

/**
 * Wi-Fi kept out of power save while a session is in front. Left to itself, Android lets the Wi-Fi chip doze between
 * the router's beacons: a phone or tablet that mostly receives, as it does while it shows a PC, then gets its packets
 * in bursts, some held a few hundred milliseconds, and the delay swings between low and high on a network that is
 * fast otherwise (a user's tablet on the same Wi-Fi as the PC, 2026-12-04: choppy, the delay never steady).
 *
 * Android 10 and later: a low-latency Wi-Fi lock, which the system applies only while the app is in front with the
 * screen on (power save off, and the chip's own low-latency mode where it has one). Android 8 and 9: the
 * high-performance lock, which keeps power save off; [hold] lets it go whenever the session leaves the screen, so the
 * battery is spared then. Without Wi-Fi (mobile data, Ethernet) the lock does nothing.
 */
class WifiLatency(context: Context) {
    private val lock: WifiManager.WifiLock? =
        (context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager)?.let { wifi ->
            @Suppress("DEPRECATION")
            val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                WifiManager.WIFI_MODE_FULL_LOW_LATENCY
            } else {
                WifiManager.WIFI_MODE_FULL_HIGH_PERF
            }
            runCatching { wifi.createWifiLock(mode, "Queqiao:session").apply { setReferenceCounted(false) } }.getOrNull()
        }

    /** Held while the session is in front ([on]), let go when it leaves the screen or ends. */
    fun hold(on: Boolean) {
        val lock = lock ?: return
        runCatching {
            if (on && !lock.isHeld) lock.acquire()
            if (!on && lock.isHeld) lock.release()
        }
    }
}
