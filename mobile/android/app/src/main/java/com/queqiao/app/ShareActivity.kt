package com.queqiao.app

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import kotlin.concurrent.thread

/**
 * Files shared from another app (the share sheet's "Send to PC") go to the PC of the open session, into its
 * Downloads\Queqiao folder, as a picked file does. They are opened here, while this activity holds the right to read
 * them, then it closes. Without a session it says to connect first.
 */
class ShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val uris = sharedUris(intent)
        val engine = Engine.get(this)
        val device = (engine.screen.value as? Screen.Session)?.device
        if (uris.isEmpty() || device == null || !engine.sessionOpen) {
            // Text shared (no document in it), or no session to send to.
            val why = if (uris.isEmpty()) R.string.files_share_not_file else R.string.files_share_none
            Toast.makeText(this, why, Toast.LENGTH_LONG).show()
            finish()
            return
        }
        Toast.makeText(this, getString(R.string.files_share_sending, device.name), Toast.LENGTH_SHORT).show()
        // Started now, while an activity of the app is on the screen (Android allows it only then): the transfer goes
        // on with the app in the background. Its progress replaces this once the core reports the transfer.
        FileTransferService.update(applicationContext, uris.size, -1)
        thread(name = "queqiao-share", isDaemon = true) {
            val files = engine.openFiles(uris)
            engine.sendOpened(files, "")
            if (files.length() == 0) FileTransferService.stop(applicationContext)
            runOnUiThread { finish() }
        }
    }

    companion object {
        /** The documents a share intent carries (one, or several). */
        @Suppress("DEPRECATION")
        fun sharedUris(intent: Intent?): List<Uri> {
            if (intent == null) return emptyList()
            return when (intent.action) {
                Intent.ACTION_SEND -> listOfNotNull(
                    if (Build.VERSION.SDK_INT >= 33) {
                        intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
                    } else {
                        intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)
                    },
                )
                Intent.ACTION_SEND_MULTIPLE -> (
                    if (Build.VERSION.SDK_INT >= 33) {
                        intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java)
                    } else {
                        intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)
                    }
                    ).orEmpty().filterNotNull()
                else -> emptyList()
            }
        }
    }
}
