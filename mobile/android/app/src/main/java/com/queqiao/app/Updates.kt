package com.queqiao.app

import android.app.PendingIntent
import android.content.ActivityNotFoundException
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.IntentCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.net.ConnectException
import java.net.HttpURLConnection
import java.net.SocketTimeoutException
import java.net.URL
import java.net.UnknownHostException
import java.security.MessageDigest
import kotlin.concurrent.thread
import kotlin.math.cos
import kotlin.math.sin
import kotlin.random.Random

/** A later version the feed offers, as the core verified it (Core.checkUpdate): where its APK is and what it must be. */
data class UpdateOffer(
    val version: String,
    val notes: String,
    val installer: String,
    val size: Long,
    val sha256: String,
    val url: String,
)

/** Where "Check for updates" is: each state is a page of the update screen (UpdatePage). */
sealed interface UpdateState {
    data object Idle : UpdateState
    data object Checking : UpdateState
    data class Found(val offer: UpdateOffer) : UpdateState
    /** Android lets this app install apps only once the person allows it ("Install unknown apps"). */
    data class MayNotInstall(val offer: UpdateOffer) : UpdateState
    /** [done] bytes of the APK so far, [perSecond] over the last second. */
    data class Downloading(val offer: UpdateOffer, val done: Long, val perSecond: Long) : UpdateState {
        val fraction: Float get() = if (offer.size > 0) (done.toFloat() / offer.size).coerceIn(0f, 1f) else 0f
    }
    data class Verifying(val offer: UpdateOffer) : UpdateState
    /** Handed to Android: [confirm] is its Install dialog, to be shown (null: shown, or not asked for yet). */
    data class Installing(val version: String, val confirm: Intent? = null) : UpdateState
    data class Installed(val version: String) : UpdateState
    data class UpToDate(val version: String) : UpdateState
    data class Failed(val message: String) : UpdateState
}

/**
 * "Check for updates" in a build that updates itself (BuildConfig.SELF_UPDATE; Google Play updates its own build):
 * the APK's manifest and signature from the update feed (Core.updateFeed), checked by the core as the desktops check
 * theirs (the release key, no older than the newest manifest seen, a later version); then, when the person asks, the
 * APK from the address the core gives, its size and SHA-256 checked against the manifest, and Android's
 * PackageInstaller, which always asks the person to confirm. Downloads are HTTPS only (redirects too), limited in size
 * and time, on a thread of their own. Each check is a job: closing the page or a new check ends the one before (its
 * results are dropped and its download stops at its next read).
 */
object Updates {
    private const val MANIFEST = "queqiao-update-apk.json"
    private const val PREFS = "updates"
    /** When the newest manifest seen was published (Unix seconds): kept, never lowered. */
    private const val NEWEST_SEEN = "newest_seen"
    private const val SMALL = 64L * 1024
    private const val SMALL_TIME_MS = 60_000L
    private const val APK_TIME_MS = 30 * 60_000L
    private const val JOB = "com.queqiao.app.update.JOB"
    private const val VERSION = "com.queqiao.app.update.VERSION"

    private val _state = MutableStateFlow<UpdateState>(UpdateState.Idle)
    val state: StateFlow<UpdateState> = _state
    private val lock = Any()
    private var job = 0

    private class Cancelled : Exception()

    /** Sets [next] if job [mine] is still the one going. */
    private fun set(mine: Int, next: UpdateState) = synchronized(lock) { if (mine == job) _state.value = next }

    private fun live(mine: Int) = synchronized(lock) { mine == job }

    fun check(context: Context) {
        val app = context.applicationContext
        val mine = synchronized(lock) {
            job += 1
            _state.value = UpdateState.Checking
            job
        }
        work(app, mine) { find(app, mine) }
    }

    /** "Download and install" on the Found page (or the one-more-step page once allowed). */
    fun install(context: Context) {
        val app = context.applicationContext
        val (mine, offer) = synchronized(lock) {
            val offer = when (val s = _state.value) {
                is UpdateState.Found -> s.offer
                is UpdateState.MayNotInstall -> s.offer
                else -> return
            }
            if (!app.packageManager.canRequestPackageInstalls()) {
                _state.value = UpdateState.MayNotInstall(offer)
                return
            }
            _state.value = UpdateState.Downloading(offer, 0, 0)
            job to offer
        }
        work(app, mine) { fetchAndInstall(app, mine, offer) }
    }

