package com.queqiao.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.media.MediaFormat
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import android.os.Looper
import android.os.Build
import android.net.Uri
import android.util.Base64
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import kotlin.concurrent.thread

/** One device of the account, as the list shows it. */
data class Device(
    val id: String,
    val name: String,
    val online: Boolean,
    val controllable: Boolean,
    /** Another device of the account controlling it now ("being controlled"), empty for none. */
    val controlledBy: String = "",
)

/** Where the app is: logging in, the device list, a session. */
sealed class Screen {
    data object Login : Screen()
    data object Devices : Screen()
    data class Session(val device: Device) : Screen()
}

/** What a session shows over its picture. */
data class SessionState(
    val stage: String = "connecting",
    val relayed: Boolean = false,
    val path: String = "",
    /** The relay's place ("Shanghai"; `relayZh` "上海"), empty when direct or unnamed. */
    val relay: String = "",
    val relayZh: String = "",
    /** How the packets travel: "UDP", or "TCP" through a relay reached over TCP; empty until a path is known. */
    val transport: String = "",
    /** The phone's network the session is on: "wifi", "ethernet", "mobile"; empty while unknown. */
    val network: String = "",
    /** Whether that network is paid by the byte; null while unknown (the phone's default network says then). */
    val pathMetered: Boolean? = null,
    val message: String = "",
    /** The PC waits for its account's password (an older agent, or a Mac): the dialog asks for it. */
    val passwordNeeded: Boolean = false,
    /** Why: "Locked" or "SignedOut" (nobody signed in there). */
    val passwordReason: String = "",
    /** Tries left; after a wrong password the dialog says so. */
    val passwordTries: Int = 0,
    val passwordWrong: Boolean = false,
    /** "busy": another device controls the PC (`controller`; empty: someone of another account helping). */
    val controller: String = "",
    /** The person may take control from `controller` (a device of the account, not asked to already). */
    val mayTakeOver: Boolean = false,
    /** "failed": no relay server could carry it while "always through a relay server" is on (the direct way offered). */
    val noRelay: Boolean = false,
)

/**
 * How sessions reach the PC (the Network page; kept): always through a relay server, and the relay server asked for
 * first by name (empty: automatic, the account server's choice).
 */
data class RelayChoice(val always: Boolean = false, val server: String = "")

/** A relay server the account offers: its name ("beijing") and place in English and Chinese. */
data class RelayServer(val name: String, val place: String, val placeZh: String)

/**
 * The session's figures, once a second (as the desktop's card): frames a second, Mbit/s, round trip; the incoming
 * video's packet loss (%), the PC's time per frame (capture to sent, ms) and the data received since the start (MB).
 */
data class Figures(
    val fps: Double = 0.0,
    val mbps: Double = 0.0,
    val rttMs: Double? = null,
    val relayed: Boolean = false,
    val lossPercent: Double? = null,
    val agentMs: Double? = null,
    val mbTotal: Double = 0.0,
) {
    /**
     * About how long a change on the PC takes to show here: the PC's time for the frame, half the round trip, the
     * phone's decoding ([decodeMs]); null until the round trip is known.
     */
    fun frameDelayMs(decodeMs: Double): Double? = rttMs?.let { (agentMs ?: 0.0) + it / 2 + decodeMs }
}

/** Something the app says once (a toast): about files, or when a relay choice applies; [at] tells two alike apart. */
data class Note(val text: String, val at: Long = System.nanoTime())

/** That PC's pointer as it last showed it: its picture and the point in it that points (null bitmap: none yet). */
data class RemotePointer(val bitmap: Bitmap? = null, val hotX: Int = 0, val hotY: Int = 0)

/**
 * What that PC takes besides a mouse and keys: touch (the tablet touch mode) and up to [gamepads] game controllers.
 * [told]: that PC said (its Queqiao from 2026-12-03 on); before, neither.
 */
data class InputKinds(val told: Boolean = false, val touch: Boolean = false, val gamepads: Int = 0)

/** The PC's screens: their sizes (width, height) and which one is shown (counted from 0). */
data class Screens(val sizes: List<Pair<Int, Int>> = emptyList(), val current: Int = 0) {
    val count: Int get() = sizes.size.coerceAtLeast(1)
}

/** Super Screen as the PC last told it: on (a virtual screen of that size) or off; `note`: why it did not change. */
/**
 * The phone's microphone to the PC (the core's microphone.rs), as the core last said: on, recording now (a program
 * there records from the virtual microphone, or that PC does not say who does), whether that PC says who records
 * (null: not yet), whether it could not take it, and the programs recording there from it and from others.
 */
data class MicrophoneState(
    val on: Boolean = false,
    val record: Boolean = false,
    val tells: Boolean? = null,
    val refused: Boolean = false,
    val listening: List<String> = emptyList(),
    val elsewhere: List<Pair<String, String>> = emptyList(),
)

data class SuperScreen(val on: Boolean = false, val width: Int = 0, val height: Int = 0, val note: String = "")

/**
 * The app's side of the core: starts it, turns its events into state the screens observe, and sends commands. One
 * per app (the core keeps the account and the session).
 */
