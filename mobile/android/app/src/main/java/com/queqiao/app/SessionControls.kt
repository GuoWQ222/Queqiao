package com.queqiao.app

import android.content.Context
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.waterfall
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/*
 * The session's controls: a quick rail on the screen's edge (the right in landscape, the bottom in portrait), put away
 * to a magpie tab that can be dragged to any edge, and the control center it opens: quick tiles, the input mode, and
 * pages for the picture, security and privacy, shortcut keys and the network. Also the figures shown on the picture and
 * the gesture guide of a first session.
 */

/** The control center's pages. */
enum class ControlPage {
    Main, SuperScreen, Screens, Display, Security, More, Shortcuts, Network, Peripherals, Controllers, Keyboards, Mice,
    Microphone;

    /** The page a back goes to: the one it opens from (Peripherals for its four, the main page for the others). */
    val parent: ControlPage
        get() = when (this) {
            Controllers, Keyboards, Mice, Microphone -> Peripherals
            else -> Main
        }
}

/**
 * The session's choices, for as long as the session screen is open (some kept for the next session). The picture's
 * choices, Super Screen and the zoom are kept for each PC ([pc], its device id: each phone and PC their own; the user,
 * 2026-12-05), a PC's first session starting from the picture's choices last made on this phone; the rest is the
 * phone's, whichever PC it controls.
 */
class SessionChoices(context: Context, private val pc: String) {
    private val prefs = context.getSharedPreferences("session", Context.MODE_PRIVATE)

    /** This PC's own key for [name]. */
    private fun mine(name: String) = pcKey(pc, name)

    /** Touch or mouse, kept for the next session (as the picture's choices below: the user, 2026-12-02). */
    var mode by mutableStateOf(
        if (prefs.getString(MODE, null) == "mouse") SessionView.Mode.Mouse else SessionView.Mode.Touch,
    )
    var turning by mutableStateOf(Turning.load(context))
    /** The keyboard panel is open ([KeyboardPanel]), on [keyboardTab]. */
    var keyboard by mutableStateOf(false)
    /** The keyboard panel's page, kept: the phone's keyboard (input method), the shortcuts or the PC's keyboard. */
    var keyboardTab by mutableStateOf(
        KeyboardTab.entries.firstOrNull { it.name == prefs.getString(KEYBOARD_TAB, null) } ?: KeyboardTab.Input,
    )
        private set
    /** The PC keyboard's Ctrl, Shift, Alt and Win stay down until the next key once tapped (kept; off). */
    var combineKeys by mutableStateOf(prefs.getBoolean(COMBINE_KEYS, false))
        private set

    var keyboardBackAsEsc by mutableStateOf(prefs.getBoolean(KEYBOARD_BACK_AS_ESC, false))
        private set

    fun keyboardBackAsEsc(on: Boolean) {
        keyboardBackAsEsc = on
        prefs.edit().putBoolean(KEYBOARD_BACK_AS_ESC, on).apply()
    }

    fun keyboardTab(tab: KeyboardTab) {
        keyboardTab = tab
        prefs.edit().putString(KEYBOARD_TAB, tab.name).apply()
    }

    fun combineKeys(on: Boolean) {
        combineKeys = on
        prefs.edit().putBoolean(COMBINE_KEYS, on).apply()
    }
    /** Nothing goes to the PC: the picture only (zoom and pan still work). */
    var viewOnly by mutableStateOf(false)
    /** The PC's sound plays on the phone (kept). */
    var phoneSound by mutableStateOf(prefs.getBoolean(PHONE_SOUND, true))
    /** The PC's own speakers are muted for the session (kept: muted again in the next one). */
    var pcMuted by mutableStateOf(prefs.getBoolean(PC_MUTED, false))
    /** When the session ends the PC's speakers go back to how they were (kept); off, they stay muted. */
    var restorePcSound by mutableStateOf(prefs.getBoolean(RESTORE_PC_SOUND, true))
    /**
     * The PC's monitors are dark for anyone there (the privacy screen). Kept for this PC only, as the desktop viewer
     * keeps it: dark again from its next session's first picture, and never carried to another PC (a user's report,
     * 2026-12-07: it had to be turned on again at every session).
     */
    var privacy by mutableStateOf(prefs.getBoolean(mine(PRIVACY), false))
        private set

    fun privacy(on: Boolean) {
        privacy = on
        prefs.edit().putBoolean(mine(PRIVACY), on).apply()
    }

    /**
     * The phone's microphone goes to this PC (Peripherals > Microphone). Kept for this PC only, as the desktop viewer
     * keeps it: on again from its next session's first picture, never carried to another PC; kept as chosen, also
     * when it could not go.
     */
    var microphone by mutableStateOf(prefs.getBoolean(mine(MICROPHONE), false))
        private set

    fun microphone(on: Boolean) {
        microphone = on
        prefs.edit().putBoolean(mine(MICROPHONE), on).apply()
    }

    /** While it goes there, that PC's default microphone is the one it comes out of (kept for this PC; on). */
    var microphoneDefault by mutableStateOf(prefs.getBoolean(mine(MICROPHONE_DEFAULT), true))
        private set

    fun microphoneDefault(on: Boolean) {
        microphoneDefault = on
        prefs.edit().putBoolean(mine(MICROPHONE_DEFAULT), on).apply()
    }

    /** A microphone button on the rail, to turn it on and off at once (shown by default). */
    var microphoneOnRail by mutableStateOf(prefs.getBoolean(MICROPHONE_ON_RAIL, true))
        private set

    fun microphoneOnRail(on: Boolean) {
        microphoneOnRail = on
        prefs.edit().putBoolean(MICROPHONE_ON_RAIL, on).apply()
    }
    // The picture's choices, kept for the next sessions (the user, 2026-12-02: "Queqiao should retain the values the
    // user selected next time when they connect"); sent to the PC with the first picture ([SessionActions.sendKept]).
    var quality by mutableStateOf(prefs.getString(mine(QUALITY), null) ?: prefs.getString(QUALITY, null) ?: "balanced")
    var fps by mutableStateOf(prefs.getInt(mine(FPS), prefs.getInt(FPS, 60)))
    /** The picture's short side at most (1080, 720), or 0: the PC's own size. */
    var resolution by mutableStateOf(prefs.getInt(mine(RESOLUTION), prefs.getInt(RESOLUTION, 0)))
    /** The highest bitrate, kbit/s, instead of the quality's (a custom bitrate); 0: the quality's. */
    var maxBitrate by mutableStateOf(prefs.getInt(mine(MAX_BITRATE), prefs.getInt(MAX_BITRATE, 0)))

    /**
     * A picture size asked for and not yet seen working (its short side; 0: none) and when (wall clock), written at
     * once (commit, not apply: the app may die right after). A session that ends, or an app that dies, before the
     * pictures went on for a while at that size leaves it here, and the next session starts at the PC's own size
     * instead of asking for it again (a user's report, 2026-12-05: 1080p chosen on a tablet, the app closed, and closed
     * again at every Connect until the size was set back). Read from the preferences each time: a session's choices
     * made again (the activity made again) see the same trial. This PC's, as its size; else one left for the phone as
     * a whole (by an app before sizes were kept for each PC), which this session settles.
     */
    val sizeTrial: Int get() = prefs.getInt(mine(SIZE_TRIAL), 0).takeIf { it != 0 } ?: prefs.getInt(SIZE_TRIAL, 0)
    val sizeTrialAt: Long
        get() = if (prefs.getInt(mine(SIZE_TRIAL), 0) != 0) prefs.getLong(mine(SIZE_TRIAL_AT), 0L) else
            prefs.getLong(SIZE_TRIAL_AT, 0L)

    // commit: on the disk before the size is asked for (apply writes later, and the app may die first).
    @android.annotation.SuppressLint("ApplySharedPref")
    fun sizeTrial(shortSide: Int) {
        prefs.edit()
            .putInt(mine(SIZE_TRIAL), shortSide)
            .putLong(mine(SIZE_TRIAL_AT), if (shortSide == 0) 0L else System.currentTimeMillis())
            .putInt(SIZE_TRIAL, 0)
            .putLong(SIZE_TRIAL_AT, 0L)
            .commit()
    }

    /** The kept choices written as they are now: the picture's for this PC, and as the phone's last ones. */
    fun keep() {
        prefs.edit()
            .putString(MODE, if (mode == SessionView.Mode.Mouse) "mouse" else "touch")
            .putBoolean(PHONE_SOUND, phoneSound)
            .putBoolean(PC_MUTED, pcMuted)
            .putBoolean(RESTORE_PC_SOUND, restorePcSound)
            .putString(mine(QUALITY), quality)
            .putInt(mine(FPS), fps)
            .putInt(mine(RESOLUTION), resolution)
            .putInt(mine(MAX_BITRATE), maxBitrate)
            .putString(QUALITY, quality)
            .putInt(FPS, fps)
            .putInt(RESOLUTION, resolution)
            .putInt(MAX_BITRATE, maxBitrate)
            .apply()
    }

    /** The small window (picture in picture) by itself when the app is left during a session (kept; off by default). */
    var smallWindowAuto by mutableStateOf(prefs.getBoolean(SMALL_WINDOW_AUTO, false))
        private set

    fun smallWindowAuto(on: Boolean) {
        smallWindowAuto = on
        prefs.edit().putBoolean(SMALL_WINDOW_AUTO, on).apply()
    }
    /** Windows' scale (%) chosen for a Super Screen; null: from its size ([superScaleFor]). Kept for this PC. */
    var superScale by mutableStateOf(prefs.getInt(mine(SUPER_SCALE), 0).takeIf { it > 0 })
        private set
    /** Super Screen was on when this PC's last session ended: on again once its picture is here. */
    var superScreenOn = prefs.getBoolean(mine(SUPER_ON), false)
        private set

    fun superScale(scale: Int) {
        superScale = scale
        prefs.edit().putInt(mine(SUPER_SCALE), scale).apply()
    }

    fun superScreenOn(on: Boolean) {
        superScreenOn = on
        prefs.edit().putBoolean(mine(SUPER_ON), on).apply()
    }

    /** This PC's zoom as last left: the zoom (1 = the whole picture) and the picture's point at the view's centre. */
    val zoom: Triple<Float, Float, Float>
        get() = Triple(
            prefs.getFloat(mine(ZOOM), 1f), prefs.getFloat(mine(ZOOM_X), 0.5f), prefs.getFloat(mine(ZOOM_Y), 0.5f),
        )

    fun zoomed(zoom: Float, cx: Float, cy: Float) {
        prefs.edit().putFloat(mine(ZOOM), zoom).putFloat(mine(ZOOM_X), cx).putFloat(mine(ZOOM_Y), cy).apply()
    }

    /** Moves go as movement while that PC hides its pointer (kept for the next session; on by default). */
    var gameMouse by mutableStateOf(prefs.getBoolean(GAME_MOUSE, true))
        private set
    /** The mouse's buttons and wheel on the screen in mouse mode ([MouseButtons]; kept, on by default). */
    var mouseButtons by mutableStateOf(prefs.getBoolean(MOUSE_BUTTONS, true))
        private set

    fun mouseButtons(on: Boolean) {
        mouseButtons = on
        prefs.edit().putBoolean(MOUSE_BUTTONS, on).apply()
    }
    /** Screen touch: the fingers go to that PC as touch, where it takes it ([SessionView.tabletTouch]; kept, off). */
    var tabletTouch by mutableStateOf(prefs.getBoolean(TABLET_TOUCH, false))
        private set

