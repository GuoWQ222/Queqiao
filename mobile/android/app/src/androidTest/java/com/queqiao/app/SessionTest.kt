package com.queqiao.app

import android.app.UiAutomation
import android.content.pm.ActivityInfo
import android.graphics.Bitmap
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.graphics.PointF
import android.view.InputDevice
import android.view.MotionEvent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.SemanticsNodeInteractionsProvider
import androidx.compose.ui.test.assertHeightIsEqualTo
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.assertWidthIsEqualTo
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.click
import androidx.compose.ui.test.swipeLeft
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import kotlin.concurrent.thread

/**
 * The app as a person uses it, against a real server and a PC (scripts/run_android_e2e.sh starts both and passes
 * them as instrumentation arguments: server, pin, user, password, device): the sign-up page and back, log in, the
 * PC in the device list, connect, the picture decoded and shown, the phone turned to landscape and back with the
 * picture going on, touches and typing sent, the session tools holding it in landscape and back, disconnect.
 * Pictures of each screen go to the app's files (pulled by the script).
 */
@OptIn(ExperimentalTestApi::class)
@RunWith(AndroidJUnit4::class)
class SessionTest {
    /**
     * The phone's system set up before the app is started, through the shell:
     * - Xiaomi's HyperOS refuses an activity started by an app it counts as in the background unless that app may
     *   "display pop-up windows while running in the background" (HyperOS's own permission, app op 10021, off by
     *   default), test or not; the test lab's own screen is in front when the test starts the app, so the start was
     *   refused ("Abort background activity starts") and the test waited out its time limit. Elsewhere the op does
     *   not exist and nothing changes.
     * - Android's one-time hint for a first full-screen app ("Viewing full screen: to exit, swipe down from the top",
     *   ImmersiveModeConfirmation) marked as seen: on Android 15 it took the edge swipe the test makes. A person sees
     *   it once and taps it away.
     */
    @get:Rule(order = 0)
    val systemSetUp = object : org.junit.rules.ExternalResource() {
        override fun before() {
            val instrumentation = InstrumentationRegistry.getInstrumentation()
            val app = instrumentation.targetContext.packageName
            for (command in listOf(
                "appops set $app 10021 allow",
                "settings put secure immersive_mode_confirmations confirmed",
            )) {
                instrumentation.uiAutomation.executeShellCommand(command).use { output ->
                    java.io.FileInputStream(output.fileDescriptor).use { it.readBytes() }
                }
            }
        }
    }

    @get:Rule(order = 1)
    val rule = createAndroidComposeRule<MainActivity>()

    private val args = InstrumentationRegistry.getArguments()

    private fun arg(name: String): String = args.getString(name) ?: error("missing instrumentation argument $name")

    private fun SemanticsNodeInteractionsProvider.exists(tag: String): Boolean =
        onAllNodes(hasTestTag(tag)).fetchSemanticsNodes().isNotEmpty()

    /** The last step reached (each picture is one), and when: the watchdog names it. */
    @Volatile private var lastStep = "start"
    @Volatile private var lastStepAt = SystemClock.elapsedRealtime()

    /**
     * A step that never ends shows where it waits. On two slow real phones in Test Lab (2026-11-29) the test stopped
     * for 8 minutes with no error until the run's time limit. While no new step is reached for [STUCK_MS], the stacks
     * of the test's thread and of the app's main thread go to the log (tag SessionTest), every [STUCK_MS].
     */
    private fun watchdog(test: Thread): Thread = thread(name = "session-test-watchdog", isDaemon = true) {
        try {
            var dumpedAt = 0L
            while (true) {
                Thread.sleep(5_000)
                val now = SystemClock.elapsedRealtime()
                if (now - lastStepAt < STUCK_MS || now - dumpedAt < STUCK_MS) continue
                dumpedAt = now
                for (stuck in listOf(test, Looper.getMainLooper().thread)) {
                    Log.w(TAG, "${(now - lastStepAt) / 1000} s after \"$lastStep\": ${stuck.name} is ${stuck.state} at")
                    stuck.stackTrace.take(40).forEach { Log.w(TAG, "    at $it") }
                }
                // What the main thread has queued (who posted each message, when it is due): what keeps it busy.
                var lines = 0
                Looper.getMainLooper().dump({ line -> if (lines++ < 80) Log.w(TAG, "  main queue: $line") }, "")
            }
        } catch (_: InterruptedException) {
        }
    }