class Engine private constructor(context: Context) {
    val handle: Long = Core.start(context.filesDir.absolutePath, deviceName())
    private val _screen = MutableStateFlow<Screen>(Screen.Login)
    val screen: StateFlow<Screen> = _screen
    private val _devices = MutableStateFlow<List<Device>>(emptyList())
    val devices: StateFlow<List<Device>> = _devices
    private val _error = MutableStateFlow("")
    val error: StateFlow<String> = _error
    private val _busy = MutableStateFlow(true)
    val busy: StateFlow<Boolean> = _busy
    private val _session = MutableStateFlow(SessionState())
    val session: StateFlow<SessionState> = _session
    private val _clipboard = MutableStateFlow("")
    val clipboard: StateFlow<String> = _clipboard
    private val _figures = MutableStateFlow(Figures())
    val figures: StateFlow<Figures> = _figures
    private val _superScreen = MutableStateFlow(SuperScreen())
    val superScreen: StateFlow<SuperScreen> = _superScreen
    private val _screens = MutableStateFlow(Screens())
    val screens: StateFlow<Screens> = _screens
    private val _pointer = MutableStateFlow(RemotePointer())
    /** That PC's pointer shape (drawn where the phone's pointer is in mouse mode). */
    val pointer: StateFlow<RemotePointer> = _pointer
    private val _pointerVisible = MutableStateFlow(true)
    /** False while that PC hides its pointer (a game, a video): moves go relative then ("smart mouse"). */
    val pointerVisible: StateFlow<Boolean> = _pointerVisible
    /** What that PC takes besides a mouse and keys (touch, game controllers): "input_kinds", once the channel opens. */
    private val _inputKinds = MutableStateFlow(InputKinds())
    val inputKinds: StateFlow<InputKinds> = _inputKinds

    private val _decoderLimit = MutableStateFlow(0)
    /** The picture's short side the phone's decoder holds it to (0: none), for the Display page to say so. */
    val decoderLimit: StateFlow<Int> = _decoderLimit
    private val _metered = MutableStateFlow(false)
    /** The phone's network now is metered (mobile data, a phone's hotspot): the app warns about the data. */
    val metered: StateFlow<Boolean> = _metered
    private val _vpn = MutableStateFlow(false)

    /** A VPN or a proxy app holds the phone's traffic ([PhoneNetworks]): the Network page says what it can do. */
    val vpn: StateFlow<Boolean> = _vpn

    /** The networks last told to the core ({"networks"}), as sent. */
    private var networksSent: String? = null
    private val prefs = context.getSharedPreferences("engine", Context.MODE_PRIVATE)
    private val _syncClipboard = MutableStateFlow(prefs.getBoolean(SYNC_CLIPBOARD, true))
    /** The clipboard is shared with the PC both ways (the Security page's switch; on until turned off). */
    val syncClipboard: StateFlow<Boolean> = _syncClipboard
    /** The text last put on the phone's clipboard from the PC, and the last sent to it (not sent back or again). */
    @Volatile private var clipFromPc: String? = null
    @Volatile private var clipSent: String? = null
    private val _transfers = MutableStateFlow<List<TransferJob>>(emptyList())
    /** The session's file transfers, oldest first (the core's jobs). */
    val transfers: StateFlow<List<TransferJob>> = _transfers
    private val _listing = MutableStateFlow<RemoteListing?>(null)
    /** The PC's folder last listed; null while the one asked for is coming. */
    val listing: StateFlow<RemoteListing?> = _listing
    private val _note = MutableStateFlow<Note?>(null)
    /** Why files could not go, that a transfer was cut off, when a relay choice applies: said once. */
    val note: StateFlow<Note?> = _note
    /** Where files from the PC go (PhoneStorage.receiveFolder: the shared Download/Queqiao where the app may write). */
    @Volatile var receiveFolder: File = PhoneStorage.ownFolder(context)
        private set
    private val _pcNotice = MutableStateFlow<Note?>(null)
    /**
     * What the PC (or the account server) says during a session, shown whole over the picture: why its sound does not
     * come (security software there refusing Queqiao the recording), its speakers muted and the like.
     */
    val pcNotice: StateFlow<Note?> = _pcNotice

    /** [text] said once: over the picture during a session, a short message elsewhere. */
    fun say(text: String) {
        if (_screen.value is Screen.Session) _pcNotice.value = Note(text) else _note.value = Note(text)
    }

    private val _relayChoice = MutableStateFlow(
        RelayChoice(prefs.getBoolean(RELAY_ALWAYS, false), prefs.getString(RELAY_SERVER, "") ?: ""),
    )
    /** How sessions reach the PC (the Network page's relay switch and relay server). */
    val relayChoice: StateFlow<RelayChoice> = _relayChoice
    private val _relays = MutableStateFlow<List<RelayServer>>(emptyList())
    /** The relay servers the account offers ([askRelays]). */
    val relays: StateFlow<List<RelayServer>> = _relays
    private val _microphone = MutableStateFlow(MicrophoneState())
    /** The phone's microphone to the PC as the core last said ([microphone]). */
    val microphone: StateFlow<MicrophoneState> = _microphone
    /** Records while the core says so; a problem is said over the picture. */
    private val recorder by lazy { MicRecorder(handle, app) { problem -> say(app.getString(problem)) } }
    private val _helping = MutableStateFlow(false)
    /** A help request is waiting for its answer. */
    val helping: StateFlow<Boolean> = _helping
    private val app = context.applicationContext
    var ownDeviceId = ""
        private set

    /**
     * The PC whose session the app's last run had when it was cut off (swiped away from the recent apps on a phone
     * that kills the app then, as MIUI does, or closed by Android): its id, taken once at the start. That PC still
     * holds the session until it gives up waiting for the phone (about a minute), and its card says this phone controls
     * it (a user, 2026-12-07: "after closing the app and reopening it, the previous connection is still active"): the
     * app ends it once the device list comes ([endLeftSession]).
     */
    @Volatile private var leftSession: String? =
        prefs.getString(LIVE_SESSION, null).also { if (it != null) prefs.edit().remove(LIVE_SESSION).apply() }

    /** The PC whose left-behind session the app ended ([endLeftSession]): a Connect to it takes it over unasked. */
    @Volatile private var endedLeft: String? = null