    fun tabletTouch(on: Boolean) {
        tabletTouch = on
        prefs.edit().putBoolean(TABLET_TOUCH, on).apply()
    }
    /** Screen touch: a small touchpad with the mouse's buttons over the picture ([VirtualMouse]; kept, off). */
    var virtualMouse by mutableStateOf(prefs.getBoolean(VIRTUAL_MOUSE, false))
        private set

    fun virtualMouse(on: Boolean) {
        virtualMouse = on
        prefs.edit().putBoolean(VIRTUAL_MOUSE, on).apply()
    }
    /** Mouse counts per dp, times this, while moves go as movement (kept; one of [SENSITIVITIES]). */
    var sensitivity by mutableStateOf(prefs.getFloat(SENSITIVITY, 1f))
        private set

    fun gameMouse(on: Boolean) {
        gameMouse = on
        prefs.edit().putBoolean(GAME_MOUSE, on).apply()
    }

    fun sensitivity(value: Float) {
        sensitivity = value
        prefs.edit().putFloat(SENSITIVITY, value).apply()
    }

    var railHidden by mutableStateOf(prefs.getBoolean(RAIL_HIDDEN, false))
        private set
    /** Where the put-away rail's tab sits, upright and on its side (kept; the rail's own edge's middle at first). */
    var tabPortrait by mutableStateOf(TabPlace.parse(prefs.getString(TAB_PORTRAIT, null)) ?: TabPlace.default(false))
        private set
    var tabLandscape by mutableStateOf(TabPlace.parse(prefs.getString(TAB_LANDSCAPE, null)) ?: TabPlace.default(true))
        private set
    var showFigures by mutableStateOf(prefs.getBoolean(SHOW_FIGURES, false))
        private set
    val guideSeen: Boolean get() = prefs.getBoolean(GUIDE_SEEN, false)
    /** Whether the hint that a swipe along the landscape rail switches screens was shown (once, or swiped already). */
    var railSwipeSeen by mutableStateOf(prefs.getBoolean(RAIL_SWIPE_SEEN, false))
        private set

    fun hideRail(hidden: Boolean) {
        railHidden = hidden
        prefs.edit().putBoolean(RAIL_HIDDEN, hidden).apply()
    }

    fun tabPlace(landscape: Boolean): TabPlace = if (landscape) tabLandscape else tabPortrait

    fun placeTab(landscape: Boolean, place: TabPlace) {
        if (landscape) tabLandscape = place else tabPortrait = place
        prefs.edit().putString(if (landscape) TAB_LANDSCAPE else TAB_PORTRAIT, place.saved()).apply()
    }

    fun figuresOnPicture(show: Boolean) {
        showFigures = show
        prefs.edit().putBoolean(SHOW_FIGURES, show).apply()
    }

    fun guideDone() = prefs.edit().putBoolean(GUIDE_SEEN, true).apply()

    fun railSwipeDone() {
        if (railSwipeSeen) return
        railSwipeSeen = true
        prefs.edit().putBoolean(RAIL_SWIPE_SEEN, true).apply()
    }

    companion object {
        private const val RAIL_HIDDEN = "rail_hidden"
        private const val SHOW_FIGURES = "show_figures"
        private const val GAME_MOUSE = "game_mouse"
        private const val SMALL_WINDOW_AUTO = "small_window_auto"
        private const val SENSITIVITY = "sensitivity"
        private const val MODE = "mode"
        private const val MOUSE_BUTTONS = "mouse_buttons"
        private const val TABLET_TOUCH = "tablet_touch"
        private const val VIRTUAL_MOUSE = "virtual_mouse"
        private const val PHONE_SOUND = "phone_sound"
        private const val PC_MUTED = "pc_muted"
        private const val RESTORE_PC_SOUND = "restore_pc_sound"
        private const val PRIVACY = "privacy"
        private const val MICROPHONE = "microphone"
        private const val MICROPHONE_DEFAULT = "microphone_default"
        private const val MICROPHONE_ON_RAIL = "microphone_on_rail"
        private const val QUALITY = "quality"
        private const val FPS = "fps"
        const val RESOLUTION = "resolution"
        const val SIZE_TRIAL = "size_trial"
        const val SIZE_TRIAL_AT = "size_trial_at"
        private const val MAX_BITRATE = "max_bitrate"
        private const val SUPER_ON = "super_screen"
        private const val SUPER_SCALE = "super_scale"
        private const val ZOOM = "zoom"
        private const val ZOOM_X = "zoom_x"
        private const val ZOOM_Y = "zoom_y"
        private const val KEYBOARD_TAB = "keyboard_tab"
        private const val KEYBOARD_BACK_AS_ESC = "keyboard_back_as_esc"
        private const val COMBINE_KEYS = "combine_keys"

        /** A PC's own key for [name] ([pc]: its device id). */
        fun pcKey(pc: String, name: String) = "pc.$pc.$name"

        /** The sensitivities offered while moves go as movement. */
        val SENSITIVITIES = listOf(0.5f, 1f, 1.6f, 2.5f)
        /** Set by the session test too, so the guide never covers what it checks. */
        const val GUIDE_SEEN = "guide_seen"
        /** The rail's swipe hint shown ([railSwipeSeen]); set by the session test too. */
        const val RAIL_SWIPE_SEEN = "rail_swipe_seen"
        /** The tab's places ([TabPlace.saved]); the session test starts from the default ones. */
        const val TAB_PORTRAIT = "rail_tab_portrait"
        const val TAB_LANDSCAPE = "rail_tab_landscape"
    }
}

/** How long a session must go on after a picture size is asked for before the size counts as working. */
private const val SIZE_TRIAL_MS = 8_000L
/** Pictures shown since a size was asked for, at least, for it to count as working (about half a second's). */
private const val TRIAL_PICTURES = 30L
/** The trial's timer and the pictures shown when it began, one for the app (the session's actions may be made again). */
private val TRIAL_TIMER = Any()
private var trialFrames = 0L

