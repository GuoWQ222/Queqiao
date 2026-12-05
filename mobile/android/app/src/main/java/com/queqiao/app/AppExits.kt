package com.queqiao.app

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import android.util.Log
import androidx.annotation.StringRes

/**
 * How the app's last run ended, as Android keeps it (Android 11 and later): to tell a person why a session went, and
 * into logcat for a report. Only endings that were not the person's: a crash in the app's code or in native code it
 * runs (the core, a decoder's or a GPU's library), the app not responding, Android closing it for memory.
 */
object AppExits {
    private const val TAG = "QueqiaoExits"

    /**
     * How a run of the app ended at [sinceMs] (wall clock) or later, the earliest such ending that was not the
     * person's; null if none (or before Android 11).
     */
    @StringRes
    fun since(context: Context, sinceMs: Long): Int? {
        if (Build.VERSION.SDK_INT < 30 || sinceMs <= 0) return null
        val exits = try {
            context.getSystemService(ActivityManager::class.java)
                ?.getHistoricalProcessExitReasons(context.packageName, 0, LOOKED_AT)
                .orEmpty()
        } catch (e: Exception) {
            emptyList()
        }
        // Android lists the newest first: the earliest since the time is what that time brought.
        return exits.filter { it.timestamp >= sinceMs }.reversed().firstNotNullOfOrNull { exit ->
            Log.w(TAG, "a run ended at ${exit.timestamp}: reason ${exit.reason}, ${exit.description}")
            when (exit.reason) {
                ApplicationExitInfo.REASON_CRASH -> R.string.exit_crash
                ApplicationExitInfo.REASON_CRASH_NATIVE -> R.string.exit_crash_native
                ApplicationExitInfo.REASON_ANR -> R.string.exit_anr
                ApplicationExitInfo.REASON_LOW_MEMORY -> R.string.exit_memory
                else -> null
            }
        }
    }

    /** The app's most recent endings looked at. */
    private const val LOOKED_AT = 8
}
