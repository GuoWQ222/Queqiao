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
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.withInfiniteAnimationFrameMillis
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import androidx.core.content.IntentCompat
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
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
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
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

/** The update page's colours: the design the user chose (2026-12-04), as the desktops' update window has them. */
private object Art {
    val TitleBar = Color(0xFF141938)
    val SkyTop = Color(0xFF161B4E)
    val SkyBottom = Color(0xFF252A73)
    val SkyGlow = Color(0xFF3A40A0)
    val Gold = Color(0xFFF6C454)
    val Spark = Color(0xFFFFE6A3)
    val Dim = Color(0xFF9096E0)
    val InkBird = Color(0xFF11142B)
    val FarWing = Color(0xFFD8DBEA)
    val Beak = Color(0xFF3A3D52)
    val Altair = Color(0xFFFFD77A)
    val Vega = Color(0xFFDCE6FF)
    val StarName = Color(0xFFE4E6F6)
    val PillText = Color(0xFFE9EBFA)
    val Ink = Color(0xFF1D2233)
    val Muted = Color(0xFF5B6177)
    val Icon = Color(0xFF2E3450)
    val Rule = Color(0xFFE7E9F0)
    val Bullet = Color(0xFFF0B445)
    val Button = Color(0xFFF0B447)
    val OnButton = Color(0xFF1D1A12)
    val Outline = Color(0xFFC9CCD8)
    val Error = Color(0xFFD64545)
}

/**
 * The update page (the design the user chose on 2026-12-04, "This is absolutely better for update page"; the
 * desktops' update window has the same): a navy bar with the way back; the night sky, where magpies build the bridge
 * from Altair to Vega as the APK comes, with the percent (or the version), what is happening and the versions; a white
 * panel with the download's figures (or a line on what is happening) and what is new (or a word on updates, or what to
 * do when it failed); at the bottom a line on what comes next and the buttons. Android's Install dialog is shown only
 * while the app is in front (Android 10 and later start no activity from the background, and the person may have left
 * during the download).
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
    LightStatusIcons(activity)
    val current = BuildConfig.VERSION_NAME
    val time = rememberSkyTime(activity)
    // The page keeps its white panel in dark mode too: it is part of the picture.
    BoxWithConstraints(Modifier.fillMaxSize().background(Color.White).testTag("update_page")) {
        val heroHeight = (maxHeight * 0.32f).coerceIn(220.dp, 280.dp)
        val wide = maxWidth >= 520.dp
        val tall = maxHeight >= 600.dp
        Column(Modifier.fillMaxSize()) {
            TopBar()
            if (tall) {
                // The sky stays in view; the panel scrolls under it when it has more than fits.
                Hero(s, current, time, heroHeight)
                Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) { Panel(s, current, wide) }
            } else {
                // Little height (a phone turned sideways): the sky scrolls away with the panel.
                Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                    Hero(s, current, time, heroHeight)
                    Panel(s, current, wide)
                }
            }
            Footer(s, current, context)
        }
    }
}

/** Light status bar icons on the navy bar while the page shows (Android's dark ones are lost on it). */
@Composable
private fun LightStatusIcons(activity: ComponentActivity?) {
    val view = LocalView.current
    DisposableEffect(activity, view) {
        val window = activity?.window ?: return@DisposableEffect onDispose {}
        val bars = WindowCompat.getInsetsController(window, view)
        val before = bars.isAppearanceLightStatusBars
        bars.isAppearanceLightStatusBars = false
        onDispose { bars.isAppearanceLightStatusBars = before }
    }
}

/**
 * The sky's clock in seconds, ticking about 25 times a second (as the desktops' window) while the page is shown and the
 * app in front; tests, which stop infinite animations, stop it too.
 */
@Composable
private fun rememberSkyTime(activity: ComponentActivity?): State<Float> {
    val time = remember { mutableFloatStateOf(0f) }
    LaunchedEffect(activity) {
        val tick: suspend () -> Unit = {
            while (true) {
                withInfiniteAnimationFrameMillis { time.floatValue = (it % 3_600_000L) / 1000f }
                delay(28)
            }
        }
        if (activity == null) tick() else activity.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { tick() }
    }
    return time
}

@Composable
private fun TopBar() {
    Row(
        Modifier
            .fillMaxWidth()
            .background(Art.TitleBar)
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))
            .height(56.dp)
            .padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(48.dp).clip(CircleShape).clickable { Updates.close() }.testTag("update_close"),
            contentAlignment = Alignment.Center,
        ) {
            Icon(QIcons.ChevronLeft, stringResource(R.string.back), tint = Color.White, modifier = Modifier.size(24.dp))
        }
        Spacer(Modifier.width(4.dp))
        Box(
            Modifier.size(28.dp).clip(RoundedCornerShape(7.dp)).background(Color.White),
            contentAlignment = Alignment.Center,
        ) {
            Image(painterResource(R.drawable.magpie), null, Modifier.size(24.dp))
        }
        Spacer(Modifier.width(10.dp))
        Text(
            stringResource(R.string.update_title), color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.Bold,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
    }
}

