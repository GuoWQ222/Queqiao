package com.queqiao.app

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.concurrent.thread

/*
 * The session's file transfer screen: the PC's folders, from its places (drives, Desktop, Documents, Downloads) down;
 * files and folders chosen there come to the phone's Download/Queqiao; the phone's documents go up into the folder
 * shown (from the places: the PC's Downloads\Queqiao). The transfers list shows each with its progress, pause, cancel,
 * and opens what came.
 */

@Composable
fun FilesScreen(engine: Engine, device: Device, onClose: () -> Unit) {
    val context = LocalContext.current
    val listing by engine.listing.collectAsState()
    val jobs by engine.transfers.collectAsState()
    var tab by rememberSaveable { mutableStateOf(FilesTab.Pc) }
    var path by rememberSaveable { mutableStateOf("") }
    var selected by remember { mutableStateOf(setOf<String>()) }
    LaunchedEffect(Unit) { engine.listFolder(path) }
    fun go(to: String) {
        path = to
        selected = emptySet()
        engine.listFolder(to)
    }

    // Asked once each, with the first transfer that needs it: notifications (Android 13+: the progress outside the
    // app) and the storage permission (Android 10 and older: Download/Queqiao instead of the app's own folder).
    val prefs = remember { context.getSharedPreferences("files", Context.MODE_PRIVATE) }
    val notifyAsk = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {}
    fun askNotifications() {
        if (Build.VERSION.SDK_INT < 33 || prefs.getBoolean(ASKED_NOTIFICATIONS, false)) return
        if (context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) {
            return
        }
        prefs.edit().putBoolean(ASKED_NOTIFICATIONS, true).apply()
        notifyAsk.launch(Manifest.permission.POST_NOTIFICATIONS)
    }
    var waitingFetch by remember { mutableStateOf<List<String>>(emptyList()) }
    val storageAsk = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        val paths = waitingFetch
        waitingFetch = emptyList()
        thread(name = "queqiao-fetch", isDaemon = true) {
            engine.refreshFilesFolder()
            engine.fetch(paths)
        }
        askNotifications()
    }
    var uploadInto by remember { mutableStateOf("") }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isNotEmpty()) {
            engine.sendFiles(uris, uploadInto)
            tab = FilesTab.Transfers
            askNotifications()
        }
    }
    fun download() {
        val paths = selected.toList()
        selected = emptySet()
        tab = FilesTab.Transfers
        if (PhoneStorage.needsPermission(context) && !prefs.getBoolean(ASKED_STORAGE, false)) {
            prefs.edit().putBoolean(ASKED_STORAGE, true).apply()
            waitingFetch = paths
            storageAsk.launch(Manifest.permission.WRITE_EXTERNAL_STORAGE)
        } else {
            engine.fetch(paths)
            askNotifications()
        }
    }

    BackHandler {
        val shown = listing
        if (tab == FilesTab.Pc && shown != null && shown.path.isNotEmpty()) go(shown.parent) else onClose()
    }
    Column(
        Modifier
            .fillMaxSize()
            .background(Q.Night)
            .safeDrawingPadding()
            .testTag("files_screen"),
    ) {
        Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
            RoundIcon(QIcons.Close, stringResource(R.string.close), "files_close", onClose)
            Spacer(Modifier.width(8.dp))
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.files_title), color = Q.NightText, fontSize = 17.sp, fontWeight = FontWeight.Bold)
                Text(device.name, color = Q.NightMuted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        val going = jobs.count { !it.finished }
        Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            TabChip(stringResource(R.string.files_tab_pc), tab == FilesTab.Pc, "files_tab_pc", Modifier.weight(1f)) {
                tab = FilesTab.Pc
            }
            TabChip(
                if (going > 0) stringResource(R.string.files_tab_transfers_going, going) else stringResource(R.string.files_tab_transfers),
                tab == FilesTab.Transfers, "files_tab_transfers", Modifier.weight(1f),
            ) { tab = FilesTab.Transfers }
        }
        Spacer(Modifier.height(8.dp))
        when (tab) {
            FilesTab.Pc -> PcPane(
                listing = listing,
                selected = selected,
                onOpen = { go(it) },
                onToggle = { entry -> selected = if (entry in selected) selected - entry else selected + entry },
                onClear = { selected = emptySet() },
                onDownload = { download() },
                onUpload = {
                    uploadInto = listing?.path ?: ""
                    picker.launch(arrayOf("*/*"))
                },
                modifier = Modifier.weight(1f),
            )
            FilesTab.Transfers -> TransfersPane(engine, jobs, Modifier.weight(1f))
        }
    }
}