    /**
     * [device]'s card says this phone controls it, and it is the session the app's last run left behind: a Connect
     * takes it over without asking (the person would be asked whether to disconnect their own phone).
     */
    fun heldByLastRun(device: Device): Boolean =
        device.id == endedLeft && device.controlledBy.isNotEmpty() &&
            device.controlledBy == _devices.value.firstOrNull { it.id == ownDeviceId }?.name

    init {
        thread(name = "queqiao-events", isDaemon = true) {
            while (true) {
                val event = Core.nextEvent(handle, 500) ?: continue
                try {
                    onEvent(JSONObject(event))
                } catch (_: Exception) {
                }
            }
        }
        // What this phone decodes in hardware, and what its decoders take: with H.265 the PC's "Automatic" may send it;
        // the PC is never asked for a picture larger than the decoders decode as fast as it comes.
        val decoders = JSONObject().put("hevc", hardwareHevc())
        DeviceCodecs.limits(MediaFormat.MIMETYPE_VIDEO_AVC)?.let { decoders.put("h264", it) }
        DeviceCodecs.limits(MediaFormat.MIMETYPE_VIDEO_HEVC)?.let { decoders.put("h265", it) }
        command(JSONObject().put("decoders", decoders))
        // Where files from the PC go: checked on disk, so not on the caller's thread.
        thread(name = "queqiao-files-folder", isDaemon = true) { refreshFilesFolder() }
        watchNetwork()
        sendRelayChoice()
        // The saved login, if there is one.
        command(JSONObject().put("resume", JSONObject()))
    }

    /**
     * Whether a hardware decoder of this phone takes H.265 (a software one is too slow for a PC's screen): the one the
     * video decoder would choose, so no alias, secure-only or known-bad decoder counts.
     */
    private fun hardwareHevc(): Boolean = DeviceCodecs.hasHardware(MediaFormat.MIMETYPE_VIDEO_HEVC)

    fun command(json: JSONObject): Boolean = Core.command(handle, json.toString())

    /** The login page: an account that exists (a name the server does not know is refused, never made). */
    fun logIn(server: String, pin: String, user: String, password: String) {
        _busy.value = true
        _error.value = ""
        command(JSONObject().put("login", loginFields(server, pin, user, password)))
    }

    /** The sign-up page: a new account, the password typed twice (the core checks both and the server's rules). */
    fun signUp(server: String, pin: String, user: String, password: String, repeat: String) {
        _busy.value = true
        _error.value = ""
        command(JSONObject().put("sign_up", loginFields(server, pin, user, password).put("repeat", repeat)))
    }

    private fun loginFields(server: String, pin: String, user: String, password: String): JSONObject =
        JSONObject().put("server", server.trim()).put("pin", pin.trim().lowercase())
            .put("user", user.trim()).put("password", password)

    /** What the last page was told, cleared (going from the login page to the sign-up page or back). */
    fun clearError() {
        _error.value = ""
    }

    /**
     * A login or sign-up the server refused, in the phone's language (the server answers in English words of its own:
     * a person read "wrong user name or password" as "nothing happens", 2026-12-05). Anything else as it came.
     */
    private fun refusalText(message: String): String {
        val minutes = Regex("^too many failed logins: try again in (\\d+) minutes$").find(message)
        val signups = Regex("^too many new accounts from this address: try again in (\\d+) minutes$").find(message)
        return when {
            message == "wrong user name or password" -> app.getString(R.string.login_wrong)
            minutes != null -> minutes.groupValues[1].toInt().let { app.resources.getQuantityString(R.plurals.login_too_many, it, it) }
            signups != null -> signups.groupValues[1].toInt().let { app.resources.getQuantityString(R.plurals.signup_too_many, it, it) }
            message == "that user name is taken" -> app.getString(R.string.name_taken)
            message.contains("devices, the most it may have") -> app.getString(R.string.devices_full)
            else -> message
        }
    }

    /** Why the core did not send the login or sign-up form (its "problem"), in the phone's language. */
    private fun problemText(problem: String): String? = when (problem) {
        "server" -> app.getString(R.string.fill_in_server)
        "missing" -> app.getString(R.string.fill_in_login)
        "name" -> app.getString(R.string.name_rules)
        "password" -> app.getString(R.string.password_rules)
        "repeat" -> app.getString(R.string.passwords_differ)
        else -> null
    }

    fun logOut() {
        command(JSONObject().put("log_out", JSONObject()))
    }

    /**
     * A session with [device]; [takeOver]: from the device of the account controlling it (the person confirmed);
     * [directOnce]: this once without "always through a relay server" (the person's click after no relay could carry it).
     */
    /**
     * The session is for files only (the device list's Files; the user, 2026-12-02: "start a file transfer directly,
     * without opening the remote desktop view"): the files screen from the start, no picture (paused), and leaving it
     * ends the session.
     */
    var filesOnly = false
        private set

    /**
     * A connect asked for whose first word ("connecting", or why not) has not come yet: an "ended" before it is the
     * session before's (a Back and then Connect, or the core ending it for this one), and must not send this new one
     * back to the device list (the user, 2026-12-02: Connect "has no effect and gets stuck" after a phone was idle).
     */
    private var connectPending = false
    private var attempt = 0L
    private var activeAttempt = 0L

    @Synchronized
    fun connect(device: Device, takeOver: Boolean = false, directOnce: Boolean = false, filesOnly: Boolean = false) {
        this.filesOnly = filesOnly
        connectPending = true
        activeAttempt = ++attempt
        _transfers.value = emptyList()
        _listing.value = null
        _pcNotice.value = null
        _session.value = SessionState()
        _figures.value = Figures()
        _superScreen.value = SuperScreen()
        _screens.value = Screens()
        _inputKinds.value = InputKinds()
        _pointer.value = RemotePointer()
        _pointerVisible.value = true
        _decoderLimit.value = 0
        _screen.value = Screen.Session(device)
        // Let the core negotiate while Android starts the foreground service.
        val request = JSONObject().put("device", device.id).put("take_over", takeOver)
            .put("direct_once", directOnce).put("attempt", activeAttempt)
        if (!command(JSONObject().put("connect", request))) {
            connectPending = false
            _session.value = SessionState(stage = "failed", message = app.getString(R.string.connect_not_started))
            return
        }
        // Kept until the session ends here: a run cut off before (swiped away) leaves it for the next ([leftSession]).
        prefs.edit().putString(LIVE_SESSION, device.id).apply()
        SessionService.start(app, device.name)
    }