/** What the controls do: the core's commands, the picture view's keys and keyboard, the phone's sound. */
class SessionActions(
    private val engine: Engine,
    private val choices: SessionChoices,
    private val audio: AudioPlayer,
    private val context: Context,
    private val view: () -> SessionView?,
) {
    /** The picture's view (its controllers, its mouse), while there is one. */
    val sessionView: SessionView? get() = view()

    /** Nothing goes to the PC. */
    val viewOnly: Boolean get() = choices.viewOnly

    fun disconnect() = engine.disconnect()

    /**
     * The session's screen gone, however it was left (Disconnect, back, the notification, the app swiped away, the PC
     * ending it): a size on trial that had its pictures counts as working; one without them stays on trial.
     */
    fun left() {
        if (choices.sizeTrial != 0 && trialPictures()) endTrial()
        main.removeCallbacksAndMessages(TRIAL_TIMER)
    }

    fun keys(vararg codes: Int) {
        view()?.combo(*codes)
    }

    /** The keyboard panel opened (on its kept page) or closed; the phone's keyboard with it on the input method's. */
    fun keyboard(open: Boolean = !choices.keyboard) {
        choices.keyboard = open
        view()?.showKeyboard(open && choices.keyboardTab == KeyboardTab.Input)
    }

    /** The keyboard panel's page: the phone's keyboard up on the input method's, away on the others. */
    fun keyboardTab(tab: KeyboardTab) {
        choices.keyboardTab(tab)
        view()?.showKeyboard(choices.keyboard && tab == KeyboardTab.Input)
    }

    /** A key of the keyboard panel down or up on the PC. */
    fun pcKey(code: Int, down: Boolean) {
        view()?.pcKey(code, down)
    }

    /** Auto-rotate, then held in landscape, then in portrait, then auto again. */
    fun rotate() {
        val next = Turning.entries[(choices.turning.ordinal + 1) % Turning.entries.size]
        choices.turning = next
        Turning.save(context, next)
    }

    fun viewOnly() {
        choices.viewOnly = !choices.viewOnly
        view()?.viewOnly = choices.viewOnly
    }

    fun phoneSound() {
        choices.phoneSound = !choices.phoneSound
        audio.muted = !choices.phoneSound
        choices.keep()
    }

    fun mutePc(mute: Boolean = !choices.pcMuted) {
        choices.pcMuted = mute
        engine.muteSpeakers(mute)
        choices.keep()
    }

    /** Whether the PC's speakers, muted from here, go back to how they were when the session ends (kept). */
    fun restorePcSound(on: Boolean) {
        choices.restorePcSound = on
        engine.restoreSpeakers(on)
        choices.keep()
    }

    /** The phone's microphone as the core last said (on, recording, who records there). */
    val microphoneState get() = engine.microphone

    /**
     * The phone's microphone to this PC, or not (kept for it). Turned on only where Queqiao may use the microphone
     * ([rememberMicrophoneSwitch] asks first); the session's service then goes on recording out of sight.
     */
    fun microphone(on: Boolean) {
        choices.microphone(on)
        if (on) SessionService.microphone(context)
        engine.microphone(on)
    }

    /** Whether that PC makes the microphone its default one while it goes there (kept for this PC). */
    fun microphoneDefault(on: Boolean) {
        choices.microphoneDefault(on)
        engine.microphoneDefault(on)
    }

    /** The person did not let Queqiao use the microphone: it stays off, and they are told where to allow it. */
    fun microphoneRefused() {
        choices.microphone(false)
        engine.say(context.getString(R.string.mic_no_permission))
    }

    /** The input mode (touch or mouse), kept. */
    fun mode(mode: SessionView.Mode) {
        choices.mode = mode
        choices.keep()
    }

    /**
     * The choices kept from the last sessions, sent once the first picture is here: those that differ from what a
     * session starts with (the PC's own size, 60 fps, balanced, the quality's bitrate, its speakers on, its screens
     * lit, no Super Screen, the whole picture). A picture size whose last trial failed ([SessionChoices.sizeTrial]) is not asked for
     * again: the PC's own size, and the person is told why (with how the app ended, when Android says).
     */
    fun sendKept() {
        audio.muted = !choices.phoneSound
        if (choices.fps != 60 || choices.quality != "balanced") engine.picture(choices.fps, choices.quality)
        val failed = choices.sizeTrial
        if (failed != 0) {
            val how = AppExits.since(context, choices.sizeTrialAt)
            choices.sizeTrial(0)
            choices.resolution = 0
            choices.keep()
            engine.say(
                context.getString(R.string.size_trial_failed, failed) +
                    how?.let { context.getString(R.string.size_trial_how, context.getString(it)) }.orEmpty(),
            )
        } else if (choices.resolution != 0) {
            // On trial first: written before the app may die of it.
            startTrial(choices.resolution)
            engine.resolution(choices.resolution)
        }
        if (choices.maxBitrate != 0) engine.command(org.json.JSONObject().put("max_bitrate", choices.maxBitrate))
        if (choices.pcMuted) engine.muteSpeakers(true)
        // The PC puts its speakers back unless told otherwise (also when they are muted later on).
        if (!choices.restorePcSound) engine.restoreSpeakers(false)
        if (choices.privacy) engine.remote("privacy_on")
        // This PC's microphone as last left with it: only where Queqiao may still use the microphone (never asked for
        // here: the person is told, and turning it on again on its page asks).
        if (!choices.microphoneDefault) engine.microphoneDefault(false)
        if (choices.microphone) {
            if (MicRecorder.granted(context)) {
                engine.microphone(true)
            } else {
                engine.say(context.getString(R.string.mic_not_sent))
            }
        }
        // This PC's Super Screen, on when its last session ended (the person agreed to it then), and its zoom.
        if (choices.superScreenOn) superScreen(true)
        val (zoom, cx, cy) = choices.zoom
        if (zoom > 1f) view()?.restoreZoom(zoom, cx, cy)
    }

    fun privacy(on: Boolean) {
        choices.privacy(on)
        engine.remote(if (on) "privacy_on" else "privacy_off")
    }

    fun clipboard() {
        val sent = engine.sendPhoneClipboard()
        android.widget.Toast.makeText(
            context, if (sent) R.string.clipboard_sent else R.string.clipboard_empty, android.widget.Toast.LENGTH_SHORT,
        ).show()
    }

    fun lock() = engine.remote("lock")

    /** Ctrl+Alt+Del is input too: nothing in view only. */
    fun ctrlAltDel() {
        if (!choices.viewOnly) engine.remote("ctrl_alt_del")
    }

    fun picture(fps: Int = choices.fps, quality: String = choices.quality) {
        choices.fps = fps
        choices.quality = quality
        choices.keep()
        engine.picture(fps, quality)
    }

    /** The highest bitrate in kbit/s (0: the quality's). */
    fun maxBitrate(kbit: Int) {
        choices.maxBitrate = kbit
        choices.keep()
        engine.command(org.json.JSONObject().put("max_bitrate", kbit))
    }

    /** The picture in a small window over other apps (picture in picture). */
    fun smallWindow() {
        (context as? android.app.Activity)?.let { enterSmallWindow(it) }
    }

    fun resolution(shortSide: Int) {
        choices.resolution = shortSide
        choices.keep()
        // On trial first: written before the app may die of it.
        if (shortSide == 0) endTrial() else startTrial(shortSide)
        engine.resolution(shortSide)
    }

    private val main = android.os.Handler(android.os.Looper.getMainLooper())
    private val trialOver = object : Runnable {
        override fun run() {
            // Still in the session a while after the size was asked for, pictures shown: it works on this phone and
            // that PC. Without pictures yet (connecting again, the app out of sight) it waits; a session that ended
            // keeps the size on trial.
            val stage = engine.session.value.stage
            when {
                stage == "picture" && trialPictures() -> endTrial()
                stage == "picture" || stage == "connecting" || stage == "connected" -> later(this)
            }
        }
    }

    private fun trialPictures() = VideoDecoder.shownTotal - trialFrames >= TRIAL_PICTURES

    private fun later(check: Runnable) =
        main.postAtTime(check, TRIAL_TIMER, android.os.SystemClock.uptimeMillis() + SIZE_TRIAL_MS)

    /** [shortSide] on trial ([SessionChoices.sizeTrial]) until the session has gone on for [SIZE_TRIAL_MS] with it. */
    private fun startTrial(shortSide: Int) {
        main.removeCallbacksAndMessages(TRIAL_TIMER)
        trialFrames = VideoDecoder.shownTotal
        choices.sizeTrial(shortSide)
        later(trialOver)
    }

    private fun endTrial() {
        main.removeCallbacksAndMessages(TRIAL_TIMER)
        if (choices.sizeTrial != 0) choices.sizeTrial(0)
    }

    fun screen(n: Int) = engine.showScreen(n)

    /** That PC's screens as it last told them (the one shown among them). */
    val screens: StateFlow<Screens> get() = engine.screens

    /**
     * Super Screen on: a virtual screen on the PC of this phone's own resolution as it is now, held on its side (long
     * side x short side; even numbers, as encoders want; the user, 2026-11-29: the phone's own size); at the session's
     * frame rate, the chosen scale or one from its size. Off: the PC's own screens again.
     */
    fun superScreen(on: Boolean) {
        choices.superScreenOn(on)
        if (!on) {
            engine.superScreen(0, 0, 0, 0)
            return
        }
        val (long, short) = phoneScreen()
        val width = (long and 1.inv()).coerceIn(640, 7680)
        val height = (short and 1.inv()).coerceIn(480, 4320)
        engine.superScreen(width, height, frameRates(phoneMaxRefresh(context)).last(), choices.superScale ?: superScaleFor(height))
    }

    /** A new scale: at once on the Super Screen that is on (the virtual screen stays). */
    fun superScale(scale: Int, now: SuperScreen) {
        choices.superScale(scale)
        if (now.on) engine.superScreen(now.width, now.height, frameRates(phoneMaxRefresh(context)).last(), scale)
    }

    /** The phone's whole screen in pixels, long side first. */
    private fun phoneScreen(): Pair<Int, Int> {
        val activity = context as? android.app.Activity
        val (w, h) = if (activity != null && android.os.Build.VERSION.SDK_INT >= 30) {
            val bounds = activity.windowManager.maximumWindowMetrics.bounds
            bounds.width() to bounds.height()
        } else {
            val metrics = android.util.DisplayMetrics()
            @Suppress("DEPRECATION")
            activity?.windowManager?.defaultDisplay?.getRealMetrics(metrics)
                ?: return 1920 to 1080
            metrics.widthPixels to metrics.heightPixels
        }
        return maxOf(w, h) to minOf(w, h)
    }
}

internal val RAIL = 68.dp
/** The portrait rail's height (its buttons' bar, without the system's bar below it). */
internal val BAR = 64.dp

// The quick rail.

@Composable
fun QuickRail(
    landscape: Boolean,
    choices: SessionChoices,
    panelOpen: Boolean,
    onControls: () -> Unit,
    actions: SessionActions,
    modifier: Modifier = Modifier,
) {
    if (choices.railHidden) {
        RailTab(landscape, choices, modifier)
        return
    }
    val items: @Composable () -> Unit = {
        RailItem(stringResource(R.string.rail_controls), panelOpen, "rail_controls", onClick = onControls) {
            Image(painterResource(R.drawable.magpie), null, Modifier.size(26.dp))
        }
        // In view only the keys go nowhere: those buttons are dimmed and do nothing.
        val input = !choices.viewOnly
        RailItem(
            stringResource(R.string.keyboard), choices.keyboard, "rail_keyboard", enabled = input,
            onClick = { actions.keyboard() },
        ) { RailIcon(QIcons.Keyboard, choices.keyboard) }
        RailItem(stringResource(R.string.rail_desktop), false, "rail_desktop", enabled = input, onClick = {
            actions.keys(Keys.WIN, 0x20)
        }) { RailIcon(QIcons.Desktop, false) }
        RailItem(stringResource(R.string.rail_windows), false, "rail_windows", enabled = input, onClick = {
            actions.keys(Keys.WIN, Keys.TAB)
        }) { RailIcon(QIcons.Windows, false) }
        // The microphone, where the person put it on the rail (Peripherals > Microphone): gold while on, with a green
        // dot while the phone records (a program there uses it).
        if (choices.microphoneOnRail) {
            val microphone by actions.microphoneState.collectAsState()
            val switch = rememberMicrophoneSwitch(actions)
            RailItem(
                stringResource(R.string.rail_microphone), choices.microphone, "rail_microphone",
                onClick = { switch(!choices.microphone) },
            ) {
                Box {
                    RailIcon(if (choices.microphone) QIcons.Microphone else QIcons.MicrophoneOff, choices.microphone)
                    if (choices.microphone && microphone.record) {
                        Box(
                            Modifier.align(Alignment.TopEnd).size(7.dp).clip(CircleShape).background(Q.Online),
                        )
                    }
                }
            }
        }
    }
    val hide: @Composable () -> Unit = {
        Box(
            Modifier
                .size(36.dp)
                .clip(CircleShape)
                .clickable { choices.hideRail(true) }
                .testTag("rail_hide"),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                if (landscape) QIcons.ChevronRight else QIcons.ChevronDown, stringResource(R.string.rail_hide),
                tint = Q.NightMuted, modifier = Modifier.size(20.dp),
            )
        }
    }
    if (landscape) {
        SwipingRail(choices, actions, modifier) { railModifier ->
            LandscapeRail(railModifier) {
                items()
                hide()
            }
        }
    } else {
        Row(
            modifier
                .fillMaxWidth()
                .background(Q.Night.copy(alpha = 0.88f))
                .navigationBarsPadding()
                .height(BAR)
                .padding(horizontal = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceEvenly,
        ) {
            items()
            hide()
        }
    }
}

/**
 * The landscape rail switching that PC's screens with a swipe along it ([RailSwipe]; a user's request, 2026-12-07),
 * whatever the input mode. While the finger moves, a label beside the rail names the screen it would show; gold once the
 * swipe is far enough. Let go there, or flicked, that screen shows and the label stays a moment. With one screen the rail
 * is as before. The first time the rail shows with several screens, a hint says so (once). TalkBack offers the same as
 * the rail's actions (next and previous screen).
 */
@Composable
private fun SwipingRail(
    choices: SessionChoices,
    actions: SessionActions,
    modifier: Modifier,
    rail: @Composable (Modifier) -> Unit,
) {
    val screens by actions.screens.collectAsState()
    val count = screens.count
    // The screen asked for and not yet told back by that PC: the next swipe goes on from it.
    var asked by remember { mutableStateOf<Int?>(null) }
    androidx.compose.runtime.LaunchedEffect(screens) { asked = null }
    val current = asked ?: screens.current
    // The swipe going on (how far), and the label left after one (the screen shown, until it goes).
    var swipe by remember { mutableStateOf<Float?>(null) }
    var shown by remember { mutableStateOf<Int?>(null) }
    var shownAt by remember { mutableStateOf(0L) }
    androidx.compose.runtime.LaunchedEffect(shownAt) {
        if (shownAt != 0L) {
            kotlinx.coroutines.delay(LABEL_STAYS_MS)
            shown = null
        }
    }
    var hint by remember { mutableStateOf(false) }
    val several = count > 1
    androidx.compose.runtime.LaunchedEffect(several, choices.railSwipeSeen) {
        if (several && !choices.railSwipeSeen) {
            hint = true
            kotlinx.coroutines.delay(HINT_STAYS_MS)
            hint = false
            choices.railSwipeDone()
        }
    }
    val density = LocalDensity.current
    val distance = with(density) { RailSwipe.DISTANCE.toPx() }
    val fling = with(density) { RailSwipe.FLING.toPx() }
    fun show(target: Int) {
        asked = target
        actions.screen(target)
        shown = target
        shownAt = System.nanoTime()
        hint = false
        choices.railSwipeDone()
    }
    val next = stringResource(R.string.next_screen)
    val previous = stringResource(R.string.previous_screen)
    // Read by the swipe as it is now (its callbacks are made once).
    val ended by rememberUpdatedState { dy: Float, velocity: Float ->
        swipe = null
        RailSwipe.target(current, count, dy, velocity, distance, fling)?.let(::show)
    }
    val railModifier = Modifier
        .screenSwipe(
            enabled = several,
            onDrag = { swipe = it },
            onEnd = { dy, velocity -> ended(dy, velocity) },
        )
        .semantics {
            if (several) {
                customActions = listOf(
                    CustomAccessibilityAction(next) { show(Math.floorMod(current + 1, count)); true },
                    CustomAccessibilityAction(previous) { show(Math.floorMod(current - 1, count)); true },
                )
            }
        }
    androidx.compose.runtime.LaunchedEffect(several) { if (!several) swipe = null }
    Row(modifier.fillMaxHeight(), verticalAlignment = Alignment.CenterVertically) {
        val moving = swipe
        when {
            moving != null && several -> {
                val target = RailSwipe.target(current, count, moving, 0f, distance, fling)
                val up = moving < 0
                val named = target ?: Math.floorMod(current + if (up) 1 else -1, count)
                RailSwipeLabel(
                    stringResource(R.string.screen_of, named + 1, count), strong = target != null, up = up,
                    modifier = Modifier.padding(end = 8.dp),
                )
            }
            shown != null -> RailSwipeLabel(
                stringResource(R.string.screen_of, (shown ?: 0) + 1, count), strong = true, up = null,
                modifier = Modifier.padding(end = 8.dp),
            )
            hint -> RailSwipeLabel(
                stringResource(R.string.rail_swipe_hint), strong = false, up = null,
                modifier = Modifier.padding(end = 8.dp),
            )
        }
        rail(railModifier)
    }
}