    /** Back from Android's settings: the page goes on if installing apps is allowed now. */
    fun resumed(context: Context) = synchronized(lock) {
        val s = _state.value
        if (s is UpdateState.MayNotInstall && context.packageManager.canRequestPackageInstalls()) {
            _state.value = UpdateState.Found(s.offer)
        }
    }

    /** The page closed: the job going ends. */
    fun close() = synchronized(lock) {
        job += 1
        _state.value = UpdateState.Idle
    }

    fun fail(message: String) = synchronized(lock) { _state.value = UpdateState.Failed(message) }

    /** Whether Android's Install dialog of [shown] is still to be shown: then it is, once. */
    fun confirming(shown: UpdateState.Installing): Boolean = synchronized(lock) {
        if (_state.value !== shown) return false
        _state.value = shown.copy(confirm = null)
        true
    }

    private fun work(app: Context, mine: Int, task: () -> Unit) {
        thread(name = "queqiao-update", isDaemon = true) {
            try {
                task()
            } catch (_: Cancelled) {
            } catch (_: UnknownHostException) {
                set(mine, UpdateState.Failed(app.getString(R.string.update_offline)))
            } catch (_: ConnectException) {
                set(mine, UpdateState.Failed(app.getString(R.string.update_offline)))
            } catch (_: SocketTimeoutException) {
                set(mine, UpdateState.Failed(app.getString(R.string.update_offline)))
            } catch (e: Exception) {
                set(mine, UpdateState.Failed(e.message ?: e.toString()))
            }
        }
    }

    private fun find(app: Context, mine: Int) {
        val feed = Core.updateFeed()
        val raw = fetchSmall(feed + MANIFEST, mine)
        val signature = String(fetchSmall("$feed$MANIFEST.sig", mine), Charsets.UTF_8)
        val prefs = app.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val answer = JSONObject(Core.checkUpdate(raw, signature, BuildConfig.VERSION_NAME, prefs.getLong(NEWEST_SEEN, 0)))
        answer.optString("error").takeIf { it.isNotEmpty() }?.let { throw IOException(it) }
        // Verified: its time is kept, so that an older manifest served again later is refused (the core's freshness).
        val published = answer.optLong("published", 0)
        synchronized(lock) {
            if (published > prefs.getLong(NEWEST_SEEN, 0)) prefs.edit().putLong(NEWEST_SEEN, published).apply()
        }
        val offer = answer.optJSONObject("offer")
        if (offer == null) {
            // An APK kept from an update installed since is not needed any more.
            File(app.cacheDir, "updates").listFiles()?.forEach { it.delete() }
            set(mine, UpdateState.UpToDate(BuildConfig.VERSION_NAME))
            return
        }
        val found = UpdateOffer(
            offer.getString("version"), offer.optString("notes"), offer.getString("installer"),
            offer.getLong("size"), offer.getString("sha256"), offer.getString("url"),
        )
        // The core takes only queqiao-<version>.apk: a plain file name in the cache folder.
        if (!Regex("queqiao-\\d+\\.\\d+\\.\\d+\\.apk").matches(found.installer)) throw IOException("not an APK: ${found.installer}")
        set(mine, UpdateState.Found(found))
    }