    private fun picture(name: String) {
        lastStep = name
        lastStepAt = SystemClock.elapsedRealtime()
        Thread.sleep(500)
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val bitmap = instrumentation.uiAutomation.takeScreenshot() ?: return
        val folder = File(instrumentation.targetContext.filesDir, "test_pictures").apply { mkdirs() }
        File(folder, "$name.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    @Test
    fun logInConnectControlDisconnect() {
        val dog = watchdog(Thread.currentThread())
        try {
            session()
        } catch (failure: Throwable) {
            picture("failure")
            throw failure
        } finally {
            dog.interrupt()
            InstrumentationRegistry.getInstrumentation().uiAutomation.setRotation(UiAutomation.ROTATION_UNFREEZE)
        }
    }

    /**
     * The phone turned to `rotation`: the picture goes on, decoded and drawn on the screen (the user, 2026-11-29: the
     * emulator's H.265 decoder lost its pictures when turned to landscape and the picture froze, the PCs sending
     * keyframes only when asked; since then the decoder writes into its own texture and only the renderer's window
     * changes with the phone).
     */
    private fun turn(rotation: Int, name: String) {
        InstrumentationRegistry.getInstrumentation().uiAutomation.setRotation(rotation)
        Thread.sleep(1500)
        val decoded = VideoDecoder.shownTotal
        val drawn = Renderer.drawnTotal
        rule.waitUntil(15_000) { VideoDecoder.shownTotal - decoded >= 10 && Renderer.drawnTotal - drawn >= 10 }
        picture(name)
    }

    /**
     * The PC's card in the device list, scrolled to: the list is lazy, and a card below the screen does not exist until
     * scrolled to (an account with several PCs: a real phone of the Test Lab run, its PC fifth, failed here).
     */
    private fun listed(device: String): Boolean = rule.exists("devices") && runCatching {
        rule.onNodeWithTag("devices").performScrollToNode(hasTestTag("connect:$device"))
    }.isSuccess

    /**
     * A button of the session's tools pressed through its click action (what a tap on it runs), without scrolling the
     * panel to it first. On two slow real phones (Test Lab, 2026-11-29) the test waited forever right as it scrolled
     * the tools panel to a button, the app's main thread idle all along; emulators and fast phones never did. Taps as
     * touches are tested on the picture.
     */
    private fun press(tag: String) {
        rule.onNodeWithTag(tag).performSemanticsAction(SemanticsActions.OnClick)
    }

    private fun landscape() =
        rule.activity.resources.configuration.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE

    /** The orientation the app asks Android for now (the rotate tile's choice during a session). */
    private fun requested() = rule.runOnUiThread { rule.activity.requestedOrientation }

    /**
     * Auto-rotate as on a real phone (the user, 2026-11-30: "Are you sure when the phone is in landscape it will
     * auto-rotate?"): the rotate tile back on Auto-rotate, the phone's own auto-rotate switched on, and the phone turned
     * by its accelerometer, Android turning the screen from it, not the test telling the screen to turn. The emulator's
     * accelerometer is set by the e2e script when this asks for it in the log ([SENSOR_TAG]); only where the script says
     * it does (`-e sensor_turn 1`), since no one turns Test Lab's phones.
     */
    private fun sensorTurn() {
        if (args.getString("sensor_turn") != "1") return
        assertTrue("the rotate tile on Auto-rotate", requested() == ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED)
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.setRotation(UiAutomation.ROTATION_UNFREEZE)
        automation.executeShellCommand("settings put system accelerometer_rotation 1").use { output ->
            java.io.FileInputStream(output.fileDescriptor).use { it.readBytes() }
        }
        Thread.sleep(1500)
        assertTrue("upright before the phone turns", !landscape())
        Log.i(SENSOR_TAG, "TURN landscape")
        rule.waitUntil(20_000) { landscape() }
        Thread.sleep(1500)
        val decoded = VideoDecoder.shownTotal
        val drawn = Renderer.drawnTotal
        rule.waitUntil(15_000) { VideoDecoder.shownTotal - decoded >= 10 && Renderer.drawnTotal - drawn >= 10 }
        picture("sensor_landscape")
        Log.i(SENSOR_TAG, "TURN portrait")
        rule.waitUntil(20_000) { !landscape() }
        Log.i(TAG, "sensor turn: landscape and back by the accelerometer, the picture going on")
    }

    private fun session() {
        val device = arg("device")
        // A saved login from an earlier run: log out first.
        // The gesture guide of a first session never covers what the test checks.
        // The rail's tab starts where it sits until moved (a run before may have moved it).
        // A picture size left on trial by a session that ended soon after it was chosen (SessionChoices.sizeTrial):
        // this session starts at the PC's own size and says why (checked once the picture is here).
        val prefs = rule.activity.getSharedPreferences("session", android.content.Context.MODE_PRIVATE)
        prefs.edit()
            .putBoolean(SessionChoices.GUIDE_SEEN, true)
            .remove(SessionChoices.TAB_PORTRAIT).remove(SessionChoices.TAB_LANDSCAPE)
            .putInt(SessionChoices.RESOLUTION, 720)
            .putInt(SessionChoices.SIZE_TRIAL, 720)
            .putLong(SessionChoices.SIZE_TRIAL_AT, System.currentTimeMillis())
            .commit()
        rule.waitUntil(20_000) { rule.exists("user") || rule.exists("menu") }
        if (rule.exists("menu")) {
            rule.onNodeWithTag("menu").performClick()
            rule.onNodeWithText(rule.activity.getString(R.string.log_out)).performClick()
            rule.waitUntil(20_000) { rule.exists("user") }
        }
        picture("login")
        rule.onNodeWithTag("user").performTextInput(arg("user"))
        rule.onNodeWithTag("password").performTextInput(arg("password"))
        // The test's own server: typed into the server's fields, which only a build without a server built in has
        // (QUEQIAO_DEFAULT_SERVER unset, as in android.yml): the app has no way to another server otherwise.
        assertTrue("the server's fields (a build without QUEQIAO_DEFAULT_SERVER)", rule.exists("server"))
        rule.onNodeWithTag("server").performTextInput(arg("server"))
        rule.onNodeWithTag("pin").performTextInput(arg("pin"))
        // The sign-up page and back: the password typed twice, a different second one stopped before anything is
        // sent (the core's sign_up check, in the app's language); back on the login page the fields are kept.
        rule.onNodeWithTag("switch_page").performScrollTo().performClick()
        rule.waitUntil(5_000) { rule.exists("repeat") && rule.exists("create_account") }
        rule.onNodeWithTag("repeat").performTextInput(arg("password") + "x")
        rule.onNodeWithTag("create_account").performScrollTo().performClick()
        rule.waitUntil(10_000) { rule.exists("error") }
        rule.onNodeWithTag("error").assertTextEquals(rule.activity.getString(R.string.passwords_differ))
        picture("sign_up")
        rule.onNodeWithTag("switch_page").performScrollTo().performClick()
        rule.waitUntil(5_000) { rule.exists("login") && !rule.exists("repeat") && !rule.exists("error") }
        // The keyboard is up and the form scrolls above it: the button is out of sight until scrolled to.
        rule.onNodeWithTag("login").performScrollTo().performClick()
        rule.waitUntil(40_000) { listed(device) || rule.exists("error") }
        assertTrue("logged in and the PC listed", rule.exists("connect:$device"))
        picture("devices")

        val before = VideoDecoder.shownTotal
        val drawnBefore = Renderer.drawnTotal
        rule.onNodeWithTag("connect:$device").performScrollTo().performClick()
        // The size left on trial: not asked for again, the choice back on the PC's own size, the person told with the
        // first picture. Checked then: the card goes by itself after 10 s, and 30 pictures of the test PC's still
        // screen can take longer than that (CI run 113: the card was gone on four of five emulators).
        val told = rule.activity.getString(R.string.size_trial_failed, 720)
        rule.waitUntil(60_000) { Engine.get(rule.activity).pcNotice.value?.text?.startsWith(told) == true }
        assertTrue(
            "the size's trial over and the PC's own size kept",
            prefs.getInt(SessionChoices.SIZE_TRIAL, -1) == 0 && prefs.getInt(SessionChoices.RESOLUTION, -1) == 0,
        )
        // Kept for this PC too (the picture's choices are each PC's own).
        val pc = Engine.get(rule.activity).devices.value.first { it.name == device }.id
        assertTrue(
            "the PC's own size kept for this PC",
            prefs.getInt(SessionChoices.pcKey(pc, SessionChoices.RESOLUTION), -1) == 0 &&
                prefs.getInt(SessionChoices.pcKey(pc, SessionChoices.SIZE_TRIAL), -1) == 0,
        )
        // Tapped away: the card would take the gestures' touches below.
        rule.waitUntil(5_000) { rule.exists("pc_notice") }
        picture("size_trial_told")
        rule.onNodeWithTag("pc_notice").performClick()
        rule.waitUntil(5_000) { !rule.exists("pc_notice") }
        rule.waitUntil(60_000) { VideoDecoder.shownTotal - before >= 30 && Renderer.drawnTotal - drawnBefore >= 30 }
        picture("session")
        // Wi-Fi out of power save while the session is in front (WifiLatency): Android lists the app's lock.
        assertTrue("the session's Wi-Fi lock held", wifiLockHeld())
        // The session's foreground service (SessionService), so that it goes on out of the app.
        assertTrue("the session's foreground service", sessionServiceForeground())
        turn(UiAutomation.ROTATION_FREEZE_90, "landscape")
        edgeSwipe()
        gestures()
        keyboardPanel()
        turn(UiAutomation.ROTATION_FREEZE_0, "portrait")

        // Touch mode: a tap clicks where it lands, two fingers scroll; then typing through the keyboard path.
        rule.onNodeWithTag("picture").performTouchInput { click(center) }
        rule.onNodeWithTag("picture").performTouchInput { swipeUp() }
        rule.activity.runOnUiThread {
            val view = findSession()
            view?.type("queqiao 鹊桥\n")
        }
        Thread.sleep(2000)
        keyboardPanel()
        // The control center from the rail: its tiles, the input mode, its pages.
        press("rail_controls")
        rule.waitUntil(5_000) { rule.exists("tile_disconnect") }
        picture("controls")
        // In portrait the control center covers at most 60% of the screen's height, the picture showing above it.
        val toolsHigh = rule.onNodeWithTag("tools").fetchSemanticsNode().boundsInRoot.height
        val screenHigh = rule.onRoot().fetchSemanticsNode().boundsInRoot.height
        assertTrue("the tools $toolsHigh px high of $screenHigh", toolsHigh <= screenHigh * (TOOLS_MAX_SHARE + 0.01f))
        // The third row of tiles (the user, 2026-12-05): the PC's screens, the network, peripherals, image quality;
        // the game mouse's sensitivity right under the tiles, always shown.
        assertTrue("sensitivity on the main page", rule.exists("sensitivity_1"))
        press("tile_quality")
        rule.waitUntil(5_000) { rule.exists("quality_sharp") }
        picture("controls_display")
        press("tools_back")
        rule.waitUntil(5_000) { rule.exists("tile_screens") }
        press("tile_screens")
        rule.waitUntil(5_000) { rule.exists("screen_1") }
        press("tools_back")
        rule.waitUntil(5_000) { rule.exists("tile_peripherals") }
        press("tile_peripherals")
        rule.waitUntil(5_000) { rule.exists("page_controllers") && rule.exists("page_mice") }
        press("tools_back")
        // Super Screen, a page of its own on the main page: asked first, then the PC answers. A PC without it (the
        // test's Linux agent on X11) says why in a note; one with it shows the virtual screen's size, and it is turned
        // off again.
        rule.waitUntil(5_000) { rule.exists("tile_super") }
        press("tile_super")
        rule.waitUntil(5_000) { rule.exists("super_switch") }
        press("super_switch")
        rule.waitUntil(5_000) { rule.exists("super_confirm") }
        press("super_confirm")
        rule.waitUntil(15_000) { rule.exists("super_note") || rule.exists("super_size") }
        picture("super_screen")
        if (rule.exists("super_size")) {
            press("super_switch")
            rule.waitUntil(15_000) { !rule.exists("super_size") }
        }
        press("tools_back")
        // Back from a page, the main page is where it was left, scrolled down to the row that opened it (a user,
        // 2026-12-05: it jumped to its top).
        rule.waitUntil(5_000) { rule.exists("page_security") }
        rule.onNodeWithTag("page_security").performScrollTo()
        rule.waitForIdle()
        val rowAt = rule.onNodeWithTag("page_security").fetchSemanticsNode().boundsInRoot.top
        press("page_security")
        rule.waitUntil(5_000) { !rule.exists("page_more") }
        press("tools_back")
        rule.waitUntil(5_000) { rule.exists("page_security") }
        rule.waitForIdle()
        val rowBack = rule.onNodeWithTag("page_security").fetchSemanticsNode().boundsInRoot.top
        assertTrue("back from Security the row is at $rowBack px, was at $rowAt", kotlin.math.abs(rowBack - rowAt) < 2f)
        // More: the clipboard and the small window; the network is a tile now, the gesture guide beside the modes.
        press("page_more")
        rule.waitUntil(5_000) { rule.exists("clipboard_row") }
        assertTrue("no network or guide row in More", !rule.exists("page_network") && !rule.exists("guide_row"))
        press("tools_back")
        // The network from its tile, and back to the main page.
        rule.waitUntil(5_000) { rule.exists("tile_network") }
        press("tile_network")
        rule.waitUntil(5_000) { rule.exists("net_path") }
        // How the packets travel, from the session's path: UDP here (no relay over TCP in this test).
        rule.waitUntil(5_000) { Engine.get(rule.activity).session.value.transport == "UDP" }
        // No VPN in the emulator: the Network page's VPN note stays away.
        assertTrue("no VPN note without a VPN", !rule.exists("net_vpn_note"))
        // The phone's networks reached the core (PhoneNetworks): the path names the network the session is on.
        rule.waitUntil(5_000) { Engine.get(rule.activity).session.value.network.isNotEmpty() }
        picture("controls_network")
        relayChoice()
        press("tools_back")
        rule.waitUntil(5_000) { rule.exists("tile_rotate") }
        // The rotate tile: held in landscape while the phone stays upright, the picture going on; then through
        // portrait back to the phone's own setting (upright here: the rotation the test froze last).
        press("tile_rotate")
        rule.waitUntil(10_000) { landscape() }
        Thread.sleep(1500)
        val held = VideoDecoder.shownTotal
        val heldDrawn = Renderer.drawnTotal
        rule.waitUntil(15_000) { VideoDecoder.shownTotal - held >= 10 && Renderer.drawnTotal - heldDrawn >= 10 }
        picture("held_landscape")
        // In landscape the control center is a panel beside the rail: at most half the screen's width.
        val toolsWide = rule.onNodeWithTag("tools").fetchSemanticsNode().boundsInRoot.width
        val screenWide = rule.onRoot().fetchSemanticsNode().boundsInRoot.width
        assertTrue("the tools $toolsWide px wide of $screenWide", toolsWide <= screenWide * 0.5f)
        press("tile_rotate")
        rule.waitUntil(10_000) { !landscape() }
        // The panel laid out again for portrait first: a press in between was lost once (CI run 57, the tile left on
        // Portrait, which "upright" alone did not tell apart).
        rule.waitForIdle()
        press("tile_rotate")
        rule.waitUntil(5_000) { requested() == ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED }
        assertTrue("upright again", !landscape())
        sensorTurn()
        files()
        press("rail_controls")
        rule.waitUntil(5_000) { rule.exists("tile_disconnect") }
        press("tile_disconnect")
        // Back on the device list. The test's agent takes one session (--sessions 1) and quits: its card then shows it
        // offline (Wake up), not Connect.
        rule.waitUntil(20_000) { rule.exists("menu") && !rule.exists("rail_controls") }
        picture("after")
        // The session over: its Wi-Fi lock let go, its foreground service gone.
        rule.waitUntil(5_000) { !wifiLockHeld() }
        rule.waitUntil(5_000) { !sessionServiceForeground() }
    }

    /** Whether Android runs the app's SessionService as a foreground service (`dumpsys activity services`). */
    private fun sessionServiceForeground(): Boolean =
        InstrumentationRegistry.getInstrumentation().uiAutomation
            .executeShellCommand("dumpsys activity services ${rule.activity.packageName}").use { output ->
                java.io.FileInputStream(output.fileDescriptor).use { String(it.readBytes()) }
            }
            .split("* ServiceRecord{")
            .any { it.contains(".SessionService}") && it.contains("isForeground=true") }

    /** Whether Android's Wi-Fi service lists the session's lock among those held (`dumpsys wifi`, WifiLockManager). */
    private fun wifiLockHeld(): Boolean =
        InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand("dumpsys wifi").use { output ->
            java.io.FileInputStream(output.fileDescriptor).use { String(it.readBytes()) }
        }.contains("WifiLock{Queqiao:session ")

    /**
     * The touch gestures, as fingers make them: each one injected through the system's input (UiAutomation, the
     * touchscreen's source, every finger its own pointer), so the app gets the events a finger gives. What the PC got
     * is checked on its side: the test PC records its display's clicks, wheel and moves (xev), and a middle click
     * between the gestures (never made by one) tells them apart. [GESTURE_POINTS] says where each lands on the PC's
     * screen (fractions of it); the record's check (scripts/check_gestures.py) expects, in order:
     * 1 tap: a left click there; 2 two-finger tap: a right click; 3 long press: a right click; 4 drag: the left button
     * down at its start, up at its end; 5 two fingers down: wheel up only; 6 two fingers up: wheel down only; 7 pinch
     * out: no button (the phone zooms; checked here); 8 a tap in the zoomed picture: a left click where the finger is
     * on it; 9 a hold in the zoomed picture, lifted: a right click there; 10 a hold in the zoomed picture, then a drag:
     * the left button down at its start, up at its end; 11 one finger moved in the zoomed picture: nothing at all (the
     * picture moves with it; checked here); 12 pinch in: no button (back to the whole picture); mouse mode: 13 a
     * finger's move: the pointer right, no button; 14 a tap, then a double tap held and moved: a click, then the left
     * button down, moved right, up; touch mode again: 15 the rail put away, its tab dragged and tapped ([railTab]):
     * nothing at all; an external mouse ([Mouse]): 16 its clicks on the open control center's "Screen touch" and on the
     * picture beside it (which closes the control center): no button; 17 its left click on the picture: a left click
     * there; 18 its right click: a right click there.
     */
    private fun gestures() {
        val engine = Engine.get(rule.activity)
        val touch = Touch()
        val density = rule.activity.resources.displayMetrics.density
        fun <T> onMain(block: () -> T): T {
            var result: Result<T>? = null
            InstrumentationRegistry.getInstrumentation().runOnMainSync { result = runCatching(block) }
            return result!!.getOrThrow()
        }
        val view = onMain { findSession() } ?: error("no session view")
        fun area() = onMain { view.pictureArea }
        fun viewSize() = onMain { view.width to view.height }
        val origin = onMain { IntArray(2).also { view.getLocationOnScreen(it) } }
        // A point of the picture (fractions of it, as it is drawn now) on the screen.
        fun at(fx: Float, fy: Float): PointF {
            val a = area()
            return PointF(origin[0] + a.left + fx * a.width, origin[1] + a.top + fy * a.height)
        }
        fun offset(p: PointF, dxDp: Float, dyDp: Float = 0f) = PointF(p.x + dxDp * density, p.y + dyDp * density)
        // Between two gestures: a middle click (the record's marker), the PC given time to have the last one.
        fun mark() {
            Thread.sleep(400)
            engine.button("middle", true)
            engine.button("middle", false)
            Thread.sleep(400)
        }
        fun twoFingers(a: PointF, b: PointF, toA: PointF, toB: PointF, ms: Long) {
            touch.down(0, a)
            Thread.sleep(20)
            touch.down(1, b)
            touch.glide(ms, 0 to (a to toA), 1 to (b to toB))
            touch.up(1)
            touch.up(0)
        }
        val (tap, twoTap, hold) = Triple(GESTURE_POINTS[0], GESTURE_POINTS[1], GESTURE_POINTS[2])
        val (dragFrom, dragTo, zoomedTap) = Triple(GESTURE_POINTS[3], GESTURE_POINTS[4], GESTURE_POINTS[5])
        rule.waitUntil(5_000) { area().width > 0 }
        val fitted = area()
        mark()
        // 1 Tap.
        touch.tap(at(tap.x, tap.y))
        mark()
        // 2 Two-finger tap: the second finger 60 dp beside the first, both up within 150 ms.
        val first = at(twoTap.x, twoTap.y)
        touch.down(0, first)
        Thread.sleep(30)
        touch.down(1, offset(first, 60f))
        Thread.sleep(80)
        touch.up(1)
        touch.up(0)
        mark()
        // 3 Long press: held 900 ms.
        touch.down(0, at(hold.x, hold.y))
        Thread.sleep(900)
        touch.up(0)
        mark()
        // 4 Drag: one finger, 500 ms.
        touch.down(0, at(dragFrom.x, dragFrom.y))
        touch.glide(500, 0 to (at(dragFrom.x, dragFrom.y) to at(dragTo.x, dragTo.y)))
        touch.up(0)
        mark()
        // 5, 6 Two fingers down (wheel up: the page follows the fingers, as a phone's list), then up (wheel down).
        val top = listOf(at(0.62f, 0.25f), at(0.78f, 0.25f))
        val bottom = listOf(at(0.62f, 0.70f), at(0.78f, 0.70f))
        twoFingers(top[0], top[1], bottom[0], bottom[1], 600)
        mark()
        twoFingers(bottom[0], bottom[1], top[0], top[1], 600)
        mark()
        // 7 Pinch out about the picture's middle: 100 dp apart to 400 dp, the picture four times as large.
        val middle = at(0.5f, 0.5f)
        twoFingers(
            offset(middle, -50f), offset(middle, 50f), offset(middle, -200f), offset(middle, 200f), 500,
        )
        Thread.sleep(300)
        val zoomed = area()
        val zoom = zoomed.width / fitted.width
        picture("gesture_zoomed")
        Log.i(TAG, "gestures: pinched out to ${"%.2f".format(zoom)} times")
        assertTrue("pinch out zooms in (${"%.2f".format(zoom)} times)", zoom >= 2f)
        mark()
        // 8 A tap in the zoomed picture: where the finger is on it (inside the view).
        val inZoomed = at(zoomedTap.x, zoomedTap.y)
        val (wide, high) = viewSize()
        assertTrue(
            "the zoomed tap's point is in the view",
            inZoomed.x - origin[0] in 0f..wide.toFloat() && inZoomed.y - origin[1] in 0f..high.toFloat(),
        )
        touch.tap(inZoomed)
        mark()
        fun inView(p: PointF) = p.x - origin[0] in 0f..wide.toFloat() && p.y - origin[1] in 0f..high.toFloat()
        // 9 A hold in the zoomed picture, lifted where it was (zoomed in, a hold makes the finger the PC's).
        val zoomedHold = at(GESTURE_POINTS[8].x, GESTURE_POINTS[8].y)
        assertTrue("the zoomed hold's point is in the view", inView(zoomedHold))
        touch.down(0, zoomedHold)
        Thread.sleep(900)
        touch.up(0)
        mark()
        // 10 A hold in the zoomed picture, then a drag: the PC's drag.
        val zoomedFrom = at(GESTURE_POINTS[9].x, GESTURE_POINTS[9].y)
        val zoomedTo = at(GESTURE_POINTS[10].x, GESTURE_POINTS[10].y)
        assertTrue("the zoomed drag's points are in the view", inView(zoomedFrom) && inView(zoomedTo))
        touch.down(0, zoomedFrom)
        Thread.sleep(900)
        touch.glide(500, 0 to (zoomedFrom to zoomedTo))
        touch.up(0)
        mark()
        // 11 One finger moved in the zoomed picture (a user's report, 2026-12-05: it moved only with two fingers): the
        // picture follows it, 80 dp right; nothing goes to the PC.
        val unmoved = area()
        val start = at(0.5f, 0.5f)
        touch.down(0, start)
        touch.glide(400, 0 to (start to offset(start, 80f)))
        touch.up(0)
        Thread.sleep(300)
        val panned = (area().left - unmoved.left) / density
        Log.i(TAG, "gestures: one finger moved the zoomed picture ${"%.1f".format(panned)} dp")
        assertTrue(
            "one finger moves the zoomed picture (${"%.1f".format(panned)} dp of 80)",
            kotlin.math.abs(panned - 80f) < 4f,
        )
        mark()
        // 12 Pinch in: back to the whole picture.
        twoFingers(
            offset(middle, -200f), offset(middle, 200f), offset(middle, -40f), offset(middle, 40f), 500,
        )
        Thread.sleep(300)
        val back = area()
        assertTrue("pinch in shows the whole picture again ($back, was $fitted)", kotlin.math.abs(back.width - fitted.width) < 2f)
        mark()
        // Mouse mode (the control center's choice): the finger moves the pointer as a touchpad.
        press("rail_controls")
        rule.waitUntil(5_000) { rule.exists("mode_mouse") }
        press("mode_mouse")
        press("rail_controls")
        rule.waitUntil(5_000) { !rule.exists("mode_mouse") }
        Thread.sleep(300)
        // The mouse's buttons on the screen, their smaller sizes (the user, 2026-12-05: the larger ones were pressed by
        // mistake and covered the picture).
        rule.waitUntil(5_000) { rule.exists("mouse_left") && rule.exists("mouse_wheel") }
        rule.onNodeWithTag("mouse_left").assertWidthIsEqualTo(48.dp).assertHeightIsEqualTo(48.dp)
        rule.onNodeWithTag("mouse_wheel").assertWidthIsEqualTo(32.dp).assertHeightIsEqualTo(112.dp)
        picture("mouse_buttons")
        // 13 One finger moved right.
        touch.down(0, at(0.55f, 0.5f))
        touch.glide(400, 0 to (at(0.55f, 0.5f) to at(0.75f, 0.5f)))
        touch.up(0)
        mark()
        // 14 A tap; then down again at once (within 300 ms), held and moved right: a drag.
        touch.tap(at(0.6f, 0.6f))
        Thread.sleep(100)
        touch.down(0, at(0.6f, 0.6f))
        touch.glide(300, 0 to (at(0.6f, 0.6f) to offset(at(0.6f, 0.6f), 120f)))
        touch.up(0)
        mark()
        press("rail_controls")
        rule.waitUntil(5_000) { rule.exists("mode_touch") }
        press("mode_touch")
        press("rail_controls")
        rule.waitUntil(5_000) { !rule.exists("mode_touch") }
        // 15 The rail's tab, in touch mode (where a finger's down alone moves the PC's pointer).
        railTab(touch)
        mark()
        // 16 A mouse on the control center (a user's report, 2026-12-04: a click on its "Screen touch" also clicked a
        // link on the PC's page under it): its press goes to the control center, its ACTION_BUTTON_PRESS to the view
        // under it (Compose passes those to the views by place alone); neither is the PC's. "Screen touch" is chosen
        // already: nothing changes. Then a click on the picture beside it closes it (the scrim's), again not the PC's.
        val mouse = Mouse(rule.activity)
        press("rail_controls")
        rule.waitUntil(5_000) { rule.exists("mode_touch") }
        val panel = rule.onNodeWithTag("tools").fetchSemanticsNode().boundsInWindow
        // Below the panel's fold in landscape since the third row of tiles and the sensitivity above it (2026-12-05):
        // scrolled to first, only then (scrolling the tools hung two slow real phones, see press).
        val shown = rule.onNodeWithTag("mode_touch").fetchSemanticsNode().boundsInWindow
        if (shown.height < 1f || shown.top < panel.top || shown.bottom > panel.bottom) {
            rule.onNodeWithTag("mode_touch").performScrollTo()
            rule.waitForIdle()
        }
        val segment = rule.onNodeWithTag("mode_touch").fetchSemanticsNode().boundsInWindow.center
        assertTrue("Screen touch within the control center", panel.contains(segment))
        mouse.click(PointF(segment.x, segment.y), MotionEvent.BUTTON_PRIMARY)
        Thread.sleep(300)
        assertTrue("the control center stays open after a mouse click on it", rule.exists("tools"))
        // Beside it: it lies at the right edge (landscape) or at the bottom (portrait).
        val (windowWide, windowHigh) =
            onMain { rule.activity.window.decorView.width to rule.activity.window.decorView.height }
        val beside = if (panel.left > windowWide * 0.3f) {
            PointF(panel.left * 0.4f, windowHigh * 0.5f)
        } else {
            PointF(windowWide * 0.5f, panel.top * 0.4f)
        }
        mouse.click(beside, MotionEvent.BUTTON_PRIMARY)
        rule.waitUntil(5_000) { !rule.exists("tools") }
        mark()
        // 17 and 18 The mouse's left and right clicks on the picture: each the PC's once, where it points.
        mouse.click(mouse.inWindow(at(GESTURE_POINTS[6].x, GESTURE_POINTS[6].y)), MotionEvent.BUTTON_PRIMARY)
        mark()
        mouse.click(mouse.inWindow(at(GESTURE_POINTS[7].x, GESTURE_POINTS[7].y)), MotionEvent.BUTTON_SECONDARY)
        mark()
        Log.i(TAG, "gestures: done")
    }

    /**
     * The keyboard panel (the rail's keyboard button; a user's request, 2026-12-05): its three pages under their tabs,
     * the PC keyboard's two a swipe apart and its keys pressed, the shortcuts; beside the rail in landscape, the
     * picture moved above it in portrait (it fits there whole); closed again with its own button.
     */
    private fun keyboardPanel() {
        press("rail_keyboard")
        rule.waitUntil(5_000) { rule.exists("keyboard_panel") }
        press("keyboard_tab_pc")
        rule.waitUntil(5_000) { rule.exists("pc_key_Q") && rule.exists("pc_mod_Ctrl") }
        press("pc_key_Q")
        rule.waitForIdle()
        Thread.sleep(300)
        val panel = rule.onNodeWithTag("keyboard_panel").fetchSemanticsNode().boundsInRoot
        if (landscape()) {
            val rail = rule.onNodeWithTag("rail").fetchSemanticsNode().boundsInRoot
            assertTrue("the keyboard panel ($panel) ends where the rail ($rail) begins", panel.right <= rail.left + 1f)
        } else {
            var area: Area? = null
            InstrumentationRegistry.getInstrumentation().runOnMainSync { area = findSession()?.pictureArea }
            val shown = area ?: error("no session view")
            assertTrue(
                "the picture ($shown) above the keyboard panel ($panel)",
                shown.top + shown.height <= panel.top + 2f,
            )
        }
        picture(if (landscape()) "keyboard_pc_landscape" else "keyboard_pc")
        rule.onNodeWithTag("pc_pager").performTouchInput { swipeLeft() }
        rule.waitUntil(5_000) { rule.exists("pc_key_F5") && !rule.exists("pc_key_Q") }
        press("pc_key_End")
        picture(if (landscape()) "keyboard_pc_2_landscape" else "keyboard_pc_2")
        press("keyboard_tab_shortcuts")
        rule.waitUntil(5_000) { rule.exists("shortcut_Ctrl+C") }
        picture(if (landscape()) "keyboard_shortcuts_landscape" else "keyboard_shortcuts")
        press("keyboard_close")
        rule.waitUntil(5_000) { !rule.exists("keyboard_panel") }
    }

    /**
     * The rail put away to its magpie tab, which a finger drags to any edge (the user's request, 2026-12-01): at first
     * at the right edge's middle; dragged towards the left side it follows the finger, and let go it slides to the left
     * edge at the height it was let go; dragged from there towards the top it goes to the top edge where it was let go.
     * The place is kept (landscape's only: portrait's stays the bottom's middle), and the tab is there again after the
     * rail was shown and put away once more. A tap on it still brings the rail back. None of it reaches the picture:
     * no touch event reaches the session view (checked here) and nothing reaches the PC (the gesture record's 15th
     * part, scripts/check_gestures.py).
     */
    private fun railTab(touch: Touch) {
        val activity = rule.activity
        val density = activity.resources.displayMetrics.density
        fun <T> onMain(block: () -> T): T {
            var result: Result<T>? = null
            InstrumentationRegistry.getInstrumentation().runOnMainSync { result = runCatching(block) }
            return result!!.getOrThrow()
        }
        fun distance(a: PointF, b: PointF) = kotlin.math.hypot(a.x - b.x, a.y - b.y)
        val (wide, high) = onMain { activity.window.decorView.width to activity.window.decorView.height }
        val origin = onMain { IntArray(2).also { activity.window.decorView.getLocationOnScreen(it) } }
        // The tab's centre on the screen, once it has come to rest (Compose waits for its slide).
        fun tab(): PointF {
            rule.waitForIdle()
            val node = rule.onNodeWithTag("rail_show").fetchSemanticsNode()
            val at = node.positionInWindow
            return PointF(origin[0] + at.x + node.size.width / 2f, origin[1] + at.y + node.size.height / 2f)
        }
        val seen = java.util.Collections.synchronizedList(mutableListOf<Int>())
        onMain {
            (findSession() ?: error("no session view")).setOnTouchListener { _, event ->
                seen.add(event.actionMasked)
                false
            }
        }
        try {
            press("rail_hide")
            rule.waitUntil(5_000) { rule.exists("rail_show") && !rule.exists("rail_controls") }
            val first = tab()
            picture("rail_tab")
            assertTrue(
                "the tab at the right edge's middle at first: $first, the window $wide x $high",
                first.x > origin[0] + wide - 30 * density &&
                    kotlin.math.abs(first.y - (origin[1] + high / 2f)) < 40 * density,
            )
            // Towards the left side, above the middle: the tab follows the finger (less the touch slop).
            val toLeft = PointF(origin[0] + wide * 0.1f, origin[1] + high * 0.35f)
            touch.down(0, first)
            touch.glide(400, 0 to (first to toLeft))
            val held = tab()
            assertTrue(
                "the tab follows the finger: $held, the finger at $toLeft",
                distance(held, toLeft) < 24 * density,
            )
            touch.up(0)
            val left = tab()
            picture("rail_tab_left")
            assertTrue(
                "let go, the tab slid to the left edge where it was let go: $left, let go at $held",
                left.x < origin[0] + 30 * density && kotlin.math.abs(left.y - held.y) < 2 * density,
            )
            // The tab's place is the phone's own, whichever PC (none named here).
            val kept = SessionChoices(activity, "")
            assertTrue("landscape's place kept: ${kept.tabLandscape}", kept.tabLandscape.edge == TabEdge.Left)
            assertTrue("portrait's place its own: ${kept.tabPortrait}", kept.tabPortrait == TabPlace.default(false))
            // From there towards the top, right of the middle: the top edge.
            val toTop = PointF(origin[0] + wide * 0.6f, origin[1] + high * 0.08f)
            touch.down(0, left)
            touch.glide(400, 0 to (left to toTop))
            touch.up(0)
            val top = tab()
            picture("rail_tab_top")
            // The top edge is the safe area's: below the status bar where it is shown (API 27 and 29 show it on the
            // side; 24 px there at density 1 put the tab at y 32, 2026-12-01).
            val safeTop = onMain {
                androidx.core.view.ViewCompat.getRootWindowInsets(activity.window.decorView)
                    ?.getInsets(
                        androidx.core.view.WindowInsetsCompat.Type.systemBars() or
                            androidx.core.view.WindowInsetsCompat.Type.displayCutout(),
                    )?.top ?: 0
            }
            assertTrue(
                "then at the top edge where it was let go: $top (the safe area from $safeTop), let go near $toTop",
                top.y < origin[1] + safeTop + 30 * density && kotlin.math.abs(top.x - toTop.x) < 24 * density,
            )
            val keptTop = SessionChoices(activity, "").tabLandscape
            assertTrue("kept: $keptTop", keptTop.edge == TabEdge.Top)
            // A tap brings the rail back; put away again, the tab is where it was left.
            touch.tap(top)
            rule.waitUntil(5_000) { rule.exists("rail_hide") }
            press("rail_hide")
            rule.waitUntil(5_000) { rule.exists("rail_show") }
            val again = tab()
            assertTrue("put away again, the tab where it was: $again, was $top", distance(again, top) < 2 * density)
            touch.tap(again)
            rule.waitUntil(5_000) { rule.exists("rail_controls") }
            Thread.sleep(300)
            Log.i(TAG, "rail tab: right $first, held $held, left $left, top $top; ${seen.size} events to the picture")
            assertTrue(
                "nothing reached the picture: ${seen.map { MotionEvent.actionToString(it) }}",
                seen.isEmpty(),
            )
        } finally {
            onMain { findSession()?.setOnTouchListener(null) }
        }
    }

    /**
     * An external mouse's click as Android's input reader makes it (a move there; ACTION_DOWN and ACTION_BUTTON_PRESS;
     * ACTION_BUTTON_RELEASE and ACTION_UP; a move again), given to the activity's window on the main thread as the
     * system gives it (the window's pixels): the press and its button events take ways of their own through Compose to
     * the views, which is what the mouse's gestures test. (UiAutomation cannot send ACTION_BUTTON_PRESS: its action
     * button cannot be set from an app.)
     */
    private class Mouse(private val activity: android.app.Activity) {
        private val instrumentation = InstrumentationRegistry.getInstrumentation()

        /** A point on the screen in the window's pixels. */
        fun inWindow(screen: PointF): PointF {
            val origin = IntArray(2)
            instrumentation.runOnMainSync { activity.window.decorView.getLocationOnScreen(origin) }
            return PointF(screen.x - origin[0], screen.y - origin[1])
        }

        fun click(at: PointF, button: Int) {
            val downTime = SystemClock.uptimeMillis()
            fun send(vararg steps: Pair<Int, Int>) = instrumentation.runOnMainSync {
                val decor = activity.window.decorView
                for ((action, buttons) in steps) {
                    val properties = arrayOf(
                        MotionEvent.PointerProperties().apply {
                            id = 0
                            toolType = MotionEvent.TOOL_TYPE_MOUSE
                        },
                    )
                    val coords = arrayOf(
                        MotionEvent.PointerCoords().apply {
                            x = at.x
                            y = at.y
                            pressure = if (buttons != 0) 1f else 0f
                        },
                    )
                    val event = MotionEvent.obtain(
                        downTime, SystemClock.uptimeMillis(), action, 1, properties, coords, 0, buttons, 1f, 1f, 0, 0,
                        InputDevice.SOURCE_MOUSE, 0,
                    )
                    if (action == MotionEvent.ACTION_DOWN || action == MotionEvent.ACTION_UP) {
                        decor.dispatchTouchEvent(event)
                    } else {
                        decor.dispatchGenericMotionEvent(event)
                    }
                    event.recycle()
                }
            }
            send(MotionEvent.ACTION_HOVER_MOVE to 0)
            Thread.sleep(50)
            send(MotionEvent.ACTION_DOWN to button, MotionEvent.ACTION_BUTTON_PRESS to button)
            Thread.sleep(80)
            send(MotionEvent.ACTION_BUTTON_RELEASE to 0, MotionEvent.ACTION_UP to 0, MotionEvent.ACTION_HOVER_MOVE to 0)
        }
    }

    /** Fingers on the touchscreen through the system's input (screen pixels), as a hand's: each its own pointer. */
    private class Touch {
        private val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        private var downTime = 0L
        private val fingers = linkedMapOf<Int, PointF>()

        private fun send(action: Int) {
            val ids = fingers.keys.toList()
            val properties = Array(ids.size) { i ->
                MotionEvent.PointerProperties().apply {
                    id = ids[i]
                    toolType = MotionEvent.TOOL_TYPE_FINGER
                }
            }
            val coords = Array(ids.size) { i ->
                MotionEvent.PointerCoords().apply {
                    x = fingers.getValue(ids[i]).x
                    y = fingers.getValue(ids[i]).y
                    pressure = 1f
                    size = 0.1f
                }
            }
            val event = MotionEvent.obtain(
                downTime, SystemClock.uptimeMillis(), action, ids.size, properties, coords, 0, 0, 1f, 1f, 0, 0,
                InputDevice.SOURCE_TOUCHSCREEN, 0,
            )
            val sent = automation.injectInputEvent(event, true)
            event.recycle()
            check(sent) { "touch not injected" }
        }

        private fun indexed(action: Int, id: Int) = action or (fingers.keys.indexOf(id) shl MotionEvent.ACTION_POINTER_INDEX_SHIFT)

        fun down(id: Int, at: PointF) {
            if (fingers.isEmpty()) downTime = SystemClock.uptimeMillis()
            fingers[id] = PointF(at.x, at.y)
            send(if (fingers.size == 1) MotionEvent.ACTION_DOWN else indexed(MotionEvent.ACTION_POINTER_DOWN, id))
        }

        fun up(id: Int) {
            send(if (fingers.size == 1) MotionEvent.ACTION_UP else indexed(MotionEvent.ACTION_POINTER_UP, id))
            fingers.remove(id)
        }

        /** The fingers moved from their start to their end (each: id to (from to to)) in [ms], a step each 10 ms. */
        fun glide(ms: Long, vararg paths: Pair<Int, Pair<PointF, PointF>>) {
            val steps = (ms / 10).toInt().coerceAtLeast(1)
            for (step in 1..steps) {
                val f = step.toFloat() / steps
                for ((id, path) in paths) {
                    val (from, to) = path
                    fingers[id] = PointF(from.x + (to.x - from.x) * f, from.y + (to.y - from.y) * f)
                }
                send(MotionEvent.ACTION_MOVE)
                Thread.sleep(10)
            }
        }

        fun tap(at: PointF) {
            down(0, at)
            Thread.sleep(60)
            up(0)
        }
    }

    /**
     * The Network page's relay choice, as the desktop viewer's: the account's relay servers listed; "always through a
     * relay server" on, the session reconnecting through one with the picture going on; that relay server chosen by
     * name; then both back as before (off, automatic: what the app keeps for the next session), the picture going on.
     */
    private fun relayChoice() {
        val engine = Engine.get(rule.activity)
        // The picture goes on (the test PC's screen changes once a second, its clock).
        fun pictures(what: String) {
            val shown = VideoDecoder.shownTotal
            rule.waitUntil(30_000) { VideoDecoder.shownTotal - shown >= 5 }
            Log.i(TAG, "$what: path ${engine.session.value.path}, relay ${engine.session.value.relay}")
        }
        // The relays come with the account server's answer. A server without relays (the CI's own, no TURN) offers
        // Automatic only and says so; the switch then applies from the next session, this one going on as it is.
        val until = SystemClock.uptimeMillis() + 8_000
        while (engine.relays.value.isEmpty() && SystemClock.uptimeMillis() < until) Thread.sleep(100)
        if (engine.relays.value.isEmpty()) {
            assertTrue("no relay servers, said", rule.exists("relay_none"))
            press("relay_always")
            rule.waitUntil(5_000) { engine.relayChoice.value.always }
            pictures("always through a relay server, no relay servers (from the next session)")
            picture("relay_always")
            press("relay_always")
            rule.waitUntil(5_000) { engine.relayChoice.value == RelayChoice() }
            return
        }
        val first = engine.relays.value.first()
        rule.onNodeWithTag("relay:${first.name}").performScrollTo()
        picture("relay_choices")
        press("relay_always")
        rule.waitUntil(45_000) { engine.session.value.relayed && engine.relayChoice.value.always }
        pictures("always through a relay server")
        picture("relay_always")
        press("relay:${first.name}")
        rule.waitUntil(5_000) { engine.relayChoice.value.server == first.name }
        rule.waitUntil(45_000) { engine.session.value.relayed && engine.session.value.relay == first.place }
        pictures("relay server ${first.name} chosen")
        press("relay_always")
        press("relay_auto")
        rule.waitUntil(5_000) { engine.relayChoice.value == RelayChoice() }
        Thread.sleep(5_000)
        pictures("back to automatic")
        rule.onNodeWithTag("net_path").performScrollTo()
    }

    /**
     * In landscape the picture reaches the screen's top edge, where a PC window's title bar often is. The phone's bars
     * are hidden during a session ([SessionBars]), so a finger dragged down from that edge must reach the picture
     * whole (the system shows its bars over it for a moment) and the notification shade stay closed. Then the earlier
     * way for comparison, the bars shown: the same swipe pulls the shade down on stock Android (logged, not checked:
     * the phone's own system decides); the bars must be hidden again once the app has the focus back.
     */
    private fun edgeSwipe() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val activity = rule.activity
        val window = activity.window
        fun <T> onMain(block: () -> T): T {
            var result: Result<T>? = null
            instrumentation.runOnMainSync { result = runCatching(block) }
            return result!!.getOrThrow()
        }
        fun shell(command: String) = instrumentation.uiAutomation.executeShellCommand(command).use { output ->
            java.io.FileInputStream(output.fileDescriptor).use { it.readBytes() }
        }
        fun hidden() = onMain { SessionBars.statusHidden(window) }
        fun focused() = onMain { activity.hasWindowFocus() }
        // One finger from the top edge's middle, two thirds of the way down in 250 ms (the system's edge swipe is one
        // within 500 ms); what reached the session view, read without changing what it does.
        fun swipe(): List<Int> {
            val seen = java.util.Collections.synchronizedList(mutableListOf<Int>())
            val (wide, high) = onMain {
                val view = findSession() ?: error("no session view")
                view.setOnTouchListener { _, event ->
                    seen.add(event.actionMasked)
                    false
                }
                window.decorView.width to window.decorView.height
            }
            shell("input swipe ${wide / 2} 1 ${wide / 2} ${high * 2 / 3} 250")
            Thread.sleep(1500)
            onMain { findSession()?.setOnTouchListener(null) }
            return seen.toList()
        }
        fun names(actions: List<Int>) = actions.map { MotionEvent.actionToString(it) }.distinct()

        rule.waitUntil(5_000) { hidden() }
        val kept = swipe()
        val keptFocus = focused()
        picture("edge_swipe")
        Log.i(TAG, "edge swipe, bars hidden: ${kept.size} events ${names(kept)} reached the picture, focus $keptFocus")
        assertTrue("the notification shade stayed closed", keptFocus)
        // The system taking the drag shows as a CANCEL after the DOWN (or no UP); how many moves `input swipe` makes in
        // its 250 ms depends on the emulator's speed (one on API 33 in a busy run, 2026-12-01), so one is enough.
        assertTrue(
            "the whole drag reached the picture: ${names(kept)}",
            kept.firstOrNull() == MotionEvent.ACTION_DOWN && kept.lastOrNull() == MotionEvent.ACTION_UP &&
                MotionEvent.ACTION_CANCEL !in kept && MotionEvent.ACTION_MOVE in kept,
        )

        // The earlier way: the bars shown and left so, the session's keeper of hidden bars ([SessionBars.keepHidden])
        // paused, since it hides them again at once and the wait below may never see them shown (Android 12, CI run
        // 58). It is back before the shade closes: hiding the bars again after the shade is its work, checked below
        // (Android 12 left the status bar shown there until it was asked anew, CI run 59). Its look again on getting
        // the focus back stays on throughout (no change of focus while the bars are shown here).
        onMain {
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                window.decorView.setOnApplyWindowInsetsListener(null)
            } else {
                @Suppress("DEPRECATION")
                window.decorView.setOnSystemUiVisibilityChangeListener(null)
            }
            SessionBars.show(window)
        }
        rule.waitUntil(5_000) { !hidden() }
        Thread.sleep(500)
        val old = swipe()
        val shade = !focused()
        picture("edge_swipe_bars_shown")
        Log.i(TAG, "edge swipe, bars shown (the earlier way): ${old.size} events ${names(old)}, shade opened $shade")
        onMain { SessionBars.keepHidden(window) }
        if (shade) {
            shell("cmd statusbar collapse")
            val until = SystemClock.uptimeMillis() + 5_000
            while (!focused() && SystemClock.uptimeMillis() < until) Thread.sleep(100)
            if (!focused()) shell("input keyevent 4")
            rule.waitUntil(10_000) { focused() }
        } else {
            // The focus never left, so nothing brings the session's way back by itself.
            onMain { SessionBars.hide(window) }
        }
        rule.waitUntil(10_000) { hidden() }
    }