/** How long the label stays after a swipe switched screens, and the one-time hint. */
private const val LABEL_STAYS_MS = 1200L
private const val HINT_STAYS_MS = 4000L

/**
 * The rail on the screen's right in landscape: its buttons RAIL wide, inside the safe area of its own edge (the right,
 * the top and the bottom), which it adds to its width. The other edges' cutouts and bars are not its: given all of
 * them (safeDrawingPadding inside a RAIL-wide rail), a phone turned with its camera or its navigation buttons on the
 * left gave the buttons RAIL less that, against the rail's right edge, and their labels were cut to one character
 * (2026-12-02). `insets`: the screen's safe area (tests give their own).
 */
@Composable
internal fun LandscapeRail(
    modifier: Modifier = Modifier,
    insets: WindowInsets = WindowInsets.safeDrawing,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(
        modifier
            .testTag("rail")
            .fillMaxHeight()
            .background(Q.Night.copy(alpha = 0.88f))
            .windowInsetsPadding(insets.only(WindowInsetsSides.End + WindowInsetsSides.Vertical))
            .width(RAIL)
            .padding(vertical = 10.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.SpaceEvenly,
        content = content,
    )
}

/** The put-away rail's tab: its size, and how far it sits past the safe area's edge (the rest stays to be tapped). */
private val TAB = 44.dp
private val TAB_OUT = 14.dp
/** How far the tab keeps from the safe area's corners along an edge (a screen's rounded corners). */
private val TAB_MARGIN = 8.dp
private const val TAB_SLIDE_MS = 200

/**
 * The put-away rail: only a magpie tab half past an edge of the screen; a tap brings the rail back where it always is.
 * A drag (past the system's touch slop) moves the tab with the finger; let go, it slides to the nearest edge and keeps
 * its place along it ([TabRoom.snap]), kept for portrait and landscape each. The tab takes its touches whole: the
 * picture below never gets them, so neither a tap nor a drag of it moves or clicks anything on the PC, and its area
 * is kept from the system's back swipe on the screen's sides.
 */
@Composable
private fun RailTab(landscape: Boolean, choices: SessionChoices, modifier: Modifier) {
    val density = LocalDensity.current
    val direction = LocalLayoutDirection.current
    // What takes a whole edge: the system's bars when shown, the keyboard, a screen's curved edges. A display cutout
    // (a camera's hole) only where it is ([cutoutBoxes]): as an inset it walled off its whole side (TabRoom).
    val edges = WindowInsets.systemBars.union(WindowInsets.ime).union(WindowInsets.waterfall)
    // Read so that a change of the cutout (the phone turned) composes the tab again; its boxes come from the view.
    val cutout = WindowInsets.displayCutout
    cutout.getLeft(density, direction) + cutout.getTop(density) + cutout.getRight(density, direction) +
        cutout.getBottom(density)
    val view = LocalView.current
    // Where this box is in the window: the cutouts' boxes are the window's.
    var origin by remember { mutableStateOf(Offset.Zero) }
    val scope = rememberCoroutineScope()
    BoxWithConstraints(modifier.fillMaxSize().onGloballyPositioned { origin = it.positionInWindow() }) {
        val room = with(density) {
            TabRoom(
                width = constraints.maxWidth.toFloat(), height = constraints.maxHeight.toFloat(),
                left = edges.getLeft(density, direction).toFloat(), top = edges.getTop(density).toFloat(),
                right = edges.getRight(density, direction).toFloat(), bottom = edges.getBottom(density).toFloat(),
                size = TAB.toPx(), out = TAB_OUT.toPx(), margin = TAB_MARGIN.toPx(),
                cutouts = cutoutBoxes(view, origin),
            )
        }
        val rest = room.center(choices.tabPlace(landscape)).let { (x, y) -> Offset(x, y) }
        // Where a finger holds the tab, and its slide to an edge after: it is drawn there instead of at its place.
        var held by remember { mutableStateOf<Offset?>(null) }
        val slide = remember { Animatable(Offset.Zero, Offset.VectorConverter) }
        var sliding by remember { mutableStateOf(false) }
        var slideJob by remember { mutableStateOf<Job?>(null) }
        // The gesture outlives a recomposition: it reads the room and the place as they are when the finger moves.
        val roomNow by rememberUpdatedState(room)
        val restNow by rememberUpdatedState(rest)
        val landscapeNow by rememberUpdatedState(landscape)
        fun shown(): Offset = held ?: if (sliding) slide.value else restNow
        fun letGo() {
            val from = held ?: return
            val place = roomNow.snap(from.x, from.y)
            choices.placeTab(landscapeNow, place)
            val to = roomNow.center(place).let { (x, y) -> Offset(x, y) }
            // Started at once, so the slide takes over from the finger in the same frame.
            slideJob = scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    slide.snapTo(from)
                    sliding = true
                    held = null
                    slide.animateTo(to, tween(TAB_SLIDE_MS))
                } finally {
                    sliding = false
                }
            }
        }
        val half = with(density) { TAB.toPx() } / 2
        Box(
            Modifier
                .offset {
                    val at = held ?: if (sliding) slide.value else rest
                    IntOffset((at.x - half).roundToInt(), (at.y - half).roundToInt())
                }
                .size(TAB)
                .systemGestureExclusion()
                .clip(CircleShape)
                .background(Q.Night.copy(alpha = 0.78f))
                .border(1.5.dp, Q.Gold, CircleShape)
                // A drag past the touch slop takes the touches from the tap below, so the rail does not open after it.
                .pointerInput(Unit) {
                    detectDragGestures(
                        onDragStart = {
                            held = shown()
                            slideJob?.cancel()
                        },
                        onDragEnd = { letGo() },
                        onDragCancel = { letGo() },
                    ) { change, amount ->
                        change.consume()
                        val at = (held ?: return@detectDragGestures) + amount
                        held = roomNow.clamp(at.x, at.y).let { (x, y) -> Offset(x, y) }
                    }
                }
                .clickable { choices.hideRail(false) }
                .testTag("rail_show"),
            contentAlignment = Alignment.Center,
        ) {
            Image(painterResource(R.drawable.magpie), stringResource(R.string.rail_show), Modifier.size(24.dp))
        }
    }
}

/** The display's cutouts (Android 9 and later: their bounding boxes) in the coordinates of a box at [origin]. */
private fun cutoutBoxes(view: android.view.View, origin: Offset): List<CutoutBox> {
    if (android.os.Build.VERSION.SDK_INT < android.os.Build.VERSION_CODES.P) return emptyList()
    val rects = view.rootWindowInsets?.displayCutout?.boundingRects ?: return emptyList()
    return rects.map {
        CutoutBox(it.left - origin.x, it.top - origin.y, it.right - origin.x, it.bottom - origin.y)
    }
}

@Composable
private fun RailIcon(icon: ImageVector, on: Boolean) {
    Icon(icon, null, tint = if (on) Q.Gold else Q.NightText, modifier = Modifier.size(24.dp))
}

@Composable
private fun RailItem(
    label: String,
    on: Boolean,
    tag: String,
    enabled: Boolean = true,
    onClick: () -> Unit,
    icon: @Composable () -> Unit,
) {
    Column(
        Modifier
            .clip(RoundedCornerShape(12.dp))
            .background(if (on) Q.NightSelected else Color.Transparent)
            .alpha(if (enabled) 1f else 0.35f)
            .clickable(enabled = enabled, onClick = onClick)
            .testTag(tag)
            .width(((LocalConfiguration.current.screenWidthDp.dp - 52.dp) / 5).coerceIn(44.dp, 64.dp))
            .padding(horizontal = 2.dp, vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        icon()
        Spacer(Modifier.height(4.dp))
        Text(label, color = if (on) Q.Gold else Q.NightText, fontSize = 11.sp, lineHeight = 14.sp, maxLines = 1)
    }
}

// The control center.

/**
 * The control center: a panel left of the rail in landscape (at most 46% of the width), a sheet above the bar in
 * portrait (at most [TOOLS_MAX_SHARE] of the height); its pages scroll.
 */
@Composable
fun ControlCenter(
    landscape: Boolean,
    page: ControlPage,
    onPage: (ControlPage) -> Unit,
    onGuide: () -> Unit,
    onFiles: () -> Unit,
    engine: Engine,
    device: Device,
    connectedAt: Long,
    choices: SessionChoices,
    actions: SessionActions,
    modifier: Modifier = Modifier,
) {
    val screenWidth = LocalConfiguration.current.screenWidthDp
    val screenHeight = LocalConfiguration.current.screenHeightDp
    val shape = if (landscape) RoundedCornerShape(16.dp) else RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp)
    val frame = if (landscape) {
        modifier
            .safeDrawingPadding()
            .padding(end = RAIL + 8.dp, top = 8.dp, bottom = 8.dp)
            .width(minOf(400, (screenWidth * 0.46f).toInt()).dp)
            .fillMaxHeight()
    } else {
        modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(bottom = BAR)
            .heightIn(max = (screenHeight * TOOLS_MAX_SHARE).dp)
    }
    // A page opens at its top (the user, 2026-12-02: Image Quality opened at its bottom: one scroll state for all
    // pages kept the offset of the page before, scrolled down to reach the row that opened it), and a page gone back to
    // is where it was left (a user, 2026-12-05: back from Security, the main page jumped to its top).
    val scrolls = remember { PageScrolls() }
    val scroll = scrolls.of(page)
    Column(
        frame
            .testTag("tools")
            .clip(shape)
            .background(Q.Night)
            // Taps on the panel stay on it (the scrim behind closes it, the picture never gets them). A gesture
            // handler, not a clickable: a clickable would merge the panel's texts into one node for TalkBack.
            .pointerInput(Unit) { detectTapGestures {} }
            .verticalScroll(scroll)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        if (page != ControlPage.Main) {
            PageBar(page, onBack = { onPage(page.parent) })
        }
        when (page) {
            ControlPage.Main -> MainPage(engine, choices, actions, onPage, onGuide, onFiles)
            ControlPage.SuperScreen -> SuperScreenSection(engine, choices, actions)
            ControlPage.Screens -> ScreensPage(engine, actions)
            ControlPage.Display -> DisplayPage(engine, choices, actions)
            ControlPage.Security -> SecurityPage(engine, choices, actions)
            ControlPage.More -> MorePage(choices, actions)
            ControlPage.Shortcuts -> ShortcutGrid(3, 54.dp, actions)
            ControlPage.Network -> NetworkPage(engine, device, connectedAt, choices)
            ControlPage.Peripherals -> PeripheralsPage(choices, actions, onPage)
            ControlPage.Microphone -> MicrophonePage(choices, actions)
            ControlPage.Controllers -> ControllersPage(engine, actions)
            ControlPage.Keyboards -> KeyboardsPage(choices)
            ControlPage.Mice -> MicePage(actions)
        }
    }
}