    /** Ends another device's session with [device] (the being-controlled banner's Disconnect). */
    fun endControl(device: Device) = command(JSONObject().put("end_control", device.id))

    @Synchronized
    fun disconnect() {
        command(JSONObject().put("disconnect", JSONObject()))
        prefs.edit().remove(LIVE_SESSION).apply()
        _screen.value = Screen.Devices
        SessionService.stop(app)
    }

    fun removeDevice(device: Device) {
        command(JSONObject().put("remove_device", device.id))
    }

    /** [device] gets a name the account server keeps for all the account's devices; blank: its own name back. */
    fun renameDevice(device: Device, name: String) {
        command(JSONObject().put("rename_device", JSONObject().put("id", device.id).put("name", name.trim())))
    }

    // Input: the picture's 0..1 coordinates, buttons, the wheel, keys by scancode.
    fun move(x: Float, y: Float) =
        command(JSONObject().put("move", JSONObject().put("x", x.toDouble()).put("y", y.toDouble())))

    fun button(name: String, down: Boolean) =
        command(JSONObject().put("button", JSONObject().put("button", name).put("down", down)))

    fun wheel(delta: Int, horizontal: Boolean = false) =
        command(JSONObject().put("wheel", JSONObject().put("delta", delta).put("horizontal", horizontal)))

    fun key(scancode: Int, extended: Boolean, down: Boolean) =
        command(
            JSONObject().put(
                "key",
                JSONObject().put("scancode", scancode).put("extended", extended).put("down", down),
            ),
        )

    fun remote(command: String) = command(JSONObject().put("command", command))

    fun password(text: String) = command(JSONObject().put("password", text))

    fun sendClipboard(text: String) = command(JSONObject().put("clipboard", text))

    /** Text typed on the PC as characters (any language). */
    fun typeText(text: String) = command(JSONObject().put("text", text))

    /** A relative pointer move in mouse counts (that PC's pointer hidden: games read movement, not positions). */
    /** Tablet touch mode: the fingers now, each (id, x, y) with x and y 0..1 on that PC's screen; empty: all up. */
    fun touch(points: List<Triple<Int, Float, Float>>, cancel: Boolean = false) {
        val list = JSONArray()
        for ((id, x, y) in points) list.put(JSONArray().put(id).put(x.toDouble()).put(y.toDouble()))
        command(JSONObject().put("touch", JSONObject().put("points", list).put("cancel", cancel)))
    }

    /** A game controller's state ([Controllers]): XInput's button bits, triggers 0..1, sticks -1..1 (up positive). */
    fun gamepad(index: Int, state: Controllers.State) = command(
        JSONObject().put(
            "gamepad",
            JSONObject().put("index", index).put("buttons", state.buttons)
                .put("lt", state.lt.toDouble()).put("rt", state.rt.toDouble())
                .put("lx", state.lx.toDouble()).put("ly", state.ly.toDouble())
                .put("rx", state.rx.toDouble()).put("ry", state.ry.toDouble()),
        ),
    )

    fun gamepadGone(index: Int) = command(JSONObject().put("gamepad_gone", index))

    fun delta(dx: Int, dy: Int) = command(JSONObject().put("delta", JSONObject().put("dx", dx).put("dy", dy)))

    /**
     * The app left the phone's screen ([paused]) or came back: the PC makes no pictures and sends no sound meanwhile;
     * back, a keyframe at once, and the sound when [sound] (the app's switch).
     */
    fun pause(paused: Boolean, sound: Boolean) =
        command(JSONObject().put("pause", JSONObject().put("paused", paused).put("sound", sound)))

    /** The relay switch and relay server: kept, and the session reconnects with them (the core says when: a note). */
    fun chooseRelay(choice: RelayChoice) {
        _relayChoice.value = choice
        prefs.edit().putBoolean(RELAY_ALWAYS, choice.always).putString(RELAY_SERVER, choice.server).apply()
        sendRelayChoice()
    }

    private fun sendRelayChoice() {
        val choice = _relayChoice.value
        command(JSONObject().put("relay", JSONObject().put("always", choice.always).put("server", choice.server)))
    }

    /** The account's relay servers, to choose from: they come in [relays]. */
    fun askRelays() = command(JSONObject().put("relays", JSONObject()))

    fun setSyncClipboard(on: Boolean) {
        _syncClipboard.value = on
        prefs.edit().putBoolean(SYNC_CLIPBOARD, on).apply()
    }

    /**
     * The app has the phone's focus again during a session: the phone's clipboard text goes to the PC when it is new
     * (not what came from the PC, not sent already) and the clipboard is shared. Android lets an app read the
     * clipboard only while it has the focus (10+), so this is when. True when something was sent (the app says so).
     */
    fun clipboardOnFocus(): Boolean {
        if (!_syncClipboard.value || _screen.value !is Screen.Session) return false
        val manager = app.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        val clip = try {
            manager.primaryClip
        } catch (_: Exception) {
            null
        }
        // A clip its app marked sensitive (a password from a password manager, Android 13+) is never sent by itself.
        if (clip?.description?.extras?.getBoolean(SENSITIVE_CLIP, false) == true) return false
        val text = try {
            clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(app)?.toString()
        } catch (_: Exception) {
            null
        }
        if (text.isNullOrEmpty() || text == clipFromPc || text == clipSent) return false
        clipSent = text
        sendClipboard(text)
        return true
    }