enum class FilesTab { Pc, Transfers }

private const val ASKED_NOTIFICATIONS = "asked_notifications"
private const val ASKED_STORAGE = "asked_storage"

@Composable
private fun PcPane(
    listing: RemoteListing?,
    selected: Set<String>,
    onOpen: (String) -> Unit,
    onToggle: (String) -> Unit,
    onClear: () -> Unit,
    onDownload: () -> Unit,
    onUpload: () -> Unit,
    modifier: Modifier,
) {
    Column(modifier.fillMaxWidth()) {
        // Where the list is: the folder's name and full path, and the way up.
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            if (listing != null && listing.path.isNotEmpty()) {
                RoundIcon(QIcons.ChevronLeft, stringResource(R.string.files_up), "files_up") { onOpen(listing.parent) }
                Spacer(Modifier.width(4.dp))
            }
            Column(Modifier.weight(1f).padding(horizontal = 6.dp)) {
                val here = listing?.path.orEmpty()
                Text(
                    if (here.isEmpty()) stringResource(R.string.files_places) else lastPart(here),
                    color = Q.NightText, fontSize = 15.sp, fontWeight = FontWeight.Bold, maxLines = 1,
                    overflow = TextOverflow.Ellipsis, modifier = Modifier.testTag("files_here"),
                )
                if (here.isNotEmpty()) {
                    Text(here, color = Q.NightMuted, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when {
                listing == null -> CircularProgressIndicator(color = Q.Gold, modifier = Modifier.align(Alignment.Center))
                listing.error.isNotEmpty() -> Note(stringResource(R.string.files_unreadable, listing.error))
                listing.entries.isEmpty() -> Note(stringResource(R.string.files_empty))
                else -> LazyColumn(Modifier.fillMaxSize().testTag("files_list")) {
                    items(listing.entries, key = { it.path }) { entry ->
                        // The places (drives, the person's folders) are gone into, not fetched whole.
                        val selectable = listing.path.isNotEmpty()
                        EntryRow(
                            entry, entry.path in selected, selectable,
                            onClick = { if (entry.isFile) onToggle(entry.path) else onOpen(entry.path) },
                            onToggle = { onToggle(entry.path) },
                        )
                    }
                }
            }
        }
        // What can be done here: the chosen ones to the phone, or the phone's files up into this folder.
        Column(Modifier.fillMaxWidth().background(Q.NightSelected).padding(12.dp)) {
            if (selected.isNotEmpty()) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        stringResource(R.string.files_selected, selected.size), color = Q.NightText, fontSize = 13.sp,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        stringResource(R.string.files_clear_selection), color = Q.Gold, fontSize = 13.sp,
                        fontWeight = FontWeight.Bold,
                        modifier = Modifier.clip(RoundedCornerShape(8.dp)).clickable(onClick = onClear)
                            .testTag("files_clear_selection").padding(8.dp),
                    )
                }
                Spacer(Modifier.height(6.dp))
                GoldButton(stringResource(R.string.files_download, selected.size), Modifier.fillMaxWidth().testTag("files_download")) {
                    onDownload()
                }
            } else {
                val into = listing?.path.orEmpty()
                Text(
                    if (into.isEmpty()) stringResource(R.string.files_upload_downloads) else stringResource(R.string.files_upload_into, lastPart(into)),
                    color = Q.NightMuted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                Spacer(Modifier.height(6.dp))
                GoldButton(
                    stringResource(R.string.files_upload), Modifier.fillMaxWidth().testTag("files_upload"),
                    enabled = listing != null && listing.error.isEmpty(),
                ) { onUpload() }
            }
        }
    }
}