@Composable
private fun PageBar(page: ControlPage, onBack: () -> Unit) {
    Box(Modifier.fillMaxWidth().height(36.dp)) {
        Box(
            Modifier
                .align(Alignment.CenterStart)
                .size(36.dp)
                .clip(CircleShape)
                .clickable(onClick = onBack)
                .testTag("tools_back"),
            contentAlignment = Alignment.Center,
        ) {
            Icon(QIcons.ChevronLeft, stringResource(R.string.back), tint = Q.NightText, modifier = Modifier.size(22.dp))
        }
        Text(
            stringResource(
                when (page) {
                    ControlPage.SuperScreen -> R.string.super_screen
                    ControlPage.Screens -> R.string.screens_label
                    ControlPage.Display -> R.string.page_display
                    ControlPage.Security -> R.string.page_security
                    ControlPage.More -> R.string.page_more
                    ControlPage.Shortcuts -> R.string.page_shortcuts
                    ControlPage.Peripherals -> R.string.page_peripherals
                    ControlPage.Controllers -> R.string.peripherals_controllers
                    ControlPage.Keyboards -> R.string.peripherals_keyboards
                    ControlPage.Mice -> R.string.peripherals_mice
                    ControlPage.Microphone -> R.string.peripherals_microphone
                    else -> R.string.page_network
                },
            ),
            color = Q.NightText, fontSize = 16.sp, fontWeight = FontWeight.Bold, modifier = Modifier.align(Alignment.Center),
        )
    }
}

/**
 * The control center's scroll offsets, one for each page: a page opened (from the page it opens from, or by anything
 * else) starts at its top; a page gone back to (the parent of the page shown before) keeps its offset.
 */
private class PageScrolls {
    private val states = mutableMapOf<ControlPage, ScrollState>()
    private var shown: ControlPage? = null

    fun of(page: ControlPage): ScrollState {
        if (page != shown) {
            if (shown?.parent != page) states.remove(page)
            shown = page
        }
        return states.getOrPut(page) { ScrollState(0) }
    }
}

private fun delayColor(rttMs: Double?): Color = when {
    rttMs == null -> Q.NightMuted
    rttMs < 120 -> Q.Online
    rttMs < 250 -> Q.Gold
    else -> Q.Danger
}

@Composable
private fun MainPage(
    engine: Engine,
    choices: SessionChoices,
    actions: SessionActions,
    onPage: (ControlPage) -> Unit,
    onGuide: () -> Unit,
    onFiles: () -> Unit,
) {
    // 1. Quick tiles, three rows of four (the user, 2026-12-05): disconnect, turning, sound, view only; then Super
    // Screen and the PC's shortcuts (their pages, which were rows below), files, small window; then the pages that
    // were rows below too: the PC's screens, the network (its delay's colour on it), peripherals, image quality.
    val superScreen by engine.superScreen.collectAsState()
    val figures by engine.figures.collectAsState()
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Tile(QIcons.Power, stringResource(R.string.disconnect), false, "tile_disconnect", tint = Q.Danger) {
                actions.disconnect()
            }
            Tile(QIcons.Rotate, stringResource(choices.turning.label), choices.turning != Turning.Auto, "tile_rotate") {
                actions.rotate()
            }
            Tile(
                if (choices.phoneSound) QIcons.Sound else QIcons.SoundOff, stringResource(R.string.tile_sound),
                choices.phoneSound, "tile_sound",
            ) { actions.phoneSound() }
            Tile(QIcons.Eye, stringResource(R.string.tile_view_only), choices.viewOnly, "tile_view_only") {
                actions.viewOnly()
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            // Its size on the PC said on its page; gold while it is on.
            Tile(QIcons.Desktop, stringResource(R.string.super_screen), superScreen.on, "tile_super") {
                onPage(ControlPage.SuperScreen)
            }
            Tile(QIcons.Keys, stringResource(R.string.page_shortcuts), false, "tile_shortcuts") {
                onPage(ControlPage.Shortcuts)
            }
            Tile(QIcons.Transfer, stringResource(R.string.tile_files), false, "tile_files") { onFiles() }
            Tile(QIcons.Picture, stringResource(R.string.small_window), false, "tile_small_window") {
                actions.smallWindow()
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Tile(QIcons.Screens, stringResource(R.string.tile_screen), false, "tile_screens") {
                onPage(ControlPage.Screens)
            }
            Tile(
                QIcons.Network, stringResource(R.string.page_network), false, "tile_network",
                dot = figures.rttMs?.let { delayColor(it) },
            ) { onPage(ControlPage.Network) }
            Tile(QIcons.Gamepad, stringResource(R.string.page_peripherals), false, "tile_peripherals") {
                onPage(ControlPage.Peripherals)
            }
            Tile(QIcons.Quality, stringResource(R.string.page_display), false, "tile_quality") {
                onPage(ControlPage.Display)
            }
        }
    }
    // 2. The game mouse's sensitivity, right under the tiles (the user, 2026-12-05; it was under the game mouse's
    // switch, shown while that was on): how far a finger's move takes that PC's pointer while moves go as movement.
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SectionTitle(stringResource(R.string.sensitivity))
        val labels = listOf(
            R.string.sensitivity_low, R.string.sensitivity_normal, R.string.sensitivity_high, R.string.sensitivity_max,
        )
        Segmented(
            SessionChoices.SENSITIVITIES.mapIndexed { i, value ->
                Triple(stringResource(labels[i]), "sensitivity_$i", choices.sensitivity == value)
            },
        ) { index -> choices.sensitivity(SessionChoices.SENSITIVITIES[index]) }
        Text(stringResource(R.string.caption_sensitivity), color = Q.NightMuted, fontSize = 12.sp)
    }
    // 3. How the picture is worked: the screen touched where the finger is, or a mouse pointer moved as on a
    // touchpad; each with its own choices.
    SectionTitle(stringResource(R.string.input_title))
    Segmented(
        listOf(
            Triple(stringResource(R.string.mode_touch), "mode_touch", choices.mode == SessionView.Mode.Touch),
            Triple(stringResource(R.string.mode_mouse), "mode_mouse", choices.mode == SessionView.Mode.Mouse),
        ),
    ) { index -> actions.mode(if (index == 0) SessionView.Mode.Touch else SessionView.Mode.Mouse) }
    val kinds by engine.inputKinds.collectAsState()
    val tablet = choices.mode == SessionView.Mode.Touch && choices.tabletTouch && kinds.touch
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
            stringResource(
                when {
                    tablet -> R.string.caption_tablet_touch
                    choices.mode == SessionView.Mode.Touch -> R.string.caption_touch
                    else -> R.string.caption_mouse
                },
            ),
            color = Q.NightMuted, fontSize = 12.sp, modifier = Modifier.weight(1f),
        )
        Text(
            stringResource(R.string.guide_open), color = Q.Gold, fontSize = 12.sp, fontWeight = FontWeight.Bold,
            modifier = Modifier
                .clip(RoundedCornerShape(8.dp))
                .clickable(onClick = onGuide)
                .testTag("guide_open")
                .padding(horizontal = 8.dp, vertical = 6.dp),
        )
    }
    if (choices.mode == SessionView.Mode.Touch) {
        // Real touch on that PC, where it takes it (Windows 8 and later): until that PC said, or where it does not,
        // the switch says why and stays off in effect.
        SwitchRow(
            stringResource(R.string.tablet_touch),
            stringResource(
                when {
                    kinds.touch -> R.string.caption_tablet_touch_switch
                    kinds.told -> R.string.tablet_touch_not_there
                    else -> R.string.tablet_touch_older
                },
            ),
            choices.tabletTouch && kinds.touch, "tablet_touch_switch", enabled = kinds.touch,
        ) { choices.tabletTouch(it) }
        SwitchRow(
            stringResource(R.string.virtual_mouse), stringResource(R.string.caption_virtual_mouse),
            choices.virtualMouse, "virtual_mouse_switch",
        ) { choices.virtualMouse(it) }
    } else {
        // Mouse pointer: its buttons and wheel on the screen.
        SwitchRow(
            stringResource(R.string.mouse_buttons), stringResource(R.string.caption_mouse_buttons), choices.mouseButtons,
            "mouse_buttons_switch",
        ) { choices.mouseButtons(it) }
    }
    // While that PC hides its pointer (games): movement instead of positions, and how much.
    SwitchRow(
        stringResource(R.string.game_mouse), stringResource(R.string.caption_game_mouse), choices.gameMouse,
        "game_mouse_switch",
    ) { choices.gameMouse(it) }
    // 4. The pages left as rows.
    Column(Modifier.clip(RoundedCornerShape(12.dp)).background(Q.NightChip)) {
        PageRow(
            QIcons.Shield, stringResource(R.string.page_security),
            stringResource(if (choices.privacy) R.string.summary_privacy_on else R.string.summary_off), "page_security",
        ) { onPage(ControlPage.Security) }
        PageRow(QIcons.More, stringResource(R.string.page_more), "", "page_more", last = true) {
            onPage(ControlPage.More)
        }
    }
}

/** A quick tile: a quarter of its row (four to a row); [dot], a state's colour in its corner (the network's delay). */
@Composable
private fun RowScope.Tile(
    icon: ImageVector,
    label: String,
    on: Boolean,
    tag: String,
    tint: Color? = null,
    dot: Color? = null,
    onClick: () -> Unit,
) {
    Box(
        Modifier
            .weight(1f)
            .height(76.dp)
            .clip(RoundedCornerShape(14.dp))
            .background(if (on) Q.NightSelected else Q.NightChip)
            .border(1.dp, if (on) Q.Gold else Q.NightChip, RoundedCornerShape(14.dp))
            .clickable(onClick = onClick)
            .testTag(tag)
            .padding(6.dp),
    ) {
        Column(
            Modifier.fillMaxSize(),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            Icon(icon, null, tint = tint ?: if (on) Q.Gold else Q.NightText, modifier = Modifier.size(26.dp))
            Spacer(Modifier.height(6.dp))
            // Two lines where a quarter of a narrow phone is too little for the name ("Super Screen", "Small window").
            Text(
                label, color = if (on) Q.Gold else Q.NightText, fontSize = 11.sp, lineHeight = 13.sp, maxLines = 2,
                overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center,
            )
        }
        if (dot != null) {
            Box(Modifier.align(Alignment.TopEnd).padding(4.dp).size(7.dp).clip(CircleShape).background(dot))
        }
    }
}

@Composable
private fun SectionTitle(text: String) {
    Text(text, color = Q.NightMuted, fontSize = 13.sp, fontWeight = FontWeight.Bold)
}

