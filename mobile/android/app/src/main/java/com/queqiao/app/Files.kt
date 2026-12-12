package com.queqiao.app

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/*
 * Files between the phone and the PC (the core's files.rs): the PC's folders listed, its files and folders fetched to
 * the phone, the phone's documents sent to it; the transfers as the core reports them. The phone never lets the PC
 * into its own storage.
 */

/** One transfer as the core reports it: a file or folder sent or fetched, and how far it got. */
data class TransferJob(
    val id: Int,
    val name: String,
    /** The phone sends it (false: it comes to the phone). */
    val sending: Boolean,
    val files: Int,
    val filesDone: Int,
    val bytes: Long,
    val bytesDone: Long,
    /** waiting, going, paused, done, failed, cancelled. */
    val state: String,
    val reason: String,
    /** Received: the file, or the folder it came in, on the phone. */
    val arrived: String?,
    val canPause: Boolean,
    val storageFull: Boolean = false,
) {
    val finished: Boolean get() = state == "done" || state == "failed" || state == "cancelled"

    /** 0..1 of the bytes (a finished job without bytes counts whole). */
    val fraction: Float
        get() = when {
            bytes > 0 -> (bytesDone.toFloat() / bytes).coerceIn(0f, 1f)
            state == "done" -> 1f
            else -> 0f
        }

    companion object {
        fun of(o: JSONObject) = TransferJob(
            id = o.optInt("id"),
            name = o.optString("name"),
            sending = o.optBoolean("sending"),
            files = o.optInt("files"),
            filesDone = o.optInt("files_done"),
            bytes = o.optLong("bytes"),
            bytesDone = o.optLong("bytes_done"),
            state = o.optString("state"),
            reason = o.optString("reason"),
            arrived = if (o.isNull("arrived")) null else o.optString("arrived").ifEmpty { null },
            canPause = o.optBoolean("can_pause"),
            storageFull = o.optBoolean("storage_full"),
        )

        fun listOf(array: JSONArray): List<TransferJob> = (0 until array.length()).map { of(array.getJSONObject(it)) }
    }
}

/** One entry of a PC folder: its full path there (to list or fetch it) and what to show. */
data class RemoteEntry(
    val name: String,
    val path: String,
    val label: String,
    /** file, folder, drive (C:\, /), place (Desktop, Documents, ...). */
    val kind: String,
    val size: Long,
    /** Seconds since 1970, 0 when unknown. */
    val modified: Long,
) {
    val isFile: Boolean get() = kind == "file"
}

/** A PC folder as listed ("" : its places); `error` says why it could not be read. */
data class RemoteListing(val path: String, val parent: String, val error: String, val entries: List<RemoteEntry>) {
    companion object {
        fun of(o: JSONObject): RemoteListing {
            val list = o.optJSONArray("entries") ?: JSONArray()
            return RemoteListing(
                path = o.optString("path"),
                parent = o.optString("parent"),
                error = o.optString("error"),
                entries = (0 until list.length()).map {
                    val e = list.getJSONObject(it)
                    RemoteEntry(
                        e.optString("name"), e.optString("path"), e.optString("label").ifEmpty { e.optString("name") },
                        e.optString("kind"), e.optLong("size"), e.optLong("modified"),
                    )
                },
            )
        }
    }
}

