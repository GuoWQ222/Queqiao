package com.queqiao.app

import android.app.UiAutomation
import android.graphics.Bitmap
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.SemanticsNodeInteractionsProvider
import androidx.compose.ui.test.assertTextEquals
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
import androidx.compose.ui.test.swipeUp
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
    @get:Rule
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

    private fun session() {
        val device = arg("device")
        // A saved login from an earlier run: log out first.
        // The gesture guide of a first session never covers what the test checks.
        rule.activity.getSharedPreferences("session", android.content.Context.MODE_PRIVATE).edit()
            .putBoolean(SessionChoices.GUIDE_SEEN, true).commit()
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
        rule.waitUntil(60_000) { VideoDecoder.shownTotal - before >= 30 && Renderer.drawnTotal - drawnBefore >= 30 }
        picture("session")
        turn(UiAutomation.ROTATION_FREEZE_90, "landscape")
        turn(UiAutomation.ROTATION_FREEZE_0, "portrait")

        // Touch mode: a tap clicks where it lands, two fingers scroll; then typing through the keyboard path.
        rule.onNodeWithTag("picture").performTouchInput { click(center) }
        rule.onNodeWithTag("picture").performTouchInput { swipeUp() }
        rule.activity.runOnUiThread {
            val view = findSession()
            view?.type("queqiao 鹊桥\n")
        }
        Thread.sleep(2000)
        // The control center from the rail: its tiles, the input mode, its pages.
        press("rail_controls")
        rule.waitUntil(5_000) { rule.exists("tile_disconnect") }
        picture("controls")
        // In portrait the control center covers at most 60% of the screen's height, the picture showing above it.
        val toolsHigh = rule.onNodeWithTag("tools").fetchSemanticsNode().boundsInRoot.height
        val screenHigh = rule.onRoot().fetchSemanticsNode().boundsInRoot.height
        assertTrue("the tools $toolsHigh px high of $screenHigh", toolsHigh <= screenHigh * (TOOLS_MAX_SHARE + 0.01f))
        press("page_display")
        rule.waitUntil(5_000) { rule.exists("quality_sharp") }
        picture("controls_display")
        // Super Screen: asked first, then the PC answers. A PC without it (the test's Linux agent on X11) says why
        // in a note; one with it shows the virtual screen's size, and it is turned off again.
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
        // The network status opens from More, and goes back there.
        press("page_more")
        rule.waitUntil(5_000) { rule.exists("page_network") }
        press("page_network")
        rule.waitUntil(5_000) { rule.exists("net_path") }
        picture("controls_network")
        press("tools_back")
        rule.waitUntil(5_000) { rule.exists("clipboard_row") }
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
        press("tile_rotate")
        Thread.sleep(1000)
        assertTrue("upright again", !landscape())
        files()
        press("rail_controls")
        rule.waitUntil(5_000) { rule.exists("tile_disconnect") }
        press("tile_disconnect")
        // Back on the device list. The test's agent takes one session (--sessions 1) and quits: its card then shows it
        // offline (Wake up), not Connect.
        rule.waitUntil(20_000) { rule.exists("menu") && !rule.exists("rail_controls") }
        picture("after")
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
        val entries = engine.listing.value!!.entries
        val small = listOf("hostname", "os-release", "hosts", "passwd")
            .firstNotNullOfOrNull { name -> entries.firstOrNull { it.isFile && it.label == name } }
            ?: entries.first { it.isFile && it.size in 1..100_000 }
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
        private const val STUCK_MS = 90_000L
    }
}