    private fun fetchAndInstall(app: Context, mine: Int, offer: UpdateOffer) {
        val folder = File(app.cacheDir, "updates").apply { mkdirs() }
        val apk = File(folder, offer.installer)
        // The same APK downloaded before (the person allowed installing apps meanwhile, or Android's dialog was
        // dismissed): used again if it still checks.
        val kept = apk.length() == offer.size && run {
            set(mine, UpdateState.Verifying(offer))
            sha256(apk, mine) == offer.sha256
        }
        if (!kept) {
            // Earlier versions and cut downloads go.
            folder.listFiles()?.forEach { it.delete() }
            val part = File(folder, "${offer.installer}.$mine.part")
            try {
                download(offer, part, mine)
                set(mine, UpdateState.Verifying(offer))
                val size = part.length()
                if (size != offer.size) throw IOException(app.getString(R.string.update_bad_size, size, offer.size))
                if (sha256(part, mine) != offer.sha256) throw IOException(app.getString(R.string.update_bad_sha))
                if (!live(mine)) throw Cancelled()
                if (!part.renameTo(apk)) throw IOException("could not keep the download: $apk")
            } finally {
                part.delete()
            }
        }
        set(mine, UpdateState.Installing(offer.version))
        if (!live(mine)) throw Cancelled()
        installApk(app, mine, offer.version, apk)
    }

    private fun download(offer: UpdateOffer, part: File, mine: Int) {
        var lastAt = SystemClock.elapsedRealtime()
        var lastDone = 0L
        var perSecond = 0L
        var shownAt = 0L
        part.outputStream().use { out ->
            get(offer.url, offer.size, APK_TIME_MS, mine) { buffer, count, done ->
                out.write(buffer, 0, count)
                val now = SystemClock.elapsedRealtime()
                if (now - lastAt >= 1000) {
                    perSecond = (done - lastDone) * 1000 / (now - lastAt)
                    lastAt = now
                    lastDone = done
                }
                if (now - shownAt >= 100 || done == offer.size) {
                    shownAt = now
                    set(mine, UpdateState.Downloading(offer, done, perSecond))
                }
            }
        }
    }

    private fun fetchSmall(address: String, mine: Int): ByteArray {
        val bytes = ByteArrayOutputStream()
        get(address, SMALL, SMALL_TIME_MS, mine) { buffer, count, _ -> bytes.write(buffer, 0, count) }
        return bytes.toByteArray()
    }

    /**
     * GETs [address] into [sink] (the bytes read, their count, the total so far): HTTPS only, redirects followed
     * only to HTTPS, at most [cap] bytes, all within [timeMs] (each read within 30 s), stopping when job [mine] ends.
     */
    private fun get(address: String, cap: Long, timeMs: Long, mine: Int, sink: (ByteArray, Int, Long) -> Unit) {
        val deadline = SystemClock.elapsedRealtime() + timeMs
        var url = URL(address)
        repeat(6) {
            if (SystemClock.elapsedRealtime() > deadline) throw IOException("${url.host}: took too long")
            if (!url.protocol.equals("https", ignoreCase = true)) throw IOException("not HTTPS: $url")
            val connection = url.openConnection() as HttpURLConnection
            try {
                connection.instanceFollowRedirects = false
                connection.connectTimeout = 20_000
                connection.readTimeout = 30_000
                connection.setRequestProperty("Accept-Encoding", "identity")
                val code = connection.responseCode
                if (code in 300..399) {
                    val location = connection.getHeaderField("Location") ?: throw IOException("HTTP $code from ${url.host}")
                    url = URL(url, location)
                    return@repeat
                }
                if (code != 200) throw IOException("HTTP $code from ${url.host}")
                if (connection.contentLengthLong > cap) throw IOException("${url.host}: more than $cap bytes")
                connection.inputStream.use { input ->
                    val buffer = ByteArray(64 * 1024)
                    var total = 0L
                    while (true) {
                        if (!live(mine)) throw Cancelled()
                        if (SystemClock.elapsedRealtime() > deadline) throw IOException("${url.host}: took too long")
                        val count = input.read(buffer)
                        if (count < 0) break
                        total += count
                        if (total > cap) throw IOException("${url.host}: more than $cap bytes")
                        sink(buffer, count, total)
                    }
                }
                if (!live(mine)) throw Cancelled()
                return
            } finally {
                connection.disconnect()
            }
        }
        throw IOException("too many redirects from $address")
    }