/** Where files from the PC go on the phone, and the phone's documents opened for the core. */
object PhoneStorage {
    /** Download/Queqiao in the phone's shared storage: the Files app shows it. */
    fun sharedFolder(): File =
        File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "Queqiao")

    /** The app's own folder (Android/data/<app>/files/Download/Queqiao): no permission needed, removed with the app. */
    fun ownFolder(context: Context): File =
        File(context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: context.filesDir, "Queqiao")

    /**
     * Android 10 and older need the storage permission for the shared folder (asked when the person first fetches a
     * file); 11 and later let an app make its own files in Download by path.
     */
    fun needsPermission(context: Context): Boolean =
        Build.VERSION.SDK_INT < 30 &&
            context.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED

    /**
     * The folder received files go into: the shared one where the app can make, rename and remove a file in it (the
     * core writes "name.queqiao-part", then renames it), tried once; else the app's own.
     */
    fun receiveFolder(context: Context): File {
        if (!needsPermission(context) && writable(sharedFolder())) return sharedFolder()
        return ownFolder(context).apply { mkdirs() }
    }

    /** Whether a file can be made in [folder], renamed and removed (as the core does with each file it receives). */
    fun writable(folder: File): Boolean = try {
        folder.mkdirs()
        val part = File(folder, ".queqiao-check-${android.os.Process.myPid()}.queqiao-part")
        val whole = File(folder, ".queqiao-check-${android.os.Process.myPid()}.txt")
        part.writeText("check")
        val renamed = part.renameTo(whole)
        val ok = renamed && whole.readText() == "check"
        part.delete()
        whole.delete()
        ok
    } catch (_: Exception) {
        false
    }

    /** How the folder reads to the person: "Download/Queqiao" for the shared one. */
    fun describe(context: Context, folder: File): String {
        val root = Environment.getExternalStorageDirectory().absolutePath
        return folder.absolutePath.removePrefix("$root/").ifEmpty { folder.absolutePath }
    }

    /** A document's name as the picker shows it. */
    fun displayName(resolver: ContentResolver, uri: Uri): String? = try {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) cursor.getString(0) else null
        }
    } catch (_: Exception) {
        null
    }

    /**
     * A picked document opened for the core: its descriptor (detached: the core owns it and closes it when sent) and
     * its name. A document the provider streams (a cloud one: no size before it ends) is copied to the app's cache
     * first and removed from there at once (the open descriptor keeps it until sent). Null when it cannot be opened.
     */
    fun openForCore(context: Context, uri: Uri): Pair<Int, String>? {
        if (!fromOtherApp(context, uri)) return null
        val resolver = context.contentResolver
        val name = (displayName(resolver, uri) ?: uri.lastPathSegment ?: "file").substringAfterLast('/')
        return try {
            val opened = resolver.openFileDescriptor(uri, "r") ?: return null
            if (opened.statSize >= 0) return opened.detachFd() to name
            val copy = File.createTempFile("send", null, context.cacheDir)
            try {
                ParcelFileDescriptor.AutoCloseInputStream(opened).use { input ->
                    copy.outputStream().use { input.copyTo(it) }
                }
                ParcelFileDescriptor.open(copy, ParcelFileDescriptor.MODE_READ_ONLY).detachFd() to name
            } finally {
                copy.delete()
            }
        } catch (_: Exception) {
            null
        }
    }

    /**
     * A document another app offers (a content:// one, not of this app's own provider). A file:// path or this app's
     * provider would let any app make Queqiao send its own files (the saved login) to the PC through the share sheet.
     */
    fun fromOtherApp(context: Context, uri: Uri): Boolean =
        uri.scheme == ContentResolver.SCHEME_CONTENT && uri.authority != "${context.packageName}.files"

    /** Opens a received file in an app that shows it; false when no app does (or it is gone). */
    fun open(context: Context, path: String): Boolean {
        val file = File(path)
        if (!file.isFile) return false
        return try {
            val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", file)
            val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "*/*"
            context.startActivity(
                Intent(Intent.ACTION_VIEW).setDataAndType(uri, type)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK),
            )
            true
        } catch (_: ActivityNotFoundException) {
            false
        } catch (_: IllegalArgumentException) {
            false
        }
    }

    /** A size as people read it: 950 B, 12.3 KB, 4.5 MB, 1.20 GB. */
    fun sizeText(bytes: Long): String = when {
        bytes < 1000 -> "$bytes B"
        bytes < 1_000_000 -> String.format(java.util.Locale.ROOT, "%.1f KB", bytes / 1e3)
        bytes < 1_000_000_000 -> String.format(java.util.Locale.ROOT, "%.1f MB", bytes / 1e6)
        else -> String.format(java.util.Locale.ROOT, "%.2f GB", bytes / 1e9)
    }
}