/** A row of choices, the chosen one gold; `options`: label, test tag, chosen. */
@Composable
private fun Segmented(options: List<Triple<String, String, Boolean>>, onChoose: (Int) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(Q.NightChip)
            .padding(4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        options.forEachIndexed { index, (label, tag, chosen) ->
            Box(
                Modifier
                    .weight(1f)
                    .height(38.dp)
                    .clip(RoundedCornerShape(9.dp))
                    .background(if (chosen) Q.Gold else Color.Transparent)
                    .clickable { onChoose(index) }
                    .testTag(tag),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    label, color = if (chosen) Q.OnGold else Q.NightText, fontSize = 13.sp,
                    fontWeight = if (chosen) FontWeight.Bold else FontWeight.Normal, maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun PageRow(
    icon: ImageVector,
    title: String,
    summary: String,
    tag: String,
    last: Boolean = false,
    onClick: () -> Unit,
) {
    Column {
        Row(
            Modifier
                .fillMaxWidth()
                .clickable(onClick = onClick)
                .testTag(tag)
                .padding(horizontal = 14.dp, vertical = 13.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, null, tint = Q.Gold, modifier = Modifier.size(22.dp))
            Spacer(Modifier.width(12.dp))
            Text(title, color = Q.NightText, fontSize = 15.sp, modifier = Modifier.weight(1f), maxLines = 1)
            if (summary.isNotEmpty()) {
                Text(summary, color = Q.NightMuted, fontSize = 12.sp, maxLines = 1)
                Spacer(Modifier.width(4.dp))
            }
            Icon(QIcons.ChevronRight, null, tint = Q.NightMuted, modifier = Modifier.size(18.dp))
        }
        if (!last) Box(Modifier.fillMaxWidth().padding(start = 48.dp).height(1.dp).background(Q.Night.copy(alpha = 0.6f)))
    }
}

@Composable
private fun SwitchRow(
    title: String,
    caption: String,
    on: Boolean,
    tag: String,
    enabled: Boolean = true,
    onChange: (Boolean) -> Unit,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(Q.NightChip)
            .padding(horizontal = 14.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = if (enabled) Q.NightText else Q.NightMuted, fontSize = 15.sp)
            if (caption.isNotEmpty()) Text(caption, color = Q.NightMuted, fontSize = 12.sp)
        }
        Spacer(Modifier.width(10.dp))
        Switch(
            on, onChange, modifier = Modifier.testTag(tag), enabled = enabled,
            colors = SwitchDefaults.colors(
                checkedThumbColor = Q.OnGold, checkedTrackColor = Q.Gold,
                uncheckedThumbColor = Q.NightMuted, uncheckedTrackColor = Q.Night, uncheckedBorderColor = Q.NightMuted,
            ),
        )
    }
}

@Composable
private fun ActionRow(icon: ImageVector, title: String, tag: String, onClick: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(Q.NightChip)
            .clickable(onClick = onClick)
            .testTag(tag)
            .padding(horizontal = 14.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null, tint = Q.Gold, modifier = Modifier.size(22.dp))
        Spacer(Modifier.width(12.dp))
        Text(title, color = Q.NightText, fontSize = 15.sp, modifier = Modifier.weight(1f))
    }
}

// The pages.

@Composable
private fun DisplayPage(engine: Engine, choices: SessionChoices, actions: SessionActions) {
    val figures by engine.figures.collectAsState()
    SectionTitle(stringResource(R.string.section_frame))
    Text(stringResource(R.string.fps_label), color = Q.NightText, fontSize = 13.sp)
    // 90 and 120 where the phone's screen shows them; the PC sends at most what its own
    // screen (or the Super Screen) shows.
    val context = androidx.compose.ui.platform.LocalContext.current
    val rates = remember { frameRates(phoneMaxRefresh(context)) }
    Segmented(rates.map { Triple("$it", "fps_$it", choices.fps == it) }) { index -> actions.picture(fps = rates[index]) }
    Text(stringResource(R.string.quality_label), color = Q.NightText, fontSize = 13.sp)
    val qualities = listOf("smooth" to R.string.smooth, "balanced" to R.string.balanced, "sharp" to R.string.sharp)
    Segmented(
        qualities.map { (key, label) -> Triple(stringResource(label), "quality_$key", choices.quality == key) },
    ) { index -> actions.picture(quality = qualities[index].first) }
    Text(
        stringResource(
            when (choices.quality) {
                "smooth" -> R.string.caption_smooth
                "sharp" -> R.string.caption_sharp
                else -> R.string.caption_balanced
            },
        ),
        color = Q.NightMuted, fontSize = 12.sp,
    )
    Text(stringResource(R.string.bitrate_label), color = Q.NightText, fontSize = 13.sp)
    Segmented(
        BITRATE_CAPS.map { kbit ->
            Triple(
                if (kbit == 0) stringResource(R.string.bitrate_preset) else "${kbit / 1000}M", "bitrate_$kbit",
                choices.maxBitrate == kbit,
            )
        },
    ) { index -> actions.maxBitrate(BITRATE_CAPS[index]) }
    val perMinute = (figures.mbps * 60 / 8).roundToInt()
    if (perMinute > 0) {
        Text(stringResource(R.string.data_now, perMinute), color = Q.NightMuted, fontSize = 12.sp)
    }
    // The phone's decoder holds the picture to fewer lines (the core asked the PC for that).
    val limit by engine.decoderLimit.collectAsState()
    if (limit > 0) {
        Text(
            stringResource(R.string.decoder_limit_note, limit), color = Q.NightMuted, fontSize = 12.sp,
            modifier = Modifier.testTag("decoder_limit"),
        )
    }
    SectionTitle(stringResource(R.string.resolution_label))
    val sizes = listOf(0 to stringResource(R.string.res_own), 1080 to "1080p", 720 to "720p")
    Segmented(
        sizes.map { (short, label) -> Triple(label, if (short == 0) "res_own" else "res_$short", choices.resolution == short) },
    ) { index -> actions.resolution(sizes[index].first) }
}

/**
 * That PC's screens, each with its size, the one shown marked: a tap shows another. The mark moves at once (the core
 * marks the one asked for, as the desktop viewer marks the tab clicked) and follows what that PC then says.
 */
@Composable
private fun ScreensPage(engine: Engine, actions: SessionActions) {
    val screens by engine.screens.collectAsState()
    Column(Modifier.clip(RoundedCornerShape(12.dp)).background(Q.NightChip)) {
        // Opened from its tile before that PC listed its screens: the one shown.
        for (n in 0 until maxOf(screens.count, 1)) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .clickable { actions.screen(n) }
                    .testTag("screen_${n + 1}")
                    .padding(horizontal = 14.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                val chosen = screens.current == n
                Box(
                    Modifier
                        .size(18.dp)
                        .clip(CircleShape)
                        .border(2.dp, if (chosen) Q.Gold else Q.NightMuted, CircleShape)
                        .padding(4.dp)
                        .clip(CircleShape)
                        .background(if (chosen) Q.Gold else Color.Transparent),
                )
                Spacer(Modifier.width(12.dp))
                Text(
                    stringResource(R.string.screen_n, n + 1), color = if (chosen) Q.Gold else Q.NightText,
                    fontSize = 15.sp, modifier = Modifier.weight(1f),
                )
                screens.sizes.getOrNull(n)?.takeIf { it.first > 0 }?.let { (w, h) ->
                    Text("$w×$h", color = Q.NightMuted, fontSize = 12.sp)
                }
            }
        }
    }
    Text(stringResource(R.string.caption_screens), color = Q.NightMuted, fontSize = 12.sp)
}

/**
 * A note of the PC's about Super Screen, in the phone's language when it is one of the display driver's (the core's
 * protocol.rs SUPER_DRIVER_*, sent in English by a PC set to English); others as the PC said them.
 */
@Composable
fun superNote(note: String): String = when (note) {
    "Super Screen needs Queqiao's display driver, which is not on that PC: install Queqiao on it again, with the " +
        "Queqiao service (Windows asks for an administrator's approval)." -> stringResource(R.string.super_driver_missing)
    "Queqiao's display driver did not start on that PC: restart that PC and try again; if it still fails, install " +
        "Queqiao on it again." -> stringResource(R.string.super_driver_not_started)
    "Queqiao's display driver was set up again on that PC: restart that PC once, then try again." ->
        stringResource(R.string.super_driver_restart)
    else -> note
}

/** The scales offered for a Super Screen. */
val SUPER_SCALES = listOf(100, 125, 150, 200)

/** The bitrate caps offered, kbit/s (0: the quality's own). */
val BITRATE_CAPS = listOf(0, 5_000, 10_000, 20_000, 40_000)

/**
 * The frame rates offered on a phone whose screen refreshes at most [maxHz]: 30 and 60, and those above it shows (90 to
 * 165, gaming phones; the user, 2026-12-02: "Support higher frame rates"). The PC sends at most what its own screen shows.
 */
fun frameRates(maxHz: Float): List<Int> = listOf(30, 60) + listOf(90, 120, 144, 165).filter { maxHz >= it - 1 }

/** The phone screen's highest refresh rate (60 when it cannot be read). */
fun phoneMaxRefresh(context: Context): Float = try {
    val displays = context.getSystemService(Context.DISPLAY_SERVICE) as android.hardware.display.DisplayManager
    displays.getDisplay(android.view.Display.DEFAULT_DISPLAY).supportedModes.maxOf { it.refreshRate }
} catch (_: Exception) {
    60f
}

/**
 * The scale (%) for a Super Screen `lines` high, shown on a phone: things as large as on a laptop's 720 lines at 100 %
 * (720 -> 100 %, 1080 -> 150 %, 1440 -> 200 %), the nearest of [SUPER_SCALES].
 */
fun superScaleFor(lines: Int): Int = SUPER_SCALES.minBy { kotlin.math.abs(it - lines * 100 / 720) }

/** Super Screen: a switch (it asks first: the PC's monitors go dark), the size and scale while on, the PC's note. */
@Composable
private fun SuperScreenSection(engine: Engine, choices: SessionChoices, actions: SessionActions) {
    val state by engine.superScreen.collectAsState()
    var asking by remember { mutableStateOf(false) }
    SwitchRow(
        stringResource(R.string.super_screen), stringResource(R.string.caption_super), state.on, "super_switch",
    ) { on -> if (on) asking = true else actions.superScreen(false) }
    if (state.on) {
        Text(
            stringResource(R.string.super_size, state.width, state.height), color = Q.NightText, fontSize = 13.sp,
            modifier = Modifier.testTag("super_size"),
        )
        Text(stringResource(R.string.super_scale), color = Q.NightText, fontSize = 13.sp)
        val scale = choices.superScale ?: superScaleFor(state.height)
        Segmented(SUPER_SCALES.map { Triple("$it%", "super_scale_$it", scale == it) }) { index ->
            actions.superScale(SUPER_SCALES[index], state)
        }
    }
    if (state.note.isNotEmpty()) {
        Text(superNote(state.note), color = Q.Gold, fontSize = 12.sp, modifier = Modifier.testTag("super_note"))
    }
    if (asking) {
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { asking = false },
            title = { Text(stringResource(R.string.super_ask_title)) },
            text = { Text(stringResource(R.string.super_ask_text)) },
            confirmButton = {
                androidx.compose.material3.TextButton(
                    {
                        asking = false
                        actions.superScreen(true)
                    },
                    Modifier.testTag("super_confirm"),
                ) { Text(stringResource(R.string.super_ask_yes)) }
            },
            dismissButton = {
                androidx.compose.material3.TextButton({ asking = false }) { Text(stringResource(R.string.cancel)) }
            },
        )
    }
}