@Composable
private fun EntryRow(entry: RemoteEntry, chosen: Boolean, selectable: Boolean, onClick: () -> Unit, onToggle: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .background(if (chosen) Q.NightSelected else Q.Night)
            .clickable(onClick = onClick)
            .testTag("file_row:${entry.label}")
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val icon = when (entry.kind) {
            "file" -> QIcons.File
            "drive" -> QIcons.Drive
            else -> QIcons.Folder
        }
        Icon(icon, null, tint = if (entry.isFile) Q.NightText else Q.Gold, modifier = Modifier.size(24.dp))
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(entry.label, color = Q.NightText, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val details = listOfNotNull(
                if (entry.isFile) PhoneStorage.sizeText(entry.size) else null,
                if (entry.modified > 0) dateText(entry.modified) else null,
            ).joinToString(" · ")
            if (details.isNotEmpty()) Text(details, color = Q.NightMuted, fontSize = 11.sp)
        }
        if (selectable) {
            Box(
                Modifier
                    .size(40.dp)
                    .clip(CircleShape)
                    .clickable(onClick = onToggle)
                    .testTag("file_pick:${entry.label}"),
                contentAlignment = Alignment.Center,
            ) {
                Box(
                    Modifier
                        .size(22.dp)
                        .clip(CircleShape)
                        .background(if (chosen) Q.Gold else Q.Night)
                        .border(1.5.dp, if (chosen) Q.Gold else Q.NightMuted, CircleShape),
                    contentAlignment = Alignment.Center,
                ) {
                    if (chosen) Icon(QIcons.Check, null, tint = Q.OnGold, modifier = Modifier.size(16.dp))
                }
            }
        } else if (!entry.isFile) {
            Icon(QIcons.ChevronRight, null, tint = Q.NightMuted, modifier = Modifier.size(20.dp))
        }
    }
}

@Composable
private fun TransfersPane(engine: Engine, jobs: List<TransferJob>, modifier: Modifier) {
    val context = LocalContext.current
    Column(modifier.fillMaxWidth()) {
        Text(
            stringResource(R.string.files_saved_to, PhoneStorage.describe(context, engine.receiveFolder)),
            color = Q.NightMuted, fontSize = 12.sp, modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp)
                .testTag("files_saved_to"),
        )
        if (jobs.isEmpty()) {
            Box(Modifier.weight(1f).fillMaxWidth()) { Note(stringResource(R.string.files_none)) }
        } else {
            LazyColumn(Modifier.weight(1f).fillMaxWidth().testTag("transfers")) {
                items(jobs.reversed(), key = { it.id }) { job -> JobRow(engine, job) }
            }
        }
        if (jobs.any { it.finished }) {
            Text(
                stringResource(R.string.files_clear_finished), color = Q.Gold, fontSize = 13.sp, fontWeight = FontWeight.Bold,
                modifier = Modifier.align(Alignment.End).padding(8.dp).clip(RoundedCornerShape(8.dp))
                    .clickable { engine.clearTransfers() }.testTag("files_clear_finished").padding(8.dp),
            )
        }
    }
}

@Composable
private fun JobRow(engine: Engine, job: TransferJob) {
    val context = LocalContext.current
    Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp).testTag("transfer:${job.name}")) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(
                if (job.sending) QIcons.Upload else QIcons.Download, null,
                tint = if (job.state == "failed") Q.Danger else Q.Gold, modifier = Modifier.size(22.dp),
            )
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(job.name, color = Q.NightText, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(
                    jobLine(context, job), color = if (job.state == "failed") Q.Danger else Q.NightMuted, fontSize = 11.sp,
                    maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.testTag("transfer_state:${job.name}"),
                )
            }
            if (!job.finished && job.canPause) {
                val paused = job.state == "paused"
                RoundIcon(
                    if (paused) QIcons.Play else QIcons.Pause,
                    stringResource(if (paused) R.string.files_resume else R.string.files_pause), "transfer_pause:${job.name}",
                ) { engine.pauseTransfer(job.id, !paused) }
            }
            if (!job.finished) {
                RoundIcon(QIcons.Close, stringResource(R.string.files_cancel), "transfer_cancel:${job.name}") {
                    engine.cancelTransfer(job.id)
                }
            }
            val arrived = job.arrived
            if (job.state == "done" && !job.sending && arrived != null && java.io.File(arrived).isFile) {
                Text(
                    stringResource(R.string.files_open), color = Q.Gold, fontSize = 13.sp, fontWeight = FontWeight.Bold,
                    modifier = Modifier.clip(RoundedCornerShape(8.dp)).clickable {
                        if (!PhoneStorage.open(context, arrived)) {
                            android.widget.Toast.makeText(context, R.string.files_no_app, android.widget.Toast.LENGTH_SHORT).show()
                        }
                    }.testTag("transfer_open:${job.name}").padding(8.dp),
                )
            }
        }
        if (!job.finished) {
            Spacer(Modifier.height(6.dp))
            LinearProgressIndicator(
                progress = { job.fraction }, color = Q.Gold, trackColor = Q.NightChip,
                modifier = Modifier.fillMaxWidth().height(4.dp).clip(RoundedCornerShape(2.dp)),
            )
        }
    }
}

