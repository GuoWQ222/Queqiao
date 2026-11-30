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
 * Keeps the app running while files move (a foreground service of the data-sync kind
 * one for its transfers): out of the app, Android would otherwise stop or freeze it and the transfer with it. It shows
 * a quiet notification with the progress, and stops when the last transfer finishes or the session ends.
 */
class FileTransferService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            val notification = notification(this, count, percent)
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            } else {
                startForeground(NOTIFICATION, notification)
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

    /** Android 15's limit for data-sync services (6 hours a day): the transfer goes on only while the app is shown. */
    override fun onTimeout(startId: Int, fgsType: Int) {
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
        private const val CHANNEL = "file_transfers"
        private const val NOTIFICATION = 7
        @Volatile private var wanted = false
        @Volatile private var running = false
        @Volatile private var count = 0
        @Volatile private var percent = -1

        /**
         * Files on their way: [files] transfers, [done] percent of their bytes (-1: not known yet). Started the first
         * time (from the app on the screen: Android does not let a service start from the background), then only its
         * notification changes.
         */
        fun update(context: Context, files: Int, done: Int) {
            if (wanted && files == count && done == percent) return
            count = files
            percent = done
            if (!wanted || !running) {
                wanted = true
                try {
                    context.startForegroundService(Intent(context, FileTransferService::class.java))
                } catch (_: Exception) {
                    // Not allowed now (the app in the background): the transfer goes on while Android lets it.
                    wanted = false
                }
            } else {
                try {
                    context.getSystemService(NotificationManager::class.java)
                        ?.notify(NOTIFICATION, notification(context, files, done))
                } catch (_: Exception) {
                }
            }
        }

        /** No file on its way any more. */
        fun stop(context: Context) {
            if (!wanted) return
            wanted = false
            if (running) context.stopService(Intent(context, FileTransferService::class.java))
        }

        private fun notification(context: Context, files: Int, done: Int): Notification {
            val manager = context.getSystemService(NotificationManager::class.java)
            manager?.createNotificationChannel(
                NotificationChannel(
                    CHANNEL, context.getString(R.string.files_channel), NotificationManager.IMPORTANCE_LOW,
                ),
            )
            val open = PendingIntent.getActivity(
                context, 0,
                Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            return Notification.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.ic_transfer)
                .setContentTitle(context.getString(R.string.files_notification_title))
                .setContentText(context.resources.getQuantityString(R.plurals.files_notification_text, files, files))
                .setProgress(100, done.coerceAtLeast(0), done < 0)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(open)
                .build()
        }
    }
}