    /**
     * The files screen: the PC's places listed, then a small file of its /etc (the test's PCs run Linux) chosen and
     * downloaded to the phone, where it must arrive whole (Download/Queqiao, or the app's own folder). The permissions
     * the screen asks for with a first transfer (storage on Android 10 and older, notifications on 13+) are given
     * first: the system's dialogs would wait for a person.
     */
    private fun files() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext.packageName
        // "pm grant" through the shell (UiAutomation.grantRuntimePermission needs Android 9; the test runs on 8.1 too),
        // read to its end so it has finished.
        fun grant(permission: String) =
            instrumentation.uiAutomation.executeShellCommand("pm grant $app $permission").use { output ->
                java.io.FileInputStream(output.fileDescriptor).use { it.readBytes() }
            }
        if (android.os.Build.VERSION.SDK_INT < 30) grant(android.Manifest.permission.WRITE_EXTERNAL_STORAGE)
        if (android.os.Build.VERSION.SDK_INT >= 33) grant(android.Manifest.permission.POST_NOTIFICATIONS)
        press("tile_files")
        rule.waitUntil(20_000) { rule.exists("files_screen") && (rule.exists("files_list") || rule.exists("files_note")) }
        assertTrue("the PC's places listed", rule.exists("files_list"))
        picture("files_places")
        val engine = Engine.get(rule.activity)
        engine.listFolder("/etc")
        rule.waitUntil(20_000) { engine.listing.value?.path == "/etc" }
        // The list drawn again with it (the listing comes on the core's thread; on Android 10 the list was looked for a
        // moment before it was back on the screen once).
        rule.waitUntil(10_000) { rule.exists("files_list") }
        val entries = engine.listing.value!!.entries
        val small = listOf("hostname", "os-release", "hosts", "passwd")
            .firstNotNullOfOrNull { name -> entries.firstOrNull { it.isFile && it.label == name } }
            ?: entries.first { it.isFile && it.size in 1..100_000 }
        // Once the list is drawn with the listing (it comes on the core's thread): a scroll while Compose still lays
        // it out on the UI thread failed with "Detected multithreaded access to SnapshotStateObserver" (CI, Android 10,
        // 2026-12-02).
        rule.waitForIdle()
        rule.onNodeWithTag("files_list").performScrollToNode(hasTestTag("file_pick:${small.label}"))
        press("file_pick:${small.label}")
        rule.waitUntil(5_000) { rule.exists("files_download") }
        press("files_download")
        rule.waitUntil(60_000) { engine.transfers.value.any { it.name == small.label && it.finished } }
        val job = engine.transfers.value.first { it.name == small.label }
        picture("files_transfers")
        assertTrue("the download is done: ${job.state} ${job.reason}", job.state == "done")
        val arrived = File(job.arrived ?: "")
        assertTrue("$arrived arrived whole (${arrived.length()} of ${small.size} bytes)", arrived.isFile && arrived.length() == small.size)
        Log.i(TAG, "files: ${small.path} fetched to $arrived (${arrived.length()} bytes)")
        arrived.delete()
        press("files_close")
        rule.waitUntil(5_000) { !rule.exists("files_screen") }
    }

    private fun findSession(): SessionView? {
        fun search(view: android.view.View): SessionView? {
            if (view is SessionView) return view
            if (view is android.view.ViewGroup) {
                for (i in 0 until view.childCount) search(view.getChildAt(i))?.let { return it }
            }
            return null
        }
        return search(rule.activity.window.decorView)
    }

    companion object {
        private const val TAG = "SessionTest"

        /** The log tag the e2e script watches to set the emulator's accelerometer ("TURN landscape", "TURN portrait"). */
        private const val SENSOR_TAG = "QQSensor"
        private const val STUCK_MS = 90_000L

        /**
         * Where the gestures land on the PC's screen (fractions of it): tap, two-finger tap (the first finger), long
         * press, drag from, drag to, the tap in the zoomed picture, the mouse's left click, its right click, the hold
         * in the zoomed picture, the zoomed drag from, to (near the middle: four times zoomed, about the middle quarter
         * of the picture is in view). Clear of the test PC's clock window (its upper left).
         */
        val GESTURE_POINTS = listOf(
            PointF(0.60f, 0.30f), PointF(0.70f, 0.50f), PointF(0.75f, 0.40f), PointF(0.55f, 0.70f),
            PointF(0.85f, 0.75f), PointF(0.55f, 0.45f), PointF(0.45f, 0.60f), PointF(0.65f, 0.65f),
            PointF(0.45f, 0.55f), PointF(0.42f, 0.42f), PointF(0.58f, 0.58f),
        )
    }
}