/** The version the page is about, once there is one. */
private fun newVersion(s: UpdateState): String? = when (s) {
    is UpdateState.Found -> s.offer.version
    is UpdateState.MayNotInstall -> s.offer.version
    is UpdateState.Downloading -> s.offer.version
    is UpdateState.Verifying -> s.offer.version
    is UpdateState.Installing -> s.version
    is UpdateState.Installed -> s.version
    else -> null
}

private fun percent(s: UpdateState.Downloading): Int = floor(s.fraction * 100).toInt()

@Composable
private fun heading(s: UpdateState): String = stringResource(
    when (s) {
        UpdateState.Idle, UpdateState.Checking -> R.string.update_checking
        is UpdateState.Found -> R.string.update_found
        is UpdateState.MayNotInstall -> R.string.update_allow
        is UpdateState.Downloading -> R.string.update_downloading
        is UpdateState.Verifying -> R.string.update_verifying
        is UpdateState.Installing -> R.string.update_installing
        is UpdateState.Installed -> R.string.update_done
        is UpdateState.UpToDate -> R.string.update_up_to_date
        is UpdateState.Failed -> R.string.update_failed
    },
)

/**
 * The sky: the magpies' bridge as far as the download has come (the gold), the percent or the version above the
 * heading and the versions' pill. Checking, a light runs along the arch lighting the magpies it passes; once the APK is
 * in (and when there is nothing to do), the bridge is whole and a light runs along it.
 */
