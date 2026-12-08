package com.queqiao.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder

/**
 * Keeps a session going while the app is out of sight: a foreground service of the connected-device kind (the PC is
 * the device) for as long as the session lasts. Leaving the app pauses the session (no pictures; the PC's sound only
 * if the person keeps it) and the session waits for the app's return; but Android freezes an app in the background
 * that has no such service, Xiaomi's HyperOS within seconds, and the phone then answered nothing: the PC ended the
 * session 40 s later (a user's tablet, 2026-12-04: six sessions of seventeen ended so, each about 5 s after the app
 * left the screen). Its quiet notification names the PC, goes back to the session when tapped and has Disconnect;
 * taking the app out of the recent apps ends the session. Where the person let Queqiao use the microphone it is a
 * microphone service too: the phone's microphone goes on to the PC with the app out of sight (Android 11 and later
 * give an app in the background silence otherwise); allowed during a session, it is told so ([microphone]).
 */
class SessionService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == DISCONNECT) {
            // The notification's Disconnect: as the session's own (back to the device list, this service stopped).
            Engine.get(applicationContext).disconnect()
            return START_NOT_STICKY
        }
        try {
            val notification = notification(this, pc)
            when {
                Build.VERSION.SDK_INT >= 30 && MicRecorder.granted(this) -> try {
                    startForeground(
                        NOTIFICATION, notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE,
                    )
                } catch (_: Exception) {
                    // Not as a microphone service (Android refuses one started with the app out of sight): as before.
                    startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
                }
                Build.VERSION.SDK_INT >= 29 ->
                    startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
                else -> startForeground(NOTIFICATION, notification)
            }
            running = true
        } catch (_: Exception) {
            stopSelf()
            return START_NOT_STICKY
        }
        // Stopped while it was starting (Android needs startForeground first): it goes now.
        if (!wanted) quit()
        return START_NOT_STICKY
    }

    /** The app taken out of the recent apps: the session ends with it, not left on out of sight. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        if (wanted) Engine.get(applicationContext).disconnect()
        quit()
    }

    override fun onDestroy() {
        running = false
        super.onDestroy()
    }

    private fun quit() {
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
        running = false
    }

    companion object {
        private const val CHANNEL = "sessions"
        private const val NOTIFICATION = 8
        private const val DISCONNECT = "com.queqiao.app.DISCONNECT"
        @Volatile private var wanted = false
        @Volatile private var running = false
        @Volatile private var pc = ""

        /**
         * A session with [name] begins (or goes on with another PC). Started from the app on the screen (a connect is
         * a tap there): Android does not let a service start from the background, and then the session goes on only
         * while Android lets the app run.
         */
        fun start(context: Context, name: String) {
            if (wanted && running && name == pc) return
            pc = name
            if (wanted && running) {
                try {
                    context.getSystemService(NotificationManager::class.java)
                        ?.notify(NOTIFICATION, notification(context, name))
                } catch (_: Exception) {
                }
                return
            }
            wanted = true
            try {
                context.startForegroundService(Intent(context, SessionService::class.java))
            } catch (_: Exception) {
                wanted = false
            }
        }

        /**
         * The person let Queqiao use the microphone during a session (the app on the screen): the service becomes a
         * microphone service too, so the microphone goes on with the app out of sight.
         */
        fun microphone(context: Context) {
            if (!wanted || !running || Build.VERSION.SDK_INT < 30) return
            try {
                context.startForegroundService(Intent(context, SessionService::class.java))
            } catch (_: Exception) {
            }
        }

        /** The session is over (ended, failed, or the PC is busy with another device). */
        fun stop(context: Context) {
            if (!wanted) return
            wanted = false
            if (running) context.stopService(Intent(context, SessionService::class.java))
        }

        private fun notification(context: Context, name: String): Notification {
            val manager = context.getSystemService(NotificationManager::class.java)
            manager?.createNotificationChannel(
                NotificationChannel(
                    CHANNEL, context.getString(R.string.session_channel), NotificationManager.IMPORTANCE_LOW,
                ),
            )
            val open = PendingIntent.getActivity(
                context, 0,
                Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val disconnect = PendingIntent.getService(
                context, 1,
                Intent(context, SessionService::class.java).setAction(DISCONNECT),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            return Notification.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.ic_session)
                .setContentTitle(context.getString(R.string.session_notification_title, name))
                .setContentText(context.getString(R.string.session_notification_text))
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(open)
                .addAction(
                    Notification.Action.Builder(null, context.getString(R.string.disconnect), disconnect).build(),
                )
                .build()
        }
    }
}
