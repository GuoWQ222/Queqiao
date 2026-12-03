package com.queqiao.app

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.drawable.Icon
import android.os.Build
import java.util.concurrent.atomic.AtomicInteger

/**
 * Security notices (a new device on the account, a device's new key, logged out by a password change elsewhere) as
 * the phone's own notifications (the user, 2026-12-03: "security notices go back to window, linux, android system's
 * notification ... You can redesign the UI for them to make it more pretty"): a channel of their own that pops up at
 * the top, the shield and Queqiao's gold, the magpie beside the heading, the whole text when expanded; a tap opens the
 * app. Nothing without the notification permission (asked for on the device list, Android 13+).
 */
object SecurityNotices {
    private const val CHANNEL = "security_notices"
    /** Each notice its own (the transfer notification is 7). */
    private val next = AtomicInteger(100)

    fun show(context: Context, title: String, text: String) {
        if (Build.VERSION.SDK_INT >= 33 &&
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        manager.createNotificationChannel(
            NotificationChannel(
                CHANNEL, context.getString(R.string.security_channel), NotificationManager.IMPORTANCE_HIGH,
            ).apply { description = context.getString(R.string.security_channel_about) },
        )
        val open = PendingIntent.getActivity(
            context, 1,
            Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_shield)
            .setLargeIcon(Icon.createWithResource(context, R.drawable.magpie))
            .setColor(GOLD)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setCategory(Notification.CATEGORY_STATUS)
            .setAutoCancel(true)
            .setContentIntent(open)
            .build()
        manager.notify(next.getAndIncrement(), notification)
    }

    /** Q.Gold (Theme.kt) as Android's colour. */
    private const val GOLD = 0xFFE3B45A.toInt()
}