    private fun sha256(file: File, mine: Int): String {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buffer = ByteArray(256 * 1024)
            while (true) {
                if (!live(mine)) throw Cancelled()
                val count = input.read(buffer)
                if (count < 0) break
                digest.update(buffer, 0, count)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    private fun installApk(app: Context, mine: Int, version: String, apk: File) {
        val installer = app.packageManager.packageInstaller
        // Sessions an earlier try left (the page closed before Android asked): given up.
        for (old in installer.mySessions) runCatching { installer.abandonSession(old.sessionId) }
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(app.packageName)
            setSize(apk.length())
        }
        val id = installer.createSession(params)
        try {
            installer.openSession(id).use { session ->
                session.openWrite("queqiao.apk", 0, apk.length()).use { out ->
                    apk.inputStream().use { it.copyTo(out) }
                    session.fsync(out)
                }
                // The installer adds its status to this intent: mutable (Android 12 needs it said), and explicit (to
                // the receiver, which is not exported), as Android 14 requires of a mutable one.
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or
                    if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
                val status = PendingIntent.getBroadcast(
                    app, id,
                    Intent(app, UpdateReceiver::class.java).putExtra(JOB, mine).putExtra(VERSION, version),
                    flags,
                )
                session.commit(status.intentSender)
            }
        } catch (e: Exception) {
            runCatching { installer.abandonSession(id) }
            throw e
        }
    }

    /** What Android's installer said of a session (UpdateReceiver). */
    fun installerSaid(context: Context, intent: Intent) {
        val mine = intent.getIntExtra(JOB, -1)
        val version = intent.getStringExtra(VERSION) ?: ""
        val message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: ""
        val next = when (val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION ->
                IntentCompat.getParcelableExtra(intent, Intent.EXTRA_INTENT, Intent::class.java)
                    ?.let { UpdateState.Installing(version, it) }
                    ?: UpdateState.Failed(message.ifEmpty { "status $status" })
            PackageInstaller.STATUS_SUCCESS -> UpdateState.Installed(version)
            PackageInstaller.STATUS_FAILURE_ABORTED -> UpdateState.Failed(context.getString(R.string.update_aborted))
            PackageInstaller.STATUS_FAILURE_CONFLICT -> UpdateState.Failed(context.getString(R.string.update_conflict, message))
            else -> UpdateState.Failed(message.ifEmpty { "status $status" })
        }
        set(mine, next)
    }
}

/** Android's installer's word on an update (Updates.installApk): not exported, so only its PendingIntent comes here. */
class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = Updates.installerSaid(context, intent)
}

/**
 * The update page (the user, 2026-12-05: "Redesign the updating GUI page, show the progress, make it more beautiful
 * and artistic"): the night sky the magpies' bridge crosses, and the magpie inside a gold ring that fills as the APK
 * comes; checking, the new version and what changed, the download (percent, MB, speed), the check of the download,
 * and the handing over to Android's Install dialog, which the page shows only while the app is in front (Android 10
 * and later start no activity from the background, and the person may have left during the download).
 */