    /**
     * The phone's default network watched (Android's NetworkCallback): a new one during a session makes the core look
     * at its network at once (not at its next check, up to 2 s later); and whether it is metered (mobile data, a
     * hotspot) for the data warning.
     */
    private fun watchNetwork() {
        val manager = app.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
        // The phone's own networks to the core ([PhoneNetworks]): now, before the saved login connects, and again
        // whenever one comes, goes or changes (a VPN too: the Network page's note).
        sendNetworks(manager)
        try {
            val all = NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                .build()
            manager.registerNetworkCallback(all, object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) = sendNetworks(manager)

                override fun onLost(network: Network) = sendNetworks(manager)

                override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) =
                    sendNetworks(manager)

                override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) =
                    sendNetworks(manager)
            })
        } catch (_: Exception) {
        }
        try {
            manager.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
                private var current: Network? = null

                override fun onAvailable(network: Network) {
                    if (current != null && current != network) networkChanged()
                    current = network
                }

                override fun onLost(network: Network) {
                    if (current == network) {
                        current = null
                        networkChanged()
                    }
                }

                override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                    _metered.value = !capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                }
            })
        } catch (_: Exception) {
        }
    }

    /** The phone's own networks to the core when they differ from what it was told last. */
    private fun sendNetworks(manager: ConnectivityManager) {
        synchronized(this) {
            val seen = PhoneNetworks.seen(manager) ?: return
            _vpn.value = seen.vpn
            val text = seen.list.toString()
            if (text == networksSent) return
            networksSent = text
            command(JSONObject().put("networks", seen.list))
        }
    }

    private fun networkChanged() {
        if (_screen.value is Screen.Session) command(JSONObject().put("network_changed", JSONObject()))
    }

    // Files (Files.kt, the core's files.rs).

    /** A session is open with a PC that files can go to and come from. */
    val sessionOpen: Boolean
        get() = _screen.value is Screen.Session && _session.value.stage.let { it == "connected" || it == "picture" }

    /** Where files from the PC go, found again (the storage permission given, say) and told to the core. */
    fun refreshFilesFolder() {
        val folder = PhoneStorage.receiveFolder(app)
        receiveFolder = folder
        command(JSONObject().put("files_folder", folder.absolutePath))
    }

    /** The PC's folder [path] ("" : its places): the listing comes into [listing]. */
    fun listFolder(path: String) {
        _listing.value = null
        command(JSONObject().put("list_folder", path))
    }

    /** The PC's files and folders [paths] to the phone's folder. */
    fun fetch(paths: List<String>) =
        command(JSONObject().put("fetch", JSONObject().put("paths", JSONArray(paths))))

    /**
     * The phone's documents [uris] (picked) to the PC's folder [folder] ("" : its Queqiao downloads folder). Opened off
     * the caller's thread (a cloud document may be copied first).
     */
    fun sendFiles(uris: List<Uri>, folder: String) {
        if (uris.isEmpty()) return
        thread(name = "queqiao-send-files", isDaemon = true) { sendOpened(openFiles(uris), folder) }
    }

    /**
     * Documents opened for the core (blocking: a cloud document is copied first): their descriptors and names as
     * "send_files" takes them. Those that cannot be opened are told (a toast).
     */
    fun openFiles(uris: List<Uri>): JSONArray {
        val files = JSONArray()
        var unopened = 0
        for (uri in uris) {
            val opened = PhoneStorage.openForCore(app, uri)
            if (opened == null) {
                unopened++
                continue
            }
            files.put(JSONObject().put("fd", opened.first).put("name", opened.second))
        }
        if (unopened > 0) _note.value = Note(app.resources.getQuantityString(R.plurals.files_unopened, unopened, unopened))
        return files
    }

    /** Opened documents ([openFiles]) to the PC's folder [folder]: the core owns their descriptors from here. */
    fun sendOpened(files: JSONArray, folder: String) {
        if (files.length() == 0) return
        command(JSONObject().put("send_files", JSONObject().put("files", files).put("folder", folder)))
    }

    fun pauseTransfer(id: Int, paused: Boolean) =
        command(JSONObject().put("pause_transfer", JSONObject().put("id", id).put("paused", paused)))

    fun cancelTransfer(id: Int) = command(JSONObject().put("cancel_transfer", id))

    fun clearTransfers() = command(JSONObject().put("clear_transfers", JSONObject()))

    /** The foreground service while files move (FileTransferService), with their progress. */
    private fun keepAliveFor(jobs: List<TransferJob>) {
        val active = jobs.filter { !it.finished }
        if (active.isEmpty()) {
            FileTransferService.stop(app)
            return
        }
        val bytes = active.sumOf { it.bytes }
        val done = active.sumOf { it.bytesDone }
        FileTransferService.update(app, active.size, if (bytes > 0) (done * 100 / bytes).toInt() else -1)
    }

    /** Helping someone: their help ID and code (empty: the person there is asked). */
    fun help(id: String, code: String) {
        _helping.value = true
        _error.value = ""
        command(JSONObject().put("help", JSONObject().put("id", id.trim()).put("code", code.trim())))
    }

    fun wake(device: Device) = command(JSONObject().put("wake", device.id))

    fun picture(fps: Int, quality: String) =
        command(JSONObject().put("picture", JSONObject().put("fps", fps).put("quality", quality)))

    fun showScreen(n: Int) = command(JSONObject().put("screen", n))

    /**
     * Super Screen: the PC shows a virtual screen of `width` x `height` at `refresh` Hz and Windows' `scale` (%)
     * instead of its own screens (they go dark), until it is turned off (0 x 0) or the session ends.
     */
    fun superScreen(width: Int, height: Int, refresh: Int, scale: Int) = command(
        JSONObject().put(
            "super_screen",
            JSONObject().put("width", width).put("height", height).put("refresh", refresh).put("scale", scale),
        ),
    )

    /** The picture's short side at most `shortSide` pixels (1080, 720), or 0 for the PC's own screen size. */
    fun resolution(shortSide: Int) = command(JSONObject().put("resolution", shortSide))

    fun muteSpeakers(mute: Boolean) = command(JSONObject().put("mute_speakers", mute))

    /** The phone's microphone to the PC: the phone records once a program there records from it. */
    fun microphone(on: Boolean) = command(JSONObject().put("microphone", on))

    /** While the microphone goes there, that PC's default microphone is the one it comes out of (on unless off). */
    fun microphoneDefault(on: Boolean) = command(JSONObject().put("microphone_default", on))
    /** Off: the PC's speakers muted from here stay muted after the session. */
    fun restoreSpeakers(on: Boolean) = command(JSONObject().put("restore_speakers", on))

    /** The phone's clipboard text to the PC's clipboard. */
    fun sendPhoneClipboard(): Boolean {
        val manager = app.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        val text = manager.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(app)?.toString()
        if (text.isNullOrEmpty()) return false
        sendClipboard(text)
        return true
    }

    /**
     * The session the app's last run left behind ([leftSession]), ended on the first device list that has this phone
     * in it: only while that PC's card says this phone controls it (not another device that took it meanwhile).
     */
    private fun endLeftSession(devices: List<Device>) {
        val left = leftSession ?: return
        if (ownDeviceId.isEmpty() || devices.none { it.id == ownDeviceId }) return
        leftSession = null
        leftBehind(left, ownDeviceId, devices)?.let { device ->
            endedLeft = device.id
            endControl(device)
        }
    }

    /** Programs' names as the person reads them ("a program" where that PC's system does not name them). */
    private fun programs(names: org.json.JSONArray?): String {
        val named = (0 until (names?.length() ?: 0)).map { names!!.optString(it) }.filter { it.isNotEmpty() }.distinct()
        return if (named.isEmpty()) app.getString(R.string.mic_a_program) else named.joinToString(", ")
    }

    // Serialized with connect/disconnect. A failed or ended previous attempt
    // cannot stop the new service or take this screen back to the device list.
    @Synchronized
    private fun sessionEvent(s: JSONObject) {
        if (s.has("attempt") && s.optLong("attempt") != activeAttempt) return
        val state = _session.value
        val stage = s.optString("state")
        if (stage == "ended" && connectPending) return
        if (stage == "connecting" || stage == "failed" || stage == "busy") connectPending = false
        if (stage == "ended" || stage == "failed" || stage == "busy") {
            SessionService.stop(app)
            prefs.edit().remove(LIVE_SESSION).apply()
        }
        _session.value = when (stage) {
            "path" -> state.copy(
                relayed = s.optBoolean("relayed"),
                path = s.optString("path"),
                relay = s.optString("relay"),
                relayZh = s.optString("relay_zh"),
                transport = s.optString("transport"),
                network = s.optString("network"),
                pathMetered = if (s.has("metered") && !s.isNull("metered")) s.optBoolean("metered") else null,
            )
            "failed" -> state.copy(
                stage = "failed",
                message = s.optString("message"),
                noRelay = s.optBoolean("no_relay"),
            )
            // Another device has the PC: the session screen asks whether to take control.
            "busy" -> state.copy(
                stage = "busy",
                controller = s.optString("controller"),
                mayTakeOver = s.optBoolean("may_take_over"),
            )
            "ended" -> {
                FileTransferService.stop(app)
                if (s.optBoolean("files_cut_off")) {
                    _note.value = Note(app.getString(R.string.files_cut_off))
                }
                if (_screen.value is Screen.Session) _screen.value = Screen.Devices
                state.copy(stage = "ended", message = s.optString("why"))
            }
            else -> state.copy(stage = s.optString("state"))
        }
    }

    private fun onEvent(event: JSONObject) {
        when {
            event.has("logged_in") -> {
                val login = event.getJSONObject("logged_in")
                ownDeviceId = login.optString("device")
                _busy.value = false
                _error.value = ""
                if (_screen.value is Screen.Login) _screen.value = Screen.Devices
            }
            event.has("logged_out") -> {
                _busy.value = false
                _screen.value = Screen.Login
            }
            event.has("devices") -> {
                val list = event.getJSONArray("devices")
                _devices.value = (0 until list.length()).map {
                    val d = list.getJSONObject(it)
                    Device(
                        d.getString("id"), d.getString("name"), d.optBoolean("online"), d.optBoolean("controllable"),
                        d.optString("controlled_by"),
                    )
                }
                endLeftSession(_devices.value)
            }
            event.has("error") -> {
                val error = event.getJSONObject("error")
                _busy.value = false
                _helping.value = false
                _error.value = problemText(error.optString("problem")) ?: refusalText(error.optString("message"))
                if (error.optString("what") == "server" && _screen.value is Screen.Devices) {
                    _error.value = error.optString("message")
                }
            }
            event.has("session") -> sessionEvent(event.getJSONObject("session"))
            event.has("password_needed") -> {
                val asked = event.getJSONObject("password_needed")
                val reason = asked.optString("reason")
                val tries = asked.optInt("tries_left")
                if (reason == "OnlyTheOwner" || tries <= 0) {
                    // Nothing to type here: the person at that PC unlocks it (as the PC's own viewer says).
                    _note.value = Note(app.getString(R.string.pc_password_owner_only))
                    _session.value = _session.value.copy(passwordNeeded = false)
                } else {
                    _session.value = _session.value.copy(
                        passwordNeeded = true, passwordReason = reason, passwordTries = tries, passwordWrong = false,
                    )
                }
            }
            event.has("password_result") -> {
                val result = event.getJSONObject("password_result")
                _session.value = if (result.optBoolean("ok")) {
                    _session.value.copy(passwordNeeded = false, passwordWrong = false)
                } else {
                    _session.value.copy(passwordTries = result.optInt("tries_left"), passwordWrong = true)
                }
            }
            event.has("clipboard") -> {
                // The PC's clipboard on the phone, when shared.
                val text = event.optString("clipboard")
                _clipboard.value = text
                if (!_syncClipboard.value) return
                clipFromPc = text
                Handler(Looper.getMainLooper()).post {
                    val manager = app.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                    manager.setPrimaryClip(ClipData.newPlainText("Queqiao", text))
                }
            }
            event.has("stats") -> {
                val s = event.getJSONObject("stats")
                _figures.value = Figures(
                    fps = s.optDouble("fps", 0.0),
                    mbps = s.optDouble("mbps", 0.0),
                    rttMs = if (s.isNull("rtt_ms")) null else s.optDouble("rtt_ms"),
                    relayed = s.optBoolean("relayed"),
                    lossPercent = if (s.isNull("loss") || !s.has("loss")) null else s.optDouble("loss"),
                    agentMs = if (s.isNull("agent_ms") || !s.has("agent_ms")) null else s.optDouble("agent_ms"),
                    mbTotal = s.optDouble("mb_total", 0.0),
                )
            }
            event.has("super_screen") -> {
                val s = event.getJSONObject("super_screen")
                _superScreen.value = SuperScreen(
                    on = s.optBoolean("on"), width = s.optInt("width"), height = s.optInt("height"),
                    note = s.optString("note"),
                )
            }
            event.has("pointer") -> {
                val p = event.getJSONObject("pointer")
                _pointer.value = pointerOf(p) ?: return
            }
            event.has("pointer_visible") -> _pointerVisible.value = event.optBoolean("pointer_visible", true)
            event.has("decoder_limit") -> _decoderLimit.value = event.optInt("decoder_limit")
            event.has("input_kinds") -> {
                val kinds = event.getJSONObject("input_kinds")
                _inputKinds.value = InputKinds(true, kinds.optBoolean("touch"), kinds.optInt("gamepads"))
            }
            event.has("screens") -> {
                val s = event.getJSONObject("screens")
                val sizes = s.optJSONArray("sizes") ?: JSONArray()
                _screens.value = Screens(
                    (0 until sizes.length()).map { i ->
                        val size = sizes.optJSONArray(i)
                        (size?.optInt(0) ?: 0) to (size?.optInt(1) ?: 0)
                    },
                    s.optInt("current"),
                )
            }
            event.has("transfers") -> {
                val jobs = TransferJob.listOf(event.getJSONArray("transfers"))
                _transfers.value = jobs
                keepAliveFor(jobs)
            }
            event.has("listing") -> _listing.value = RemoteListing.of(event.getJSONObject("listing"))
            event.has("files_problem") -> {
                _note.value = Note(app.getString(R.string.files_problem, event.optString("files_problem")))
            }
            // A security notice from the account server: the phone's notification (SecurityNotices), and a short
            // message here.
            event.has("security") -> {
                val notice = event.getJSONObject("security")
                val name = notice.optString("name").filter { !it.isISOControl() }.take(64)
                val (title, text) = when (notice.optString("kind")) {
                    "device_joined" -> app.getString(R.string.security_new_device_title) to
                        app.getString(R.string.security_new_device, name)
                    "device_key_changed" -> app.getString(R.string.security_new_key_title) to
                        app.getString(R.string.security_new_key, name)
                    "password_changed" -> app.getString(R.string.security_logged_out_title) to
                        app.getString(R.string.security_logged_out)
                    else -> return
                }
                SecurityNotices.show(app, title, text)
                _note.value = Note(text)
            }
            // A notice from the PC or the server: over the picture during a session, a short message elsewhere.
            event.has("notice") -> {
                val said = event.optString("notice")
                val failed = SCREEN_FAILED.matchEntire(said)
                val sizeFailed = SIZE_FAILED.matchEntire(said)
                val micPlays = MIC_PLAYS.matchEntire(said)
                val text = when {
                    // The core's protocol.rs NO_SCREEN_STAND_IN, in the phone's language.
                    said == "That PC has no screen on (a laptop with its lid closed, or no monitor plugged in): " +
                        "Queqiao shows a virtual screen instead during this session." ->
                        app.getString(R.string.no_screen_stand_in)
                    // A switch of screens refused or failed there (the agent's words, which the core reads too).
                    said == SCREEN_NOT_NOW -> app.getString(R.string.screen_not_now)
                    failed != null -> app.getString(
                        R.string.screen_failed, failed.groupValues[1].toInt(), failed.groupValues[2].toInt(),
                    )
                    // A picture size chosen here that the PC could not encode: its size before, again (session.rs).
                    sizeFailed != null -> app.getString(
                        R.string.size_failed, sizeFailed.groupValues[1].toInt(), sizeFailed.groupValues[2].toInt(),
                    )
                    // The phone's microphone as that PC took it, or could not (the agent's session.rs). Its stop is
                    // the person's own doing: nothing said.
                    micPlays != null -> app.getString(R.string.mic_plays, micPlays.groupValues[1])
                    said == MIC_STOPPED -> ""
                    said.startsWith(MIC_NO_VIRTUAL) -> app.getString(R.string.mic_no_virtual)
                    said.startsWith(MIC_NO_MAC) -> app.getString(R.string.mic_no_mac)
                    said.startsWith(MIC_HELPER) -> app.getString(R.string.mic_helper)
                    else -> said
                }
                if (text.isNotEmpty()) say(text)
            }
            // The phone's microphone: recorded while the core says so; what that PC says of it in the phone's words.
            event.has("microphone") -> {
                val m = event.getJSONObject("microphone")
                val listening = m.optJSONArray("listening")
                val elsewhere = m.optJSONArray("elsewhere")
                val state = MicrophoneState(
                    on = m.optBoolean("on"),
                    record = m.optBoolean("record"),
                    tells = if (m.has("tells") && !m.isNull("tells")) m.optBoolean("tells") else null,
                    refused = m.optBoolean("refused"),
                    listening = (0 until (listening?.length() ?: 0)).map { listening!!.optString(it) },
                    elsewhere = (0 until (elsewhere?.length() ?: 0)).mapNotNull { i ->
                        elsewhere!!.optJSONArray(i)?.let { it.optString(0) to it.optString(1) }
                    },
                )
                _microphone.value = state
                recorder.record(state.record)
                val restart = m.optJSONObject("restart")
                val heard = m.optJSONArray("heard")
                when {
                    restart != null -> say(
                        app.getString(
                            if (m.optBoolean("as_default", true)) R.string.mic_restart else R.string.mic_restart_choose,
                            programs(restart.optJSONArray("programs")), restart.optString("microphone"),
                        ),
                    )
                    heard != null -> say(app.getString(R.string.mic_heard, programs(heard)))
                }
            }
            event.has("relays") -> {
                val list = event.getJSONArray("relays")
                _relays.value = (0 until list.length()).map {
                    val r = list.getJSONObject(it)
                    RelayServer(r.optString("name"), r.optString("place"), r.optString("place_zh"))
                }.filter { it.name.isNotEmpty() }
            }
            event.has("relay_choice") -> {
                val now = event.getJSONObject("relay_choice").optBoolean("now")
                _note.value = Note(app.getString(if (now) R.string.relay_now else R.string.relay_next))
            }
            event.has("help_granted") -> synchronized(this) {
                val g = event.getJSONObject("help_granted")
                activeAttempt = 0L
                connectPending = false
                filesOnly = false
                _helping.value = false
                _session.value = SessionState()
                _figures.value = Figures()
                _screen.value = Screen.Session(Device(g.optString("id"), g.optString("name"), true, true))
                SessionService.start(app, g.optString("name"))
            }
        }
    }

    companion object {
        @Volatile private var instance: Engine? = null
        private const val SYNC_CLIPBOARD = "sync_clipboard"
        /** The agent's words when another screen cannot be shown now, and when the one asked for failed. */
        private const val SCREEN_NOT_NOW = "the screen can be changed once this PC's own desktop takes input again"
        private val SCREEN_FAILED = Regex("screen (\\d{1,3}) cannot be shown; screen (\\d{1,3}) again")
        private val SIZE_FAILED = Regex("that picture size failed on this PC: (\\d{1,5})x(\\d{1,5}) again")
        // The agent's words for the viewer's microphone (its session.rs).
        private val MIC_PLAYS =
            Regex("your microphone plays into \"[^\"]*\" on that PC; its programs hear it on the microphone \"([^\"]*)\"")
        private const val MIC_STOPPED = "the microphone from you stopped"
        private const val MIC_NO_VIRTUAL = "that PC has no virtual microphone"
        private const val MIC_NO_MAC = "Queqiao's virtual microphone is not installed on that Mac"
        private const val MIC_HELPER = "someone helping from another account cannot send a microphone"
        private const val RELAY_ALWAYS = "relay_always"
        private const val RELAY_SERVER = "relay_server"
        /** The PC of the session going on now (its id), kept while it lasts ([leftSession]). */
        private const val LIVE_SESSION = "live_session"
        /** ClipDescription.EXTRA_IS_SENSITIVE (Android 13+), by its value so older SDK levels compile the same. */
        private const val SENSITIVE_CLIP = "android.content.extra.IS_SENSITIVE"

        /** A pointer event's picture: straight ARGB pixels (little-endian, base64) into a Bitmap. */
        fun pointerOf(p: JSONObject): RemotePointer? = try {
            val width = p.getInt("width")
            val height = p.getInt("height")
            val bytes = Base64.decode(p.getString("argb"), Base64.DEFAULT)
            if (width <= 0 || height <= 0 || bytes.size < width * height * 4) {
                null
            } else {
                val pixels = IntArray(width * height) { i ->
                    (bytes[4 * i].toInt() and 0xFF) or ((bytes[4 * i + 1].toInt() and 0xFF) shl 8) or
                        ((bytes[4 * i + 2].toInt() and 0xFF) shl 16) or ((bytes[4 * i + 3].toInt() and 0xFF) shl 24)
                }
                RemotePointer(
                    Bitmap.createBitmap(pixels, width, height, Bitmap.Config.ARGB_8888),
                    p.optInt("hot_x"), p.optInt("hot_y"),
                )
            }
        } catch (_: Exception) {
            null
        }

        fun get(context: Context): Engine =
            instance ?: synchronized(this) {
                instance ?: Engine(context.applicationContext).also { instance = it }
            }

        private fun deviceName(): String {
            val model = Build.MODEL ?: "Android"
            val maker = Build.MANUFACTURER ?: ""
            return if (model.startsWith(maker, ignoreCase = true)) model else "$maker $model".trim()
        }
    }
}

/**
 * Of [devices], the one whose session the app's last run left behind ([left], its id) if its card still says this
 * phone ([ownId]) controls it; null otherwise (that PC ended it already, or another device controls it now). A device
 * is named by the account server's name for it, the same in the list and as a PC's controller.
 */
internal fun leftBehind(left: String, ownId: String, devices: List<Device>): Device? {
    val own = devices.firstOrNull { it.id == ownId } ?: return null
    return devices.firstOrNull {
        it.id == left && it.id != ownId && it.controlledBy.isNotEmpty() && it.controlledBy == own.name
    }
}