@Composable
private fun Hero(s: UpdateState, current: String, time: State<Float>, height: Dp) {
    val met = s is UpdateState.Verifying || s is UpdateState.Installing || s is UpdateState.Installed ||
        s is UpdateState.UpToDate
    val target = when (s) {
        is UpdateState.Downloading -> s.fraction
        else -> if (met) 1f else 0f
    }
    val gold = animateFloatAsState(target, tween(if (s is UpdateState.Downloading) 400 else 900), label = "bridge")
    val lap = when {
        s == UpdateState.Checking || s == UpdateState.Idle -> 2.4f
        met -> 3f
        else -> 0f
    }
    val spinning = s == UpdateState.Checking || s is UpdateState.Verifying ||
        (s is UpdateState.Installing && s.confirm == null)
    val headline = heading(s)
    val label = if (s is UpdateState.Downloading) {
        stringResource(R.string.update_progress_description, percent(s))
    } else {
        headline
    }
    BoxWithConstraints(
        Modifier.fillMaxWidth().height(height).testTag("update_progress").semantics {
            contentDescription = label
            if (s is UpdateState.Downloading) {
                progressBarRangeInfo = ProgressBarRangeInfo(s.fraction, 0f..1f)
            } else if (spinning) {
                progressBarRangeInfo = ProgressBarRangeInfo.Indeterminate
            }
        },
    ) {
        val art = remember(constraints.maxWidth, constraints.maxHeight) {
            HeroArt(constraints.maxWidth.toFloat(), constraints.maxHeight.toFloat())
        }
        Spacer(Modifier.fillMaxSize().drawBehind { drawHero(art, gold.value, lap, met, time.value) })
        val density = LocalDensity.current
        // The words are sized with the picture (not with the font size setting), as the picture is.
        fun sized(px: Float) = with(density) { px.toSp() }
        val small = sized(art.labelSize)
        Placed(art.altair.x, art.labelY, 96.dp, with(density) { (art.labelSize * 1.6f).toDp() }) {
            Text(stringResource(R.string.update_altair), color = Art.StarName, fontSize = small, maxLines = 1)
        }
        Placed(art.vega.x, art.labelY, 96.dp, with(density) { (art.labelSize * 1.6f).toDp() }) {
            Text(stringResource(R.string.update_vega), color = Art.StarName, fontSize = small, maxLines = 1)
        }
        Placed(null, art.numberY, null, with(density) { (art.numberSize * 1.3f).toDp() }) {
            val big = sized(art.numberSize)
            when (s) {
                UpdateState.Idle, UpdateState.Checking ->
                    PulsingDots(time, with(density) { (art.numberSize * 0.2f).toDp() })
                is UpdateState.Downloading -> BigWords(percentWords(percent(s)), big)
                is UpdateState.Verifying -> BigWords(percentWords(100), big)
                is UpdateState.UpToDate -> BigWords(AnnotatedString(s.version), big)
                is UpdateState.Failed -> {}
                else -> BigWords(AnnotatedString(newVersion(s) ?: current), big)
            }
        }
        Placed(null, art.headingY, null, with(density) { (art.headingSize * 1.5f).toDp() }) {
            FitText(headline, sized(art.headingSize), Modifier.padding(horizontal = 16.dp))
        }
        val pillHeight = with(density) { art.pillHeight.toDp() }
        Placed(null, art.pillY, null, pillHeight) {
            val versions = newVersion(s)?.let { stringResource(R.string.update_versions, current, it) }
                ?: stringResource(R.string.update_version, current)
            Box(
                Modifier.height(pillHeight).clip(RoundedCornerShape(50))
                    .background(Color.White.copy(alpha = 0.12f)).padding(horizontal = 16.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(versions, color = Art.PillText, fontSize = sized(art.pillText), maxLines = 1)
            }
        }
    }
}

/** A box [width] (the hero's width when null) by [height] around ([x], [y]) of the hero (pixels; x null: the middle). */
@Composable
private fun Placed(x: Float?, y: Float, width: Dp?, height: Dp, content: @Composable BoxScope.() -> Unit) {
    val density = LocalDensity.current
    val halfWidth = width?.let { with(density) { it.toPx() } / 2 } ?: 0f
    val halfHeight = with(density) { height.toPx() } / 2
    Box(
        Modifier
            .offset { IntOffset(if (x == null) 0 else (x - halfWidth).roundToInt(), (y - halfHeight).roundToInt()) }
            .then(if (width == null) Modifier.fillMaxWidth() else Modifier.width(width))
            .height(height),
        contentAlignment = Alignment.Center,
        content = content,
    )
}

/** "68%", the percent sign smaller. */
private fun percentWords(percent: Int) = buildAnnotatedString {
    append(percent.toString())
    withStyle(SpanStyle(fontSize = 0.72.em)) { append("%") }
}

@Composable
private fun BigWords(words: AnnotatedString, size: TextUnit) {
    Text(words, color = Color.White, fontSize = size, fontWeight = FontWeight.Bold, maxLines = 1, letterSpacing = (-0.5).sp)
}

/** A line of words in the sky, made smaller until it fits on one line. */
@Composable
private fun FitText(text: String, size: TextUnit, modifier: Modifier = Modifier) {
    var scale by remember(text, size) { mutableFloatStateOf(1f) }
    var fits by remember(text, size) { mutableStateOf(false) }
    Text(
        text,
        modifier.drawWithContent { if (fits) drawContent() },
        color = Color.White, fontSize = size * scale, fontWeight = FontWeight.Bold, maxLines = 1, softWrap = false,
        onTextLayout = { if (it.didOverflowWidth && scale > 0.6f) scale *= 0.92f else fits = true },
    )
}

/** Checking: three dots in place of the large words, pulsing one after the other. */
@Composable
private fun PulsingDots(time: State<Float>, dot: Dp) {
    Canvas(Modifier.size(dot * 6, dot * 2)) {
        val radius = dot.toPx() / 2
        for (i in 0..2) {
            val wave = 0.5f + 0.5f * sin(time.value * 5f - i * 0.9f)
            drawCircle(
                Color.White.copy(alpha = 0.35f + 0.65f * wave), radius * (0.75f + 0.25f * wave),
                Offset(center.x + (i - 1) * radius * 3.6f, center.y),
            )
        }
    }
}

/**
 * Where the hero's picture is in a hero [width] x [height] (pixels): the desktops' (600 x 180 units: Altair at (70, 104),
 * Vega at (530, 104), the arch through (300, -30), the large words at 92, the heading at 128, the pill at 156) at most
 * three heights wide in the middle; on a phone, taller for its width than the desktops' window, the arch rises higher
 * and the words sit further apart.
 */
private class HeroArt(width: Float, val height: Float) {
    private val artWidth = min(width, height * 3f)
    private val left = (width - artWidth) / 2
    private val across = artWidth / 600f
    /** One unit of what is drawn (stars, magpies): the desktops', a little larger on a narrow phone. */
    val unit = min(across * 1.25f, height / 180f)
    /** 0 at the desktops' proportions, 1 at a phone's. */
    private val phone = ((600f / 180f - artWidth / height) / (600f / 180f - 1.5f)).coerceIn(0f, 1f)
    private fun at(desktop: Float, phone: Float) = height * (desktop + (phone - desktop) * this.phone)
    private val base = at(104f / 180f, 0.47f)
    val altair = Offset(left + 70f * across, base)
    val vega = Offset(left + 530f * across, base)
    private val control = Offset(left + 300f * across, 2 * at(37f / 180f, 0.17f) - base)
    val labelY = base + 22f * unit
    val labelSize = min(height * 12f / 180f, artWidth * 0.033f)
    val numberY = at(92f / 180f, 0.45f)
    val numberSize = min(height * 40f / 180f, artWidth * 0.14f)
    val headingY = at(128f / 180f, 0.66f)
    val headingSize = min(height * 18f / 180f, artWidth * 0.055f)
    val pillY = at(156f / 180f, 0.84f)
    val pillHeight = min(height * 22f / 180f, artWidth * 0.075f)
    val pillText = min(height * 13f / 180f, artWidth * 0.037f)
    val glowAt = Offset(width / 2, at(40f / 180f, 0.17f))
    val glowRadius = 300f * across

    fun point(t: Float): Offset {
        val u = 1 - t
        return altair * (u * u) + control * (2 * u * t) + vega * (t * t)
    }

    /** The arch's direction at [t], in degrees (0: to the right, negative: rising). */
    fun angle(t: Float): Float {
        val d = (control - altair) * (2 * (1 - t)) + (vega - control) * (2 * t)
        return Math.toDegrees(atan2(d.y, d.x).toDouble()).toFloat()
    }

    private val lengths = FloatArray(SAMPLES + 1).also {
        var last = altair
        for (i in 1..SAMPLES) {
            val next = point(i.toFloat() / SAMPLES)
            it[i] = it[i - 1] + (next - last).getDistance()
            last = next
        }
    }
    val length get() = lengths[SAMPLES]

    fun lengthAt(t: Float): Float {
        val x = t.coerceIn(0f, 1f) * SAMPLES
        val i = x.toInt().coerceAtMost(SAMPLES - 1)
        return lengths[i] + (lengths[i + 1] - lengths[i]) * (x - i)
    }

    /** The arch's parameter [length] along it from Altair. */
    fun tAt(length: Float): Float {
        if (length <= 0f) return 0f
        if (length >= this.length) return 1f
        var low = 0
        var high = SAMPLES
        while (high - low > 1) {
            val mid = (low + high) / 2
            if (lengths[mid] < length) low = mid else high = mid
        }
        return (low + (length - lengths[low]) / (lengths[high] - lengths[low])) / SAMPLES
    }

    /** The arch from Altair to [t]. */
    fun pathTo(t: Float) = Path().apply {
        moveTo(altair.x, altair.y)
        val steps = (t * 60).toInt().coerceAtLeast(1)
        for (i in 1..steps) {
            val p = point(t * i / steps)
            lineTo(p.x, p.y)
        }
    }

    private companion object {
        const val SAMPLES = 240
    }
}

/** Where the magpies fly on the arch (its parameter): each is reached when the download is that far. */
private val magpieAt = floatArrayOf(0.13f, 0.28f, 0.44f, 0.60f, 0.75f, 0.88f)

/** One star of the sky: where (0 to 1 of the hero), how big (units), how bright, when it twinkles. */
private class SkyStar(val x: Float, val y: Float, val radius: Float, val bright: Float, val phase: Float)

private val skyStars = Random(0x5EED).let { random ->
    List(95) {
        SkyStar(
            0.01f + random.nextFloat() * 0.98f, 0.02f + random.nextFloat() * 0.96f,
            0.45f + random.nextFloat() * random.nextFloat() * 1.1f, 0.3f + random.nextFloat() * 0.7f,
            random.nextFloat() * 6.3f,
        )
    }
}

/** The few four-pointed sparkles of the sky, as the desktops' (x, y of 600 x 180; size; phase). */
private val skySparkles = listOf(
    floatArrayOf(148f, 38f, 4f, 0f), floatArrayOf(468f, 28f, 3.5f, 1.7f), floatArrayOf(560f, 150f, 3f, 3.1f),
    floatArrayOf(30f, 58f, 3f, 4.4f), floatArrayOf(396f, 164f, 2.6f, 2.2f), floatArrayOf(226f, 160f, 2.4f, 5f),
)

/** A four-pointed star, arms 1 long, its waist 0.15 wide: Altair, Vega, the sky's sparkles, the light on the arch. */
private val sparklePath = Path().apply {
    val waist = 0.15f
    moveTo(0f, -1f)
    quadraticTo(waist, -waist, 1f, 0f)
    quadraticTo(waist, waist, 0f, 1f)
    quadraticTo(-waist, waist, -1f, 0f)
    quadraticTo(-waist, -waist, 0f, -1f)
    close()
}

/** The magpie's parts at its own scale (origin the body's middle, facing right, y down), painted in this order. */
private object Magpie {
    private fun shape(build: Path.() -> Unit) = Path().apply {
        build()
        close()
    }

    private fun oval(x: Float, y: Float, rx: Float, ry: Float) = Path().apply { addOval(Rect(x - rx, y - ry, x + rx, y + ry)) }

    val tail = shape {
        moveTo(-6f, 1.2f)
        lineTo(-21f, 6.8f)
        quadraticTo(-23.5f, 7.6f, -22.6f, 5.4f)
        lineTo(-6f, -1.4f)
    }
    val farWing = shape {
        moveTo(-1f, -2.4f)
        quadraticTo(-6.5f, -8.5f, -10.5f, -15.5f)
        quadraticTo(-5.5f, -13.6f, 3.2f, -3f)
    }
    val farTip = shape {
        moveTo(-10.5f, -15.5f)
        quadraticTo(-8.6f, -13.4f, -6.2f, -12.6f)
        lineTo(-7.6f, -11f)
        quadraticTo(-9.2f, -12.6f, -10.5f, -15.5f)
    }
    val body = oval(0f, 0f, 7.6f, 3.7f)
    val belly = oval(1.6f, 1.7f, 4.8f, 1.6f)
    val head = oval(7.4f, -2.3f, 3.1f, 3.1f)
    val beak = shape {
        moveTo(10f, -3.1f)
        lineTo(13.6f, -2.1f)
        lineTo(10f, -1.3f)
    }
    val nearWing = shape {
        moveTo(-2.2f, -1.8f)
        quadraticTo(-3.2f, -10.5f, 1.2f, -19f)
        quadraticTo(4.6f, -12f, 6.2f, -2.2f)
    }
    val nearTip = shape {
        moveTo(1.2f, -19f)
        quadraticTo(3.6f, -15.2f, 4.5f, -12.8f)
        lineTo(2.4f, -12.2f)
        quadraticTo(1f, -15f, 1.2f, -19f)
    }

    /** The gold streamers from the tail (the desktops'): a curve each (from, two controls, to) and its width. */
    val streamers = listOf(
        floatArrayOf(-21.5f, 6.5f, -30f, 8.2f, -40f, 7f, -52f, 2.5f, 1.8f),
        floatArrayOf(-21f, 5.2f, -28f, 3.5f, -36f, 1f, -45f, -3f, 1f),
        floatArrayOf(-21f, 7.6f, -29f, 11f, -38f, 12f, -47f, 10f, 0.9f),
    ).map { c ->
        Triple(
            Path().apply {
                moveTo(c[0], c[1])
                cubicTo(c[2], c[3], c[4], c[5], c[6], c[7])
            },
            Offset(c[0], c[1]) to Offset(c[6], c[7]),
            c[8],
        )
    }
}

/** A soft light around [at], fading out at [radius]. */
private fun DrawScope.glow(at: Offset, radius: Float, color: Color, alpha: Float) {
    if (radius <= 0f || alpha <= 0f) return
    drawCircle(
        Brush.radialGradient(
            0f to color.copy(alpha = alpha), 0.35f to color.copy(alpha = alpha * 0.45f), 1f to color.copy(alpha = 0f),
            center = at, radius = radius,
        ),
        radius, at,
    )
}

private fun DrawScope.sparkle(at: Offset, radius: Float, color: Color, alpha: Float) {
    withTransform({
        translate(at.x, at.y)
        scale(radius, radius, Offset.Zero)
    }) {
        drawPath(sparklePath, color, alpha = alpha.coerceIn(0f, 1f))
    }
}

/**
 * The hero's picture at [time] (seconds): the sky, Altair and Vega (larger once the update is in), the arch gold as far
 * as [gold] (its parameter, 0 to 1) and dotted after it, a light running along it every [lap] seconds (0: none), and
 * the magpies on it.
 */
private fun DrawScope.drawHero(art: HeroArt, gold: Float, lap: Float, met: Boolean, time: Float) {
    val u = art.unit
    drawRect(Brush.verticalGradient(listOf(Art.SkyTop, Art.SkyBottom)))
    glow(art.glowAt, art.glowRadius, Art.SkyGlow, 0.3f)
    for (star in skyStars) {
        val twinkle = 0.55f + 0.45f * sin(time * 2.25f + star.phase)
        drawCircle(Color.White, star.radius * u, Offset(star.x * size.width, star.y * size.height), star.bright * twinkle)
    }
    for (spark in skySparkles) {
        val at = Offset(spark[0] / 600f * size.width, spark[1] / 180f * size.height)
        sparkle(at, spark[2] * u, Color.White, 0.35f + 0.35f * sin(time * 1.75f + spark[3]))
    }
    for ((star, color) in listOf(art.altair to Art.Altair, art.vega to Art.Vega)) {
        val grow = if (met) 1.25f else 1f
        glow(star, 22f * u * grow, color, 0.45f)
        sparkle(star, 11f * u * grow, color, 1f)
        drawCircle(Color.White, 2.3f * u, star)
    }
    // The dotted rest of the way.
    val total = art.length
    val reached = art.lengthAt(gold)
    val dot = lerp(Art.SkyBottom, Art.Dim, 0.8f)
    var along = reached
    while (along < total) {
        drawCircle(dot, 0.8f * u, art.point(art.tAt(along)))
        along += 6.5f * u
    }
    // The gold trail: a soft glow, a fine bright line, sparkles twinkling along it; a light at its head.
    if (gold > 0f) {
        val trail = art.pathTo(gold)
        drawPath(trail, Art.Gold, alpha = 0.08f, style = Stroke(7f * u, cap = StrokeCap.Round, join = StrokeJoin.Round))
        drawPath(trail, Art.Gold, alpha = 0.18f, style = Stroke(2.6f * u, cap = StrokeCap.Round, join = StrokeJoin.Round))
        drawPath(trail, Art.Spark, alpha = 0.55f, style = Stroke(0.8f * u, cap = StrokeCap.Round, join = StrokeJoin.Round))
        sparkles(art, 0f, reached, time, 1f)
        if (gold < 1f) {
            val head = art.point(gold)
            glow(head, 13f * u, Art.Gold, 0.55f)
            sparkle(head, 6.5f * u, Art.Spark, 0.95f)
        }
    }
    // The light running along the arch: from before Altair to past Vega, so that it comes in and goes out.
    val light = if (lap > 0f) (time % lap) / lap * 1.3f - 0.15f else null
    if (light != null) {
        val from = (light - 0.18f).coerceAtLeast(0f)
        val to = light.coerceAtMost(1f)
        if (to > from) {
            sparkles(art, art.lengthAt(from), art.lengthAt(to), time, 0.9f)
            glow(art.point(to), 12f * u, Art.Gold, 0.5f)
        }
    }
    for (t in magpieAt) {
        val passing = light?.let { (1f - abs(t - it) / 0.09f).coerceAtLeast(0f) } ?: 0f
        val lit = max(if (t <= gold + 0.0005f) 1f else 0f, passing)
        val at = art.point(t) - Offset(0f, 3f * u)
        magpie(at, art.angle(t) * 0.6f, u, lit)
    }
}

/** Twinkling gold sparkles along the arch from [from] to [to] (lengths along it), [strength] 0 to 1. */
private fun DrawScope.sparkles(art: HeroArt, from: Float, to: Float, time: Float, strength: Float) {
    val u = art.unit
    val gap = 3.2f * u
    var index = ceil(from / gap).toInt()
    while (index * gap <= to) {
        val hash = index * -1640531535
        fun random(shift: Int) = ((hash ushr shift) and 0xFF) / 255f
        val t = art.tAt(index * gap)
        val angle = Math.toRadians(art.angle(t).toDouble())
        val normal = Offset(-sin(angle).toFloat(), cos(angle).toFloat())
        val twinkle = 0.5f + 0.5f * sin(time * 8.75f + index * 2.1f)
        drawCircle(
            lerp(Art.Gold, Art.Spark, random(19)), (0.45f + random(11) * 0.85f) * u,
            art.point(t) + normal * ((random(3) - 0.5f) * 3.2f * u), ((0.35f + 0.65f * twinkle) * strength).coerceIn(0f, 1f),
        )
        index++
    }
}

/**
 * A magpie flying right at [at], turned by [degrees], [unit] pixels to the desktops' unit: black and white with a
 * gold glow and gold streamers from its tail when [lit] is 1, a faint lavender shape of the sky when 0.
 */
private fun DrawScope.magpie(at: Offset, degrees: Float, unit: Float, lit: Float) {
    val faint = lerp(lerp(Art.SkyTop, Art.SkyBottom, (at.y / size.height).coerceIn(0f, 1f)), Art.Dim, 0.6f)
    fun tone(color: Color) = lerp(faint, color, lit)
    if (lit > 0f) glow(at - Offset(0f, 4f * unit), 18f * unit, Art.Gold, 0.3f * lit)
    val zoom = 1.15f * unit
    withTransform({
        translate(at.x, at.y)
        rotate(degrees, Offset.Zero)
        scale(zoom, zoom, Offset.Zero)
    }) {
        if (lit > 0f) {
            for ((path, ends, width) in Magpie.streamers) {
                val fade = Brush.linearGradient(
                    0f to Art.Spark.copy(alpha = 0.95f * lit), 0.45f to Art.Gold.copy(alpha = 0.6f * lit),
                    1f to Art.Gold.copy(alpha = 0f), start = ends.first, end = ends.second,
                )
                drawPath(path, fade, style = Stroke(width / 1.15f, cap = StrokeCap.Round))
            }
        }
        drawPath(Magpie.tail, tone(Art.InkBird))
        drawPath(Magpie.farWing, tone(Art.FarWing))
        drawPath(Magpie.farTip, tone(Art.InkBird))
        drawPath(Magpie.body, tone(Art.InkBird))
        drawPath(Magpie.belly, tone(Color.White))
        drawPath(Magpie.head, tone(Art.InkBird))
        drawPath(Magpie.beak, tone(Art.Beak))
        drawPath(Magpie.nearWing, tone(Color.White))
        drawPath(Magpie.nearTip, tone(Art.InkBird))
    }
}

/** The white panel: the download's figures (or a line on what is happening), then what is new. */
@Composable
private fun Panel(s: UpdateState, current: String, wide: Boolean) {
    PanelColumn {
        if (s is UpdateState.Downloading) DownloadFigures(s, wide) else Detail(s, current)
        Rule()
        Spacer(Modifier.height(16.dp))
        val (title, lines) = notes(s)
        Text(title, color = Art.Ink, fontSize = 17.sp, fontWeight = FontWeight.Bold)
        Spacer(Modifier.height(8.dp))
        for (line in lines) {
            Row(Modifier.padding(vertical = 5.dp)) {
                Box(
                    Modifier.padding(top = 7.dp).size(7.dp).clip(RoundedCornerShape(2.dp)).background(Art.Bullet),
                )
                Spacer(Modifier.width(12.dp))
                Text(line, color = Art.Ink, fontSize = 15.sp, lineHeight = 21.sp)
            }
        }
        Spacer(Modifier.height(12.dp))
    }
}

/** The panel's width: the screen's but for its margins and the cut-outs, at most 640 dp in the middle. */
@Composable
private fun PanelColumn(modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    Column(
        modifier.fillMaxWidth().windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Column(Modifier.widthIn(max = 640.dp).fillMaxWidth().padding(horizontal = 20.dp), content = content)
    }
}

@Composable
private fun Rule() {
    Box(Modifier.fillMaxWidth().height(1.dp).background(Art.Rule))
}

/** The download's figures in three columns: how much has come, how fast, how long it has left. */
@Composable
private fun DownloadFigures(s: UpdateState.Downloading, wide: Boolean) {
    val mb = 1_000_000L
    val size = stringResource(R.string.update_progress_detail, s.done / mb, (s.offer.size + mb / 2) / mb)
    val speed = if (s.perSecond > 0) stringResource(R.string.update_speed, s.perSecond / 1_000_000.0) else "—"
    val left = if (s.perSecond > 0) {
        val seconds = (s.offer.size - s.done).coerceAtLeast(0).toDouble() / s.perSecond
        if (seconds < 60) {
            stringResource(R.string.update_left_seconds, ceil(seconds).toInt().coerceAtLeast(1))
        } else {
            stringResource(R.string.update_left_minutes, ceil(seconds / 60).toInt())
        }
    } else {
        "—"
    }
    Row(Modifier.fillMaxWidth().padding(vertical = 14.dp), verticalAlignment = Alignment.CenterVertically) {
        Figure(QIcons.Download, size, wide, Modifier.weight(1f))
        Box(Modifier.width(1.dp).height(30.dp).background(Art.Rule))
        Figure(QIcons.Speed, speed, wide, Modifier.weight(1f))
        Box(Modifier.width(1.dp).height(30.dp).background(Art.Rule))
        Figure(QIcons.Clock, left, wide, Modifier.weight(1f))
    }
}

/** A figure with its icon: beside it where the screen is wide, above it on a phone. */
@Composable
private fun Figure(icon: ImageVector, text: String, wide: Boolean, modifier: Modifier) {
    if (wide) {
        Row(modifier, horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
            Icon(icon, null, tint = Art.Icon, modifier = Modifier.size(22.dp))
            Spacer(Modifier.width(10.dp))
            Text(text, color = Art.Ink, fontSize = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    } else {
        Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
            Icon(icon, null, tint = Art.Icon, modifier = Modifier.size(22.dp))
            Spacer(Modifier.height(5.dp))
            Text(text, color = Art.Ink, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** The panel's first line where there are no figures: what is happening, or what went wrong (in red). */
@Composable
private fun Detail(s: UpdateState, current: String) {
    val mb = 1_000_000.0
    val detail = when (s) {
        UpdateState.Idle, UpdateState.Checking -> stringResource(R.string.update_checking_detail, current)
        is UpdateState.Found -> stringResource(R.string.update_found_detail, current, s.offer.size / mb)
        is UpdateState.MayNotInstall -> stringResource(R.string.update_allow_detail, s.offer.version)
        is UpdateState.Downloading -> ""
        is UpdateState.Verifying -> stringResource(R.string.update_verifying_detail)
        is UpdateState.Installing -> stringResource(R.string.update_installing_detail)
        is UpdateState.Installed -> stringResource(R.string.update_installed, s.version)
        is UpdateState.UpToDate -> stringResource(R.string.update_up_to_date_detail, s.version)
        is UpdateState.Failed -> s.message
    }
    Text(
        detail, Modifier.fillMaxWidth().padding(vertical = 16.dp).testTag("update_detail"),
        color = if (s is UpdateState.Failed) Art.Error else Art.Ink, fontSize = 15.sp, lineHeight = 21.sp,
        textAlign = TextAlign.Center,
    )
}

/**
 * The notes' block: what the later version says changed (its first lines), else a word on updates; when the update
 * failed, what to do.
 */
@Composable
private fun notes(s: UpdateState): Pair<String, List<String>> {
    val offer = when (s) {
        is UpdateState.Found -> s.offer
        is UpdateState.MayNotInstall -> s.offer
        is UpdateState.Downloading -> s.offer
        is UpdateState.Verifying -> s.offer
        else -> null
    }
    val lines = offer?.notes.orEmpty().lines()
        .map { it.trim().trimStart('-', '*', '•').trim() }
        .filter { it.isNotEmpty() }
        .take(3)
    return when {
        s is UpdateState.Failed -> stringResource(R.string.update_help) to
            listOf(stringResource(R.string.update_help_connection), stringResource(R.string.update_help_unchanged))
        lines.isNotEmpty() -> stringResource(R.string.update_notes) to lines
        else -> stringResource(R.string.update_about) to
            listOf(stringResource(R.string.update_about_signed), stringResource(R.string.update_about_confirm))
    }
}

/** The bottom: a line on what comes next, and the buttons (the gold one does the next step). */
@Composable
private fun Footer(s: UpdateState, current: String, context: Context) {
    val hint = when (s) {
        UpdateState.Idle, UpdateState.Checking -> stringResource(R.string.update_hint_checking)
        is UpdateState.Found -> stringResource(R.string.update_signed)
        is UpdateState.MayNotInstall -> stringResource(R.string.update_hint_allow)
        is UpdateState.Downloading, is UpdateState.Verifying -> stringResource(R.string.update_hint_confirm)
        is UpdateState.Installing -> stringResource(R.string.update_hint_installing)
        is UpdateState.Installed -> stringResource(R.string.update_hint_installed)
        is UpdateState.UpToDate -> stringResource(R.string.update_hint_up_to_date)
        is UpdateState.Failed -> stringResource(R.string.update_hint_failed, current)
    }
    PanelColumn(
        Modifier.background(Color.White).windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom)),
    ) {
        Rule()
        Spacer(Modifier.height(14.dp))
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(
                if (s is UpdateState.Found) QIcons.Shield else QIcons.Info, null, tint = Art.Muted,
                modifier = Modifier.size(18.dp),
            )
            Spacer(Modifier.width(8.dp))
            Text(hint, color = Art.Muted, fontSize = 13.sp, lineHeight = 18.sp)
        }
        Buttons(s, context)
        Spacer(Modifier.height(16.dp))
    }
}

@Composable
private fun Buttons(s: UpdateState, context: Context) {
    val side = Modifier.widthIn(min = 104.dp)
    when (s) {
        is UpdateState.Found -> ButtonRow {
            Pill(stringResource(R.string.update_not_now), "update_not_now", false, side) { Updates.close() }
            Pill(stringResource(R.string.update_download), "update_install", true, Modifier.weight(1f)) {
                Updates.install(context)
            }
        }
        is UpdateState.MayNotInstall -> ButtonRow {
            Pill(stringResource(R.string.update_retry), "update_retry", false, side) { Updates.check(context) }
            Pill(stringResource(R.string.update_open_settings), "update_settings", true, Modifier.weight(1f)) {
                val own = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${context.packageName}"))
                runCatching { context.startActivity(own) }
                    .onFailure { runCatching { context.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)) } }
            }
        }
        UpdateState.Checking, is UpdateState.Downloading -> ButtonRow {
            Pill(stringResource(R.string.cancel), "update_cancel", false, Modifier.weight(1f)) { Updates.close() }
        }
        is UpdateState.Failed -> ButtonRow {
            Pill(stringResource(R.string.close), "update_done", false, side) { Updates.close() }
            Pill(stringResource(R.string.update_retry), "update_retry", true, Modifier.weight(1f)) { Updates.check(context) }
        }
        is UpdateState.Verifying -> {}
        else -> ButtonRow {
            Pill(stringResource(R.string.close), "update_done", true, Modifier.weight(1f)) { Updates.close() }
        }
    }
}

@Composable
private fun ButtonRow(content: @Composable RowScope.() -> Unit) {
    Row(Modifier.fillMaxWidth().padding(top = 14.dp), horizontalArrangement = Arrangement.spacedBy(12.dp), content = content)
}

/** A pill-shaped button: gold for the next step, white with an outline for the others. */
@Composable
private fun Pill(text: String, tag: String, gold: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val shape = RoundedCornerShape(50)
    Box(
        modifier
            .height(48.dp)
            .clip(shape)
            .then(
                if (gold) Modifier.background(Art.Button) else Modifier.background(Color.White).border(1.dp, Art.Outline, shape),
            )
            .testTag(tag)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 20.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text, color = if (gold) Art.OnButton else Art.Ink, fontSize = 16.sp,
            fontWeight = if (gold) FontWeight.Bold else FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
    }
}