@Composable
private fun SecurityPage(engine: Engine, choices: SessionChoices, actions: SessionActions) {
    val sync by engine.syncClipboard.collectAsState()
    SwitchRow(
        stringResource(R.string.sync_clipboard), stringResource(R.string.caption_sync_clipboard), sync, "clipboard_switch",
    ) { engine.setSyncClipboard(it) }
    SwitchRow(
        stringResource(R.string.privacy_screen), stringResource(R.string.caption_privacy), choices.privacy,
        "privacy_switch",
    ) { actions.privacy(it) }
    SwitchRow(
        stringResource(R.string.mute_pc_speakers), stringResource(R.string.caption_mute), choices.pcMuted, "mute_switch",
    ) { actions.mutePc(it) }
    // Only while muted: it says what happens to that mute when the session ends.
    if (choices.pcMuted) {
        SwitchRow(
            stringResource(R.string.restore_pc_sound), stringResource(R.string.caption_restore_pc_sound),
            choices.restorePcSound, "restore_sound_switch",
        ) { actions.restorePcSound(it) }
    }
    ActionRow(QIcons.Lock, stringResource(R.string.lock_now), "lock_row") { actions.lock() }
}

/**
 * The rest: the phone's clipboard sent, the small window on leaving the app. (The network status became the main
 * page's Network tile, and the gesture guide is the link beside the input modes: the user, 2026-12-05.)
 */
@Composable
private fun MorePage(choices: SessionChoices, actions: SessionActions) {
    ActionRow(QIcons.Clipboard, stringResource(R.string.clipboard_row), "clipboard_row") { actions.clipboard() }
    SwitchRow(
        stringResource(R.string.small_window_auto), stringResource(R.string.caption_small_window_auto),
        choices.smallWindowAuto, "small_window_auto",
    ) { choices.smallWindowAuto(it) }
}

@Composable
private fun NetworkPage(engine: Engine, device: Device, connectedAt: Long, choices: SessionChoices) {
    val figures by engine.figures.collectAsState()
    val state by engine.session.collectAsState()
    val chinese = LocalConfiguration.current.locales[0].language == "zh"
    val place = if (chinese) state.relayZh else state.relay
    val relayed = figures.relayed || state.relayed
    val decoding = VideoDecoder.decoding
    // The figures come once a second: the time connected moves with them.
    val seconds = if (connectedAt > 0) ((System.currentTimeMillis() - connectedAt) / 1000).coerceAtLeast(0) else 0
    val connected = if (seconds >= 3600) {
        "%d:%02d:%02d".format(seconds / 3600, seconds / 60 % 60, seconds % 60)
    } else {
        "%d:%02d".format(seconds / 60, seconds % 60)
    }
    val rows = listOf(
        Triple(
            R.string.net_path, "net_path",
            when {
                !relayed -> stringResource(R.string.net_direct)
                place.isNotEmpty() -> stringResource(R.string.net_relayed, place)
                else -> stringResource(R.string.net_relayed_plain)
            } + state.transport.takeIf { it.isNotEmpty() }?.let { " · $it" }.orEmpty() +
                // The phone's network the session is on (Wi-Fi, or mobile data when it moved there).
                when (state.network) {
                    "wifi" -> " · " + stringResource(R.string.net_on_wifi)
                    "ethernet" -> " · " + stringResource(R.string.net_on_ethernet)
                    "mobile" -> " · " + stringResource(R.string.net_on_mobile)
                    else -> ""
                },
        ),
        Triple(R.string.net_rtt, "net_round_trip", figures.rttMs?.let { "%.0f ms".format(it) } ?: "—"),
        Triple(R.string.net_fps, "net_frame_rate", "%.0f fps".format(figures.fps)),
        Triple(R.string.net_rate, "net_data_rate", "%.1f Mbit/s".format(figures.mbps)),
        Triple(R.string.net_loss, "net_loss", figures.lossPercent?.let { "%.1f %%".format(it) } ?: "—"),
        Triple(
            R.string.net_frame_delay, "net_frame_delay",
            figures.frameDelayMs(VideoDecoder.decodeMs)?.let { "%.0f ms".format(it) } ?: "—",
        ),
        Triple(R.string.net_data_used, "net_data_used", "%.1f MB".format(figures.mbTotal)),
        Triple(
            R.string.net_picture, "net_picture",
            decoding?.let { "${it.codec} ${it.width}×${it.height}" } ?: "—",
        ),
        Triple(
            R.string.net_decoder, "net_decoder",
            decoding?.let {
                it.decoder + " " + stringResource(if (it.software) R.string.decoder_software else R.string.decoder_hardware)
            } ?: "—",
        ),
        Triple(R.string.net_connected, "net_connected_for", if (connectedAt > 0) connected else "—"),
        Triple(R.string.net_pc, "net_pc", device.name),
    )
    Column(
        Modifier
            .clip(RoundedCornerShape(12.dp))
            .background(Q.NightChip)
            .padding(horizontal = 14.dp, vertical = 6.dp),
    ) {
        rows.forEach { (label, tag, value) ->
            Row(Modifier.fillMaxWidth().padding(vertical = 7.dp), verticalAlignment = Alignment.Top) {
                Text(stringResource(label), color = Q.NightMuted, fontSize = 13.sp, modifier = Modifier.width(112.dp))
                Text(value, color = Q.NightText, fontSize = 13.sp, modifier = Modifier.weight(1f).testTag(tag))
            }
        }
    }
    // Relayed while a VPN or a proxy app is on: it may be why. The app gets past one that lets apps past it; for one
    // that does not, the person can leave Queqiao out of it.
    val vpn by engine.vpn.collectAsState()
    val relayChoice by engine.relayChoice.collectAsState()
    if (vpn && relayed && !relayChoice.always) {
        Text(
            stringResource(R.string.net_vpn_note), color = Q.NightMuted, fontSize = 12.sp,
            modifier = Modifier.padding(horizontal = 4.dp, vertical = 6.dp).testTag("net_vpn_note"),
        )
    }
    SwitchRow(stringResource(R.string.net_overlay), "", choices.showFigures, "net_overlay") {
        choices.figuresOnPicture(it)
    }
    RelaySection(engine, chinese)
}

/**
 * How sessions reach the PC, as the desktop viewer's Network group: always through a relay server (off: direct when
 * possible), and which relay server first (Automatic: the account server's choice, the nearest to both with room).
 * Kept for the next sessions; this one reconnects with it at once (the core's note says so).
 */
@Composable
private fun RelaySection(engine: Engine, chinese: Boolean) {
    val choice by engine.relayChoice.collectAsState()
    val relays by engine.relays.collectAsState()
    androidx.compose.runtime.LaunchedEffect(Unit) { engine.askRelays() }
    SectionTitle(stringResource(R.string.relay_title))
    SwitchRow(
        stringResource(R.string.relay_always), stringResource(R.string.relay_always_caption), choice.always,
        "relay_always",
    ) { engine.chooseRelay(choice.copy(always = it)) }
    // Automatic, the account's relay servers by place, and a chosen one the account no longer offers (to leave it).
    val named = relays.map { it.name to (if (chinese) it.placeZh else it.place).ifEmpty { it.name } }
    val gone = if (choice.server.isNotEmpty() && relays.none { it.name == choice.server }) {
        listOf(choice.server to choice.server)
    } else {
        emptyList()
    }
    val options = listOf("" to stringResource(R.string.relay_auto)) + named + gone
    Column(Modifier.clip(RoundedCornerShape(12.dp)).background(Q.NightChip)) {
        options.forEachIndexed { index, (name, label) ->
            ChoiceRow(
                label, chosen = choice.server == name, tag = if (name.isEmpty()) "relay_auto" else "relay:$name",
                last = index == options.lastIndex,
            ) { engine.chooseRelay(choice.copy(server = name)) }
        }
    }
    if (relays.isEmpty()) {
        Text(
            stringResource(R.string.relay_none), color = Q.NightMuted, fontSize = 12.sp,
            modifier = Modifier.testTag("relay_none"),
        )
    }
}

/** One of a list's choices: its label, a gold check when chosen. */
@Composable
private fun ChoiceRow(label: String, chosen: Boolean, tag: String, last: Boolean, onClick: () -> Unit) {
    Column {
        Row(
            Modifier
                .fillMaxWidth()
                .clickable(onClick = onClick)
                .testTag(tag)
                .padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                label, color = if (chosen) Q.Gold else Q.NightText, fontSize = 15.sp, modifier = Modifier.weight(1f),
                fontWeight = if (chosen) FontWeight.Bold else FontWeight.Normal, maxLines = 1,
            )
            if (chosen) Icon(QIcons.Check, null, tint = Q.Gold, modifier = Modifier.size(18.dp))
        }
        if (!last) Box(Modifier.fillMaxWidth().padding(start = 14.dp).height(1.dp).background(Q.Night.copy(alpha = 0.6f)))
    }
}

// On the picture.

/**
 * The figures in the picture's corner ("UDP · 42 ms · 60 fps · 3.1 Mbit/s", and the loss), when chosen on the Network
 * page: how the packets travel first (the user, 2026-12-01: "show the tcp or udp").
 */