@Composable
fun UpdatePage() {
    val state by Updates.state.collectAsState()
    val context = LocalContext.current
    val activity = context as? ComponentActivity
    BackHandler { Updates.close() }
    val s = state
    LaunchedEffect(s) {
        val installing = s as? UpdateState.Installing ?: return@LaunchedEffect
        val confirm = installing.confirm ?: return@LaunchedEffect
        val owner = activity ?: return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            if (Updates.confirming(installing)) {
                try {
                    owner.startActivity(confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                } catch (e: ActivityNotFoundException) {
                    Updates.fail(e.message ?: e.toString())
                }
            }
        }
    }
    DisposableEffect(activity) {
        val observer = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_RESUME) Updates.resumed(context) }
        activity?.lifecycle?.addObserver(observer)
        onDispose { activity?.lifecycle?.removeObserver(observer) }
    }
    val mb = 1_000_000.0
    val current = BuildConfig.VERSION_NAME
    val (headline, detail) = when (s) {
        UpdateState.Idle, UpdateState.Checking ->
            stringResource(R.string.update_checking) to stringResource(R.string.update_checking_detail, current)
        is UpdateState.Found -> stringResource(R.string.update_found, s.offer.version) to
            stringResource(R.string.update_found_detail, current, s.offer.size / mb)
        is UpdateState.MayNotInstall ->
            stringResource(R.string.update_allow) to stringResource(R.string.update_allow_detail, s.offer.version)
        is UpdateState.Downloading -> stringResource(R.string.update_downloading, s.offer.version) to
            stringResource(R.string.update_progress_detail, s.done / mb, s.offer.size / mb) +
            if (s.perSecond > 0) " · " + stringResource(R.string.update_speed, s.perSecond / mb) else ""
        is UpdateState.Verifying ->
            stringResource(R.string.update_verifying) to stringResource(R.string.update_verifying_detail)
        is UpdateState.Installing ->
            stringResource(R.string.update_installing, s.version) to stringResource(R.string.update_installing_detail)
        is UpdateState.Installed ->
            stringResource(R.string.update_done) to stringResource(R.string.update_installed, s.version)
        is UpdateState.UpToDate ->
            stringResource(R.string.update_up_to_date) to stringResource(R.string.update_up_to_date_detail, s.version)
        is UpdateState.Failed -> stringResource(R.string.update_failed) to s.message
    }
    val notes = when (s) {
        is UpdateState.Found -> s.offer.notes
        is UpdateState.MayNotInstall -> s.offer.notes
        is UpdateState.Downloading -> s.offer.notes
        is UpdateState.Verifying -> s.offer.notes
        else -> ""
    }
    val ringLabel = if (s is UpdateState.Downloading) {
        stringResource(R.string.update_progress_description, (s.fraction * 100).toInt())
    } else {
        headline
    }
    Box(
        Modifier
            .fillMaxSize()
            .background(Brush.verticalGradient(listOf(Q.HeroTop, Q.Night, Q.HeroBottom)))
            .testTag("update_page"),
    ) {
        NightSky(Modifier.fillMaxSize())
        Column(
            Modifier.fillMaxSize().safeDrawingPadding().verticalScroll(rememberScrollState()).padding(horizontal = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Row(Modifier.fillMaxWidth().padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier.size(40.dp).clip(CircleShape).clickable { Updates.close() }.testTag("update_close"),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(QIcons.Close, stringResource(R.string.close), tint = Q.NightText, modifier = Modifier.size(22.dp))
                }
                Spacer(Modifier.size(8.dp))
                Text(
                    stringResource(R.string.update_title), color = Q.NightText, fontSize = 17.sp,
                    fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f),
                )
                Text(stringResource(R.string.update_this_version, current), color = Q.NightMuted, fontSize = 13.sp)
            }
            Spacer(Modifier.height(28.dp))
            Ring(s, ringLabel)
            Spacer(Modifier.height(28.dp))
            Column(Modifier.widthIn(max = 480.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Text(
                    headline, color = Q.NightText, fontSize = 22.sp, fontWeight = FontWeight.Bold,
                    textAlign = TextAlign.Center,
                )
                Spacer(Modifier.height(8.dp))
                Text(
                    detail, color = if (s is UpdateState.Failed) Q.GoldHover else Q.NightMuted, fontSize = 14.sp,
                    textAlign = TextAlign.Center, modifier = Modifier.testTag("update_detail"),
                )
                if (s is UpdateState.Found || s is UpdateState.Verifying) {
                    Spacer(Modifier.height(12.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(QIcons.Shield, null, tint = Q.Gold, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.size(6.dp))
                        Text(stringResource(R.string.update_signed), color = Q.Gold, fontSize = 13.sp)
                    }
                }
                if (notes.isNotBlank()) {
                    Spacer(Modifier.height(20.dp))
                    Column(
                        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                            .background(Q.NightChip.copy(alpha = 0.5f)).padding(16.dp),
                    ) {
                        Text(stringResource(R.string.update_notes), color = Q.Gold, fontSize = 13.sp, fontWeight = FontWeight.Bold)
                        Spacer(Modifier.height(6.dp))
                        Text(notes.trim(), color = Q.NightText, fontSize = 14.sp)
                    }
                }
                Spacer(Modifier.height(28.dp))
                Buttons(s, context)
                Spacer(Modifier.height(24.dp))
            }
        }
    }
}