/** The destination runs the space check. A download fails here, an upload on the PC. */
internal fun storageFailureText(job: TransferJob): Int? = when {
    !job.storageFull -> null
    job.sending -> R.string.files_no_space_pc
    else -> R.string.files_no_space_here
}

/** A job's line: its progress while it goes, else how it ended. */
fun jobLine(context: Context, job: TransferJob): String {
    val sizes = if (job.bytes > 0) {
        context.getString(R.string.files_size_of, PhoneStorage.sizeText(job.bytesDone), PhoneStorage.sizeText(job.bytes))
    } else {
        ""
    }
    val files = if (job.files > 1) context.resources.getQuantityString(R.plurals.files_count, job.files, job.filesDone, job.files) else ""
    return when (job.state) {
        "done" -> listOf(context.getString(R.string.files_done), PhoneStorage.sizeText(job.bytes), files)
            .filter { it.isNotEmpty() }.joinToString(" · ")
        "failed" -> {
            val reason = storageFailureText(job)?.let { context.getString(it) } ?: job.reason
            context.getString(R.string.files_failed, reason)
        }
        "cancelled" -> context.getString(R.string.files_cancelled)
        "paused" -> listOf(context.getString(R.string.files_paused), sizes, files).filter { it.isNotEmpty() }.joinToString(" · ")
        "waiting" -> context.getString(R.string.files_waiting)
        else -> listOf(sizes, files).filter { it.isNotEmpty() }.joinToString(" · ")
    }
}

/** The last part of a PC path ("C:\Users\me\Desktop" -> "Desktop", "C:\" -> "C:"), as the core's browse::last_part. */
fun lastPart(path: String): String {
    val trimmed = path.trimEnd('/', '\\')
    if (trimmed.isEmpty()) return path
    val at = trimmed.lastIndexOfAny(charArrayOf('/', '\\'))
    return if (at >= 0 && at + 1 < trimmed.length) trimmed.substring(at + 1) else trimmed
}

private fun dateText(seconds: Long): String =
    java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.SHORT, java.text.DateFormat.SHORT)
        .format(java.util.Date(seconds * 1000))

@Composable
private fun Note(text: String) {
    Text(text, color = Q.NightMuted, fontSize = 14.sp, modifier = Modifier.padding(24.dp).testTag("files_note"))
}

@Composable
private fun TabChip(label: String, on: Boolean, tag: String, modifier: Modifier, onClick: () -> Unit) {
    Box(
        modifier
            .clip(RoundedCornerShape(10.dp))
            .background(if (on) Q.NightSelected else Q.NightChip)
            .border(1.dp, if (on) Q.Gold else Q.NightChip, RoundedCornerShape(10.dp))
            .clickable(onClick = onClick)
            .testTag(tag)
            .padding(vertical = 9.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, color = if (on) Q.Gold else Q.NightText, fontSize = 13.sp, fontWeight = FontWeight.Bold, maxLines = 1)
    }
}

@Composable
private fun RoundIcon(icon: ImageVector, description: String, tag: String, onClick: () -> Unit) {
    Box(
        Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onClick).testTag(tag),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, description, tint = Q.NightText, modifier = Modifier.size(22.dp))
    }
}