@Composable
fun FiguresOnPicture(engine: Engine, modifier: Modifier = Modifier) {
    val figures by engine.figures.collectAsState()
    val state by engine.session.collectAsState()
    val transport = state.transport.takeIf { it.isNotEmpty() }?.let { "$it · " }.orEmpty()
    val delay = figures.rttMs?.let { "%.0f ms · ".format(it) } ?: ""
    // The loss once there is some.
    val loss = figures.lossPercent?.takeIf { it >= 0.1 }?.let { " · %.1f %% loss".format(it) } ?: ""
    Text(
        transport + delay + "%.0f fps · %.1f Mbit/s".format(figures.fps, figures.mbps) + loss,
        color = Q.NightText, fontSize = 11.sp,
        modifier = modifier
            .safeDrawingPadding()
            .padding(8.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(Q.Night.copy(alpha = 0.7f))
            .padding(horizontal = 8.dp, vertical = 4.dp)
            .testTag("figures_on_picture"),
    )
}

/** The gestures, two steps, over a dimmed screen: by itself once, then from the control center. */
@Composable
fun GestureGuide(onDone: () -> Unit) {
    var step by remember { mutableStateOf(0) }
    Box(
        Modifier
            .fillMaxSize()
            .background(Color.Black.copy(alpha = 0.72f))
            .pointerInput(Unit) { detectTapGestures {} },
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.padding(24.dp)) {
            Column(
                Modifier
                    .widthIn(max = 420.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(Q.Night)
                    .border(1.dp, Q.Gold.copy(alpha = 0.5f), RoundedCornerShape(16.dp))
                    .padding(20.dp)
                    .testTag("guide"),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Image(painterResource(R.drawable.magpie), null, Modifier.size(26.dp))
                    Spacer(Modifier.width(10.dp))
                    Text(
                        stringResource(if (step == 0) R.string.guide_touch_title else R.string.guide_more_title),
                        color = Q.Gold, fontSize = 17.sp, fontWeight = FontWeight.Bold,
                    )
                }
                val lines = if (step == 0) {
                    listOf(R.string.guide_tap, R.string.guide_hold, R.string.guide_drag, R.string.guide_two_tap)
                } else {
                    listOf(R.string.guide_two_fingers, R.string.guide_zoomed, R.string.guide_mouse, R.string.guide_rail_swipe)
                }
                lines.forEach { line ->
                    Row {
                        Box(Modifier.padding(top = 7.dp).size(6.dp).clip(CircleShape).background(Q.Gold))
                        Spacer(Modifier.width(10.dp))
                        Text(stringResource(line), color = Q.NightText, fontSize = 14.sp)
                    }
                }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    for (i in 0..1) {
                        Box(
                            Modifier
                                .padding(end = 6.dp)
                                .size(if (i == step) 16.dp else 6.dp, 6.dp)
                                .clip(CircleShape)
                                .background(if (i == step) Q.Gold else Q.NightMuted),
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    GoldButton(
                        stringResource(if (step == 0) R.string.guide_next else R.string.guide_done),
                        Modifier.testTag(if (step == 0) "guide_next" else "guide_done"),
                    ) {
                        if (step == 0) step = 1 else onDone()
                    }
                }
            }
        }
    }
}

/** The phone's devices now, read again whenever one comes or goes while the page is shown. */
@Composable
private fun rememberAttached(): Controllers.Attached {
    val context = LocalContext.current
    var attached by remember { mutableStateOf(Controllers.attached(context)) }
    DisposableEffect(Unit) {
        val inputs = context.getSystemService(Context.INPUT_SERVICE) as android.hardware.input.InputManager
        val listener = object : android.hardware.input.InputManager.InputDeviceListener {
            override fun onInputDeviceAdded(deviceId: Int) {
                attached = Controllers.attached(context)
            }

            override fun onInputDeviceRemoved(deviceId: Int) {
                attached = Controllers.attached(context)
            }

            override fun onInputDeviceChanged(deviceId: Int) {
                attached = Controllers.attached(context)
            }
        }
        inputs.registerInputDeviceListener(listener, android.os.Handler(android.os.Looper.getMainLooper()))
        onDispose { inputs.unregisterInputDeviceListener(listener) }
    }
    return attached
}

/**
 * The peripherals: controllers, keyboards and mice attached to the phone, each with how many are there now, and the
 * phone's microphone to the PC, with how it is now.
 */
@Composable
private fun PeripheralsPage(choices: SessionChoices, actions: SessionActions, onPage: (ControlPage) -> Unit) {
    val attached = rememberAttached()
    val resources = LocalContext.current.resources
    val count = { n: Int ->
        if (n == 0) resources.getString(R.string.none_attached) else resources.getQuantityString(R.plurals.attached, n, n)
    }
    Column(Modifier.clip(RoundedCornerShape(12.dp)).background(Q.NightChip)) {
        PageRow(
            QIcons.Gamepad, stringResource(R.string.peripherals_controllers), count(attached.controllers.size),
            "page_controllers",
        ) { onPage(ControlPage.Controllers) }
        PageRow(
            QIcons.Keyboard, stringResource(R.string.peripherals_keyboards), count(attached.keyboards.size),
            "page_keyboards",
        ) { onPage(ControlPage.Keyboards) }
        PageRow(
            QIcons.Mouse, stringResource(R.string.peripherals_mice), count(attached.mice.size), "page_mice",
        ) { onPage(ControlPage.Mice) }
        val microphone by actions.microphoneState.collectAsState()
        PageRow(
            QIcons.Microphone, stringResource(R.string.peripherals_microphone),
            microphoneSummary(choices.microphone, microphone), "page_microphone", last = true,
        ) { onPage(ControlPage.Microphone) }
    }
    Text(stringResource(R.string.caption_peripherals), color = Q.NightMuted, fontSize = 12.sp)
}

/** How the phone's microphone is now, in a few words: off, waiting for a program there, heard there, or refused. */
@Composable
private fun microphoneSummary(on: Boolean, state: MicrophoneState): String {
    val resources = LocalContext.current.resources
    return when {
        !on -> stringResource(R.string.summary_off)
        !state.on -> stringResource(R.string.mic_status_on)
        state.refused -> stringResource(R.string.mic_status_refused)
        state.record && state.tells == true -> {
            val named = state.listening.filter { it.isNotEmpty() }.distinct()
            resources.getString(
                R.string.mic_status_heard,
                if (named.isEmpty()) resources.getString(R.string.mic_a_program) else named.joinToString(", "),
            )
        }
        state.record -> stringResource(R.string.mic_status_recording)
        else -> stringResource(R.string.mic_status_waiting)
    }
}

/**
 * The microphone switch's action: turning it on asks for the microphone first where Queqiao may not use it yet (and,
 * refused, says where to allow it); off, or allowed, it goes to the PC at once.
 */
@Composable
fun rememberMicrophoneSwitch(actions: SessionActions): (Boolean) -> Unit {
    val context = LocalContext.current
    val ask = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission(),
    ) { granted -> if (granted) actions.microphone(true) else actions.microphoneRefused() }
    return { on ->
        if (on && !MicRecorder.granted(context)) {
            ask.launch(android.Manifest.permission.RECORD_AUDIO)
        } else {
            actions.microphone(on)
        }
    }
}

/**
 * The phone's microphone to that PC: programs there hear it on a virtual microphone (made that PC's default one unless
 * chosen otherwise); the phone records only while one of them uses it. Its button on the rail, if wanted.
 */
@Composable
private fun MicrophonePage(choices: SessionChoices, actions: SessionActions) {
    val state by actions.microphoneState.collectAsState()
    val switch = rememberMicrophoneSwitch(actions)
    SwitchRow(
        stringResource(R.string.mic_send), stringResource(R.string.caption_mic_send), choices.microphone,
        "microphone_switch",
    ) { switch(it) }
    if (choices.microphone) {
        Text(
            microphoneSummary(true, state), color = if (state.record) Q.Online else Q.NightMuted, fontSize = 13.sp,
            modifier = Modifier.padding(horizontal = 4.dp).testTag("microphone_status"),
        )
    }
    SwitchRow(
        stringResource(R.string.mic_default), stringResource(R.string.caption_mic_default), choices.microphoneDefault,
        "microphone_default_switch",
    ) { actions.microphoneDefault(it) }
    SwitchRow(
        stringResource(R.string.mic_on_rail), stringResource(R.string.caption_mic_on_rail), choices.microphoneOnRail,
        "microphone_rail_switch",
    ) { choices.microphoneOnRail(it) }
}

/** The devices of one kind attached to the phone, by name (and [note] for each, when there is one). */
@Composable
private fun AttachedList(devices: List<android.view.InputDevice>, note: (android.view.InputDevice) -> String = { "" }) {
    SectionTitle(stringResource(R.string.section_attached))
    Column(Modifier.clip(RoundedCornerShape(12.dp)).background(Q.NightChip).testTag("attached")) {
        if (devices.isEmpty()) {
            Text(
                stringResource(R.string.none_attached), color = Q.NightMuted, fontSize = 14.sp,
                modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            )
        }
        for (device in devices) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(device.name, color = Q.NightText, fontSize = 15.sp, modifier = Modifier.weight(1f), maxLines = 1)
                val said = note(device)
                if (said.isNotEmpty()) Text(said, color = Q.Gold, fontSize = 12.sp)
            }
        }
    }
}

@Composable
private fun Note(text: String) {
    Text(text, color = Q.NightMuted, fontSize = 13.sp)
}

/** Controllers: whether that PC plays them, which of the phone's is which there, and how. */
@Composable
private fun ControllersPage(engine: Engine, actions: SessionActions) {
    val attached = rememberAttached()
    val kinds by engine.inputKinds.collectAsState()
    val controllers = actions.sessionView?.controllers
    val assigned by (controllers?.assigned ?: kotlinx.coroutines.flow.MutableStateFlow(emptyMap())).collectAsState()
    val received by (controllers?.received ?: kotlinx.coroutines.flow.MutableStateFlow(emptySet())).collectAsState()
    val seen = stringResource(R.string.controller_input_seen)
    val onPc = stringResource(R.string.controller_on_pc)
    val press = stringResource(R.string.controller_press)
    AttachedList(attached.controllers) { device ->
        assigned[device.id]?.let { onPc.format(it + 1) } ?: if (device.id in received) seen else press
    }
    SectionTitle(stringResource(R.string.section_on_pc))
    Note(
        when {
            kinds.gamepads > 0 -> stringResource(R.string.controllers_pc_yes, kinds.gamepads)
            kinds.told -> stringResource(R.string.controllers_pc_no)
            else -> stringResource(R.string.controllers_pc_older)
        },
    )
    Note(stringResource(R.string.controllers_how))
}

/**
 * Keyboards: keys go to the PC as keys; what Android keeps, and the accessibility service that sends it too. A build
 * without that service (the Google Play one: [BuildConfig.KEYBOARD_SERVICE]) neither offers nor names it, and points to
 * the Shortcuts page for those keys instead.
 */
@Composable
private fun KeyboardsPage(choices: SessionChoices) {
    val context = LocalContext.current
    val attached = rememberAttached()
    AttachedList(attached.keyboards)
    SwitchRow(
        stringResource(R.string.keyboard_back_as_esc), stringResource(R.string.keyboard_back_as_esc_hint),
        choices.keyboardBackAsEsc, "keyboard_back_as_esc", onChange = choices::keyboardBackAsEsc,
    )
    Note(stringResource(R.string.keyboards_how))
    if (!BuildConfig.KEYBOARD_SERVICE) {
        Note(stringResource(R.string.keyboards_android_without_service))
        return
    }
    SectionTitle(stringResource(R.string.keyboard_service))
    // Read again when the page is shown again after the settings (the app comes back to the front).
    var on by remember { mutableStateOf(KeyboardService.turnedOn(context)) }
    DisposableEffect(Unit) {
        val lifecycle = (context as? androidx.activity.ComponentActivity)?.lifecycle
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            if (event == androidx.lifecycle.Lifecycle.Event.ON_RESUME) on = KeyboardService.turnedOn(context)
        }
        lifecycle?.addObserver(observer)
        onDispose { lifecycle?.removeObserver(observer) }
    }
    Note(stringResource(R.string.keyboards_android))
    val connected = KeyboardService.connected != null
    val status = when {
        connected -> R.string.keyboard_service_on
        on -> R.string.keyboard_service_pending
        else -> R.string.keyboard_service_off
    }
    Text(
        stringResource(status),
        color = if (connected) Q.Gold else Q.NightText, fontSize = 14.sp, modifier = Modifier.testTag("keyboard_service_state"),
    )
    ActionRow(QIcons.Keys, stringResource(R.string.keyboard_service_open), "keyboard_service_open") {
        KeyboardService.openSettings(context)
    }
    Note(stringResource(R.string.keyboard_service_restricted))
}

/** Mice and touchpads: what each does on that PC, and the mouse kept inside the picture. */
@Composable
private fun MicePage(actions: SessionActions) {
    val attached = rememberAttached()
    AttachedList(attached.mice)
    Note(stringResource(R.string.mice_how))
    var inside by remember { mutableStateOf(actions.sessionView?.mouseKeptInside == true) }
    SwitchRow(
        stringResource(R.string.mouse_inside), stringResource(R.string.caption_mouse_inside), inside, "mouse_inside",
    ) {
        inside = it
        actions.sessionView?.mouseKeptInside = it
    }
    Note(stringResource(R.string.mice_games))
}