@Composable
private fun Buttons(s: UpdateState, context: Context) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        when (s) {
            is UpdateState.Found -> {
                GoldButton(stringResource(R.string.update_download), Modifier.fillMaxWidth().testTag("update_install")) {
                    Updates.install(context)
                }
                NightButton(stringResource(R.string.update_not_now), "update_not_now") { Updates.close() }
            }
            is UpdateState.MayNotInstall -> {
                GoldButton(stringResource(R.string.update_open_settings), Modifier.fillMaxWidth().testTag("update_settings")) {
                    val own = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${context.packageName}"))
                    runCatching { context.startActivity(own) }
                        .onFailure { runCatching { context.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)) } }
                }
                NightButton(stringResource(R.string.update_retry), "update_retry") { Updates.check(context) }
            }
            UpdateState.Checking, is UpdateState.Downloading ->
                NightButton(stringResource(R.string.cancel), "update_cancel") { Updates.close() }
            is UpdateState.Failed -> {
                GoldButton(stringResource(R.string.update_retry), Modifier.fillMaxWidth().testTag("update_retry")) {
                    Updates.check(context)
                }
                NightButton(stringResource(R.string.close), "update_done") { Updates.close() }
            }
            is UpdateState.Verifying -> {}
            else -> GoldButton(stringResource(R.string.close), Modifier.fillMaxWidth().testTag("update_done")) { Updates.close() }
        }
    }
}

@Composable
private fun NightButton(text: String, tag: String, onClick: () -> Unit) {
    OutlinedButton(
        onClick, Modifier.fillMaxWidth().height(46.dp).testTag(tag), shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, Q.NightMuted), colors = ButtonDefaults.outlinedButtonColors(contentColor = Q.NightText),
    ) {
        Text(text, fontSize = 16.sp)
    }
}

/**
 * The magpie in a ring: a gold arc that fills with the download (a spark at its head, the percent under the
 * magpie), a comet going round while the feed or the download is checked, full and glowing once there is something
 * to install or nothing to do, red on an error; sixty small stars around it light up as it fills.
 */
@Composable
private fun Ring(s: UpdateState, label: String) {
    val transition = rememberInfiniteTransition(label = "ring")
    val turn by transition.animateFloat(
        0f, 360f, infiniteRepeatable(tween(1600, easing = LinearEasing)), label = "turn",
    )
    val glow by transition.animateFloat(
        0.45f, 1f, infiniteRepeatable(tween(1800, easing = FastOutSlowInEasing), RepeatMode.Reverse), label = "glow",
    )
    val target = when (s) {
        UpdateState.Idle, UpdateState.Checking -> 0f
        is UpdateState.Downloading -> s.fraction
        else -> 1f
    }
    val fraction by animateFloatAsState(target, tween(350), label = "fraction")
    val spinning = s == UpdateState.Checking || s is UpdateState.Verifying ||
        (s is UpdateState.Installing && s.confirm == null)
    val failed = s is UpdateState.Failed
    val color = if (failed) Q.Danger else Q.Gold
    val dim = s is UpdateState.MayNotInstall
    Box(
        Modifier.size(232.dp).testTag("update_progress").semantics {
            contentDescription = label
            if (s is UpdateState.Downloading) {
                progressBarRangeInfo = ProgressBarRangeInfo(s.fraction, 0f..1f)
            } else if (spinning) {
                progressBarRangeInfo = ProgressBarRangeInfo.Indeterminate
            }
        },
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.fillMaxSize()) {
            val stroke = 9.dp.toPx()
            val radius = size.minDimension / 2 - stroke - 16.dp.toPx()
            val arcTopLeft = Offset(center.x - radius, center.y - radius)
            val arcSize = Size(radius * 2, radius * 2)
            val halo = if (failed || dim) 0.12f else 0.3f * glow
            drawCircle(
                Brush.radialGradient(listOf(color.copy(alpha = halo), Color.Transparent), center, size.minDimension / 2),
                size.minDimension / 2, center,
            )
            drawCircle(Q.NightChip, radius, center, style = Stroke(stroke))
            val ticks = radius + stroke + 7.dp.toPx()
            for (i in 0 until 60) {
                val angle = Math.toRadians(i * 6.0 - 90)
                val lit = fraction > 0f && i <= fraction * 60 - 0.5f
                drawCircle(
                    if (lit) color.copy(alpha = if (dim) 0.5f else 0.9f) else Q.NightMuted.copy(alpha = 0.3f),
                    (if (i % 5 == 0) 1.7f else 1f).dp.toPx(),
                    Offset(center.x + ticks * cos(angle).toFloat(), center.y + ticks * sin(angle).toFloat()),
                )
            }
            if (fraction > 0f) {
                drawArc(
                    color.copy(alpha = if (dim) 0.5f else 1f), -90f, 360f * fraction, false, arcTopLeft, arcSize,
                    style = Stroke(stroke, cap = StrokeCap.Round),
                )
            }
            if (s is UpdateState.Downloading && fraction in 0.005f..0.995f) {
                val head = Math.toRadians(360.0 * fraction - 90)
                val at = Offset(center.x + radius * cos(head).toFloat(), center.y + radius * sin(head).toFloat())
                drawCircle(Brush.radialGradient(listOf(Q.GoldHover.copy(alpha = 0.8f), Color.Transparent), at, stroke * 2.2f), stroke * 2.2f, at)
                drawCircle(Color.White.copy(alpha = 0.9f), stroke * 0.3f, at)
            }
            if (spinning) {
                val comet = if (fraction > 0.5f) Q.NightText else Q.Gold
                val head = Math.toRadians(119.0)
                rotate(turn, center) {
                    drawArc(
                        Brush.sweepGradient(0f to Color.Transparent, 0.33f to comet, 1f to Color.Transparent, center = center),
                        0f, 119f, false, arcTopLeft, arcSize, style = Stroke(stroke),
                    )
                    drawCircle(
                        comet, stroke / 2,
                        Offset(center.x + radius * cos(head).toFloat(), center.y + radius * sin(head).toFloat()),
                    )
                }
            }
        }
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Image(painterResource(R.drawable.magpie), null, Modifier.size(if (s is UpdateState.Downloading) 72.dp else 92.dp))
            when (s) {
                is UpdateState.Downloading -> Text(
                    "${(s.fraction * 100).toInt()}%", color = Q.Gold, fontSize = 26.sp, fontWeight = FontWeight.Bold,
                )
                is UpdateState.UpToDate, is UpdateState.Installed ->
                    Icon(QIcons.Check, null, tint = Q.Gold, modifier = Modifier.size(26.dp))
                is UpdateState.Failed -> Text("!", color = Q.Danger, fontSize = 26.sp, fontWeight = FontWeight.Bold)
                else -> {}
            }
        }
    }
}

/** One star of the page's sky: where (0..1 of the page), how big (dp), when it twinkles. */
private class Star(val x: Float, val y: Float, val radius: Float, val phase: Float, val gold: Boolean)

private val stars = Random(1207).let { random ->
    List(64) { Star(random.nextFloat(), random.nextFloat(), 0.5f + random.nextFloat() * 1.3f, random.nextFloat() * 6.2832f, it % 9 == 0) }
}

/** The night sky behind the update page: the Milky Way as a faint band and stars that twinkle slowly. */
@Composable
private fun NightSky(modifier: Modifier) {
    val time by rememberInfiniteTransition(label = "sky").animateFloat(
        0f, 6.2832f, infiniteRepeatable(tween(7000, easing = LinearEasing)), label = "twinkle",
    )
    Canvas(modifier) {
        drawRect(
            Brush.linearGradient(
                0f to Color.Transparent, 0.5f to Q.NightText.copy(alpha = 0.08f), 1f to Color.Transparent,
                start = Offset(size.width * 0.1f, 0f), end = Offset(size.width, size.height * 0.5f),
            ),
        )
        for (star in stars) {
            val alpha = 0.2f + 0.6f * (0.5f + 0.5f * sin(time + star.phase))
            drawCircle(
                (if (star.gold) Q.GoldHover else Color.White).copy(alpha = alpha),
                star.radius.dp.toPx(), Offset(star.x * size.width, star.y * size.height),
            )
        }
    }
}
