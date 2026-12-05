package com.queqiao.app

import android.widget.Toast
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.findRootCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.max
import kotlin.math.roundToInt

/** The keyboard panel's pages: the phone's own keyboard (an input method), the shortcuts, the PC's keyboard. */
enum class KeyboardTab { Input, Shortcuts, Pc }

/**
 * A key of the panel's PC keyboard: its set 1 scancode ([Keys.extended] says whether it is an E0 one; below 0: an
 * empty place), what it shows ([upper]: the character Shift makes, drawn above), its width in keys, and whether a
 * finger held on it repeats it, as a PC's keyboard does.
 */
data class PcKey(
    val label: String,
    val code: Int,
    val upper: String = "",
    val wide: Float = 1f,
    val repeats: Boolean = true,
)

/** The PC keyboard's keys: the modifiers beside its two pages, the typing keys and the function keys. */
object PcKeyboardLayout {
    val MODIFIERS = listOf(
        PcKey("Ctrl", Keys.CTRL), PcKey("Shift", Keys.SHIFT), PcKey("Alt", Keys.ALT), PcKey("Win", Keys.WIN),
    )

    private fun row(labels: String, uppers: String, codes: IntRange) =
        labels.indices.map { PcKey(labels[it].toString(), codes.first + it, uppers.getOrNull(it)?.toString() ?: "") }

    /** The first page: punctuation, digits and letters (the US layout's keys; the PC's layout says what they type). */
    val TYPING: List<List<PcKey>> = listOf(
        listOf(
            PcKey("-", 0x0C, "_"), PcKey("=", 0x0D, "+"), PcKey("[", 0x1A, "{"), PcKey("]", 0x1B, "}"),
            PcKey("\\", 0x2B, "|"), PcKey(";", 0x27, ":"), PcKey("'", 0x28, "\""), PcKey(",", 0x33, "<"),
            PcKey(".", 0x34, ">"), PcKey("/", 0x35, "?"),
        ),
        row("1234567890", "!@#$%^&*()", 0x02..0x0B),
        row("QWERTYUIOP", "", 0x10..0x19),
        row("ASDFGHJKL", "", 0x1E..0x26) + PcKey("⌫", Keys.BACKSPACE),
        row("ZXCVBNM", "", 0x2C..0x32) + PcKey("Space", Keys.SPACE, wide = 1.5f) +
            PcKey("Enter", Keys.ENTER, wide = 1.5f),
    )

    /** The second page: Esc and the function keys, the editing and moving keys, the arrows. */
    val FUNCTIONS: List<List<PcKey>> = listOf(
        listOf(
            PcKey("Esc", Keys.ESC), PcKey("Tab", Keys.TAB), PcKey("`", 0x29, "~"),
            PcKey("PrtSc", Keys.PRINT_SCREEN, repeats = false), PcKey("ScrLk", Keys.SCROLL_LOCK, repeats = false),
            PcKey("Menu", Keys.MENU, repeats = false),
        ),
        listOf(
            PcKey("F1", Keys.F[0]), PcKey("F2", Keys.F[1]), PcKey("F3", Keys.F[2]), PcKey("Ins", Keys.INSERT),
            PcKey("Home", Keys.HOME), PcKey("PgUp", Keys.PAGE_UP),
        ),
        listOf(
            PcKey("F4", Keys.F[3]), PcKey("F5", Keys.F[4]), PcKey("F6", Keys.F[5]), PcKey("Del", Keys.DELETE),
            PcKey("End", Keys.END), PcKey("PgDn", Keys.PAGE_DOWN),
        ),
        listOf(
            PcKey("F7", Keys.F[6]), PcKey("F8", Keys.F[7]), PcKey("F9", Keys.F[8]),
            PcKey("Caps", Keys.CAPS_LOCK, repeats = false), PcKey("↑", Keys.UP), PcKey("", -1),
        ),
        listOf(
            PcKey("F10", Keys.F[9]), PcKey("F11", Keys.F[10]), PcKey("F12", Keys.F[11]), PcKey("←", Keys.LEFT),
            PcKey("↓", Keys.DOWN), PcKey("→", Keys.RIGHT),
        ),
    )

    val PAGES = listOf(TYPING, FUNCTIONS)
}

/**
 * What the PC keyboard's fingers do on the PC ([send]: a key down or up). A key goes as a PC's key does: tapped, down
 * and up; held, down and again while it repeats, up when let go. Ctrl, Shift, Alt and Win are keys a finger holds
 * (one thumb on Ctrl, the other taps C), or with [combine] on, tapped once to stay down for the next key and let go
 * after it (tapped again before: forgotten). Nothing stays down on the PC once the panel is closed ([releaseAll]).
 */
class PcKeyPresses(private val send: (code: Int, down: Boolean) -> Unit) {
    /** Combination keys: a tapped modifier waits for the next key ([latched]). */
    var combine by mutableStateOf(false)
        private set
    /** The modifiers tapped while combining, in the order tapped, waiting for a key. */
    var latched by mutableStateOf(emptyList<Int>())
        private set
    /** The modifiers a finger holds down now. */
    var holding by mutableStateOf(emptySet<Int>())
        private set
    private val keysDown = mutableListOf<Int>()
    /** The latched modifiers sent down for the keys down now. */
    private var sentLatched = emptyList<Int>()

    fun combining(on: Boolean) {
        combine = on
        if (!on) latched = emptyList()
    }

    /** A modifier shown as down (held by a finger, or waiting for the next key). */
    fun isDown(code: Int): Boolean = code in holding || code in latched

    fun modifierDown(code: Int) {
        if (combine) {
            latched = if (code in latched) latched - code else latched + code
            return
        }
        if (code in holding) return
        holding = holding + code
        send(code, true)
    }

    fun modifierUp(code: Int) {
        if (code !in holding) return
        holding = holding - code
        send(code, false)
    }

    /** A key tapped: down and up, the latched modifiers around it. */
    fun tap(code: Int) {
        keyDown(code)
        keyUp(code)
    }

    /** A key going down (again for each repeat while held), the latched modifiers before it. */
    fun keyDown(code: Int) {
        if (sentLatched.isEmpty() && latched.isNotEmpty()) {
            sentLatched = latched
            for (m in sentLatched) send(m, true)
        }
        if (code !in keysDown) keysDown.add(code)
        send(code, true)
    }

    /** A key let go; once no key is down, the latched modifiers too (they were for that key). */
    fun keyUp(code: Int) {
        if (!keysDown.remove(code)) return
        send(code, false)
        if (keysDown.isEmpty() && sentLatched.isNotEmpty()) {
            for (m in sentLatched.reversed()) send(m, false)
            sentLatched = emptyList()
            latched = emptyList()
        }
    }

    /** Every key this keyboard has down on the PC let go, and the latched modifiers forgotten. */
    fun releaseAll() {
        for (code in keysDown.reversed().toList()) keyUp(code)
        for (code in holding) send(code, false)
        holding = emptySet()
        latched = emptyList()
    }
}

/** A shortcut of the Shortcuts page: its keys as shown, what it does, and how it is sent. */
class Shortcut(val keys: String, @StringRes val name: Int, val send: (SessionActions) -> Unit)

/**
 * The shortcuts, by use: editing, then Windows' own. Win+L is the lock command (Windows locks for no sent Win+L);
 * Ctrl+Alt+Del the one the PC's service answers.
 */
val SHORTCUTS = listOf(
    Shortcut("Ctrl+C", R.string.sc_copy) { it.keys(Keys.CTRL, 0x2E) },
    Shortcut("Ctrl+V", R.string.sc_paste) { it.keys(Keys.CTRL, 0x2F) },
    Shortcut("Ctrl+X", R.string.sc_cut) { it.keys(Keys.CTRL, 0x2D) },
    Shortcut("Ctrl+A", R.string.sc_select_all) { it.keys(Keys.CTRL, 0x1E) },
    Shortcut("Ctrl+Z", R.string.sc_undo) { it.keys(Keys.CTRL, 0x2C) },
    Shortcut("Ctrl+Y", R.string.sc_redo) { it.keys(Keys.CTRL, 0x15) },
    Shortcut("Ctrl+S", R.string.sc_save) { it.keys(Keys.CTRL, 0x1F) },
    Shortcut("Ctrl+F", R.string.sc_find) { it.keys(Keys.CTRL, 0x21) },
    Shortcut("Caps Lock", R.string.sc_caps) { it.keys(Keys.CAPS_LOCK) },
    Shortcut("Win", R.string.sc_start) { it.keys(Keys.WIN) },
    Shortcut("Win+D", R.string.sc_desktop) { it.keys(Keys.WIN, 0x20) },
    Shortcut("Win+E", R.string.sc_explorer) { it.keys(Keys.WIN, 0x12) },
    Shortcut("Alt+Tab", R.string.sc_switch_apps) { it.keys(Keys.ALT, Keys.TAB) },
    Shortcut("Win+Tab", R.string.sc_task_view) { it.keys(Keys.WIN, Keys.TAB) },
    Shortcut("Alt+F4", R.string.sc_close_window) { it.keys(Keys.ALT, Keys.F[3]) },
    Shortcut("Ctrl+Shift+Esc", R.string.sc_task_manager) { it.keys(Keys.CTRL, Keys.SHIFT, Keys.ESC) },
    Shortcut("Ctrl+Alt+Del", R.string.sc_security) { it.ctrlAltDel() },
    Shortcut("Win+L", R.string.sc_lock) { if (!it.viewOnly) it.lock() },
)

/** The shortcuts as tiles, [columns] a row: the keys, and below them what they do. */
@Composable
fun ShortcutGrid(columns: Int, tileHeight: Dp, actions: SessionActions, modifier: Modifier = Modifier) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SHORTCUTS.chunked(columns).forEach { row ->
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                row.forEach { shortcut ->
                    Column(
                        Modifier
                            .weight(1f)
                            .height(tileHeight)
                            .clip(RoundedCornerShape(10.dp))
                            .background(Q.NightChip)
                            .clickable { shortcut.send(actions) }
                            .testTag("shortcut_${shortcut.keys}"),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center,
                    ) {
                        Text(shortcut.keys, color = Q.NightText, fontSize = 14.sp, maxLines = 1)
                        Text(stringResource(shortcut.name), color = Q.NightMuted, fontSize = 12.sp, maxLines = 1)
                    }
                }
                repeat(columns - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

/** How long a finger rests on a key before it goes down as held, then before it repeats, then between repeats. */
private const val HOLD_MS = 350L
private const val REPEAT_DELAY_MS = 350L
private const val REPEAT_EVERY_MS = 45L

/**
 * The keyboard panel (the rail's keyboard button): at the screen's bottom (above the portrait rail, beside the
 * landscape one), three pages under their tabs: the phone's own keyboard (the tabs sit on it), the shortcuts, and the
 * PC's keyboard on two pages a swipe apart (typing keys; Esc, function, editing and arrow keys) with Ctrl, Shift, Alt
 * and Win beside both. [onCovered]: how much of the screen's bottom it covers now (pixels), for the picture to move
 * above it; 0 once it is gone.
 */
@Composable
fun KeyboardPanel(
    landscape: Boolean,
    railShown: Boolean,
    choices: SessionChoices,
    actions: SessionActions,
    onCovered: (Int) -> Unit,
) {
    val context = LocalContext.current
    val density = LocalDensity.current
    val direction = LocalLayoutDirection.current
    val presses = remember {
        PcKeyPresses { code, down -> actions.pcKey(code, down) }.also { it.combining(choices.combineKeys) }
    }
    val tab = choices.keyboardTab
    DisposableEffect(Unit) {
        onDispose {
            presses.releaseAll()
            onCovered(0)
        }
    }
    // The phone's keyboard put away by the person (its own key, Back) while it is the page shown: the panel goes too.
    val imeBottom = WindowInsets.ime.getBottom(density)
    var imeSeen by remember { mutableStateOf(false) }
    LaunchedEffect(imeBottom > 0, tab) {
        when {
            tab != KeyboardTab.Input -> imeSeen = false
            imeBottom > 0 -> imeSeen = true
            imeSeen -> actions.keyboard(false)
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val navigation = with(density) { WindowInsets.navigationBars.getBottom(density).toDp() }
        val below = if (railShown && !landscape) navigation + BAR else navigation
        val bottom = if (tab == KeyboardTab.Input) maxOf(below, with(density) { imeBottom.toDp() }) else below
        val safe = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)
        val start = with(density) { safe.getLeft(density, direction).toDp() }
        val rail = if (railShown && landscape) RAIL else 0.dp
        val end = with(density) { safe.getRight(density, direction).toDp() } + rail
        val tabsHigh = if (landscape) 40.dp else 46.dp
        // As high as the phone's own keyboard about: half the screen in landscape, less in portrait.
        val keysHigh = if (landscape) {
            (maxHeight * 0.52f - tabsHigh).coerceIn(150.dp, 230.dp)
        } else {
            (maxHeight * 0.4f).coerceIn(230.dp, 320.dp)
        }
        Column(
            Modifier
                .align(Alignment.BottomStart)
                .padding(start = start, end = end, bottom = bottom)
                .fillMaxWidth()
                .background(Q.Night)
                .onGloballyPositioned {
                    val root = it.findRootCoordinates().size.height
                    onCovered(max(0, (root - it.positionInRoot().y).roundToInt()))
                }
                .testTag("keyboard_panel"),
        ) {
            KeyboardTabs(tab, tabsHigh, onTab = {
                presses.releaseAll()
                actions.keyboardTab(it)
            }) { actions.keyboard(false) }
            when (tab) {
                KeyboardTab.Input -> Unit
                KeyboardTab.Shortcuts -> ShortcutGrid(
                    if (landscape) 6 else 3, if (landscape) 50.dp else 58.dp, actions,
                    Modifier
                        .height(keysHigh)
                        .verticalScroll(rememberScrollState())
                        .padding(8.dp)
                        .testTag("keyboard_shortcuts"),
                )
                KeyboardTab.Pc -> PcKeyboard(landscape, keysHigh, presses) { on ->
                    choices.combineKeys(on)
                    presses.combining(on)
                    if (on) Toast.makeText(context, R.string.combine_keys_toast, Toast.LENGTH_SHORT).show()
                }
            }
        }
    }
}

@Composable
private fun KeyboardTabs(tab: KeyboardTab, high: Dp, onTab: (KeyboardTab) -> Unit, onClose: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().height(high).padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        listOf(
            KeyboardTab.Input to R.string.keyboard_tab_input,
            KeyboardTab.Shortcuts to R.string.keyboard_tab_shortcuts,
            KeyboardTab.Pc to R.string.keyboard_tab_pc,
        ).forEach { (each, name) ->
            val chosen = each == tab
            Column(
                Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .clickable { if (!chosen) onTab(each) }
                    .testTag("keyboard_tab_${each.name.lowercase()}"),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Text(
                    stringResource(name), color = if (chosen) Q.Gold else Q.NightText, fontSize = 15.sp,
                    fontWeight = if (chosen) FontWeight.Bold else FontWeight.Normal, maxLines = 1,
                )
                Spacer(Modifier.height(4.dp))
                Box(Modifier.width(28.dp).height(2.dp).background(if (chosen) Q.Gold else Q.Night))
            }
        }
        Box(
            Modifier
                .size(36.dp)
                .clip(CircleShape)
                .clickable(onClick = onClose)
                .testTag("keyboard_close"),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                QIcons.Close, stringResource(R.string.keyboard_close), tint = Q.NightText,
                modifier = Modifier.size(20.dp),
            )
        }
    }
}

/**
 * The PC's keyboard: its two pages a swipe apart, the combination switch and Ctrl, Shift, Alt and Win on top of them
 * in portrait, in a column beside them in landscape (a row less in the height a landscape screen has least of).
 */
@Composable
private fun PcKeyboard(landscape: Boolean, high: Dp, presses: PcKeyPresses, onCombine: (Boolean) -> Unit) {
    val pager = rememberPagerState { PcKeyboardLayout.PAGES.size }
    val gap = if (landscape) 4.dp else 5.dp
    val font = if (landscape) 14.sp else 16.sp
    val combine: @Composable (Modifier) -> Unit = { m -> CombineSwitch(presses.combine, m, onCombine) }
    val modifierKey: @Composable (PcKey, Modifier) -> Unit = { key, m -> ModifierKey(key, presses, font, m) }
    val pages: @Composable (Modifier) -> Unit = { m ->
        Column(m, verticalArrangement = Arrangement.spacedBy(gap)) {
            HorizontalPager(
                pager, Modifier.weight(1f).fillMaxWidth().testTag("pc_pager"), pageSpacing = 12.dp,
            ) { page ->
                Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(gap)) {
                    PcKeyboardLayout.PAGES[page].forEach { keys ->
                        Row(Modifier.weight(1f).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(gap)) {
                            keys.forEach { key ->
                                KeyCap(key, presses, font, Modifier.weight(key.wide).fillMaxHeight())
                            }
                        }
                    }
                }
            }
            PageDots(pager.currentPage, PcKeyboardLayout.PAGES.size)
        }
    }
    if (landscape) {
        Row(Modifier.fillMaxWidth().height(high).padding(6.dp), horizontalArrangement = Arrangement.spacedBy(gap)) {
            Column(Modifier.width(92.dp).fillMaxHeight(), verticalArrangement = Arrangement.spacedBy(gap)) {
                // Five places beside the five rows: the switch and the four modifiers, the dots' height below them.
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(gap)) {
                    combine(Modifier.weight(1f).fillMaxWidth())
                    PcKeyboardLayout.MODIFIERS.forEach { modifierKey(it, Modifier.weight(1f).fillMaxWidth()) }
                }
                Spacer(Modifier.height(DOTS_HIGH))
            }
            pages(Modifier.weight(1f).fillMaxHeight())
        }
    } else {
        Column(Modifier.fillMaxWidth().height(high).padding(6.dp), verticalArrangement = Arrangement.spacedBy(gap)) {
            Row(Modifier.weight(1f).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(gap)) {
                combine(Modifier.weight(1.6f).fillMaxHeight())
                PcKeyboardLayout.MODIFIERS.forEach { modifierKey(it, Modifier.weight(1f).fillMaxHeight()) }
            }
            pages(Modifier.weight(5f).fillMaxWidth())
        }
    }
}

private val DOTS_HIGH = 6.dp

@Composable
private fun PageDots(current: Int, count: Int) {
    Row(Modifier.fillMaxWidth().height(DOTS_HIGH), horizontalArrangement = Arrangement.Center) {
        repeat(count) { i ->
            Box(
                Modifier
                    .padding(horizontal = 3.dp)
                    .size(if (i == current) 16.dp else 6.dp, DOTS_HIGH)
                    .clip(CircleShape)
                    .background(if (i == current) Q.Gold else Q.NightMuted),
            )
        }
    }
}

@Composable
private fun CombineSwitch(on: Boolean, modifier: Modifier, onChange: (Boolean) -> Unit) {
    Row(
        modifier
            .clip(RoundedCornerShape(7.dp))
            .clickable { onChange(!on) }
            .testTag("pc_combine"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        Box(
            Modifier
                .size(16.dp)
                .clip(RoundedCornerShape(4.dp))
                .background(if (on) Q.Gold else Q.Night)
                .border(1.5.dp, if (on) Q.Gold else Q.NightMuted, RoundedCornerShape(4.dp)),
            contentAlignment = Alignment.Center,
        ) {
            if (on) Icon(QIcons.Check, null, tint = Q.Night, modifier = Modifier.size(12.dp))
        }
        Spacer(Modifier.width(6.dp))
        Text(
            stringResource(R.string.combine_keys), color = if (on) Q.Gold else Q.NightText, fontSize = 13.sp,
            maxLines = 1,
        )
    }
}

/** Ctrl, Shift, Alt or Win: down while a finger holds it, or (combining) tapped to wait for the next key. */
@Composable
private fun ModifierKey(key: PcKey, presses: PcKeyPresses, font: TextUnit, modifier: Modifier) {
    val down = presses.isDown(key.code)
    Box(
        modifier
            .clip(RoundedCornerShape(7.dp))
            .background(if (down) Q.Gold else Q.NightChip)
            .pointerInput(key.code) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    presses.modifierDown(key.code)
                    waitForUpOrCancellation()
                    presses.modifierUp(key.code)
                }
            }
            .semantics {
                role = Role.Button
                onClick {
                    presses.modifierDown(key.code)
                    presses.modifierUp(key.code)
                    true
                }
            }
            .testTag("pc_mod_${key.label}"),
        contentAlignment = Alignment.Center,
    ) {
        Text(key.label, color = if (down) Q.Night else Q.NightText, fontSize = font, maxLines = 1)
    }
}

/**
 * A key: tapped, it goes down and up when the finger lifts; a finger resting on it HOLD_MS puts it down, then it
 * repeats until the finger lifts. A finger that moves off before that is a swipe to the other page: nothing is sent.
 */
@Composable
private fun KeyCap(key: PcKey, presses: PcKeyPresses, font: TextUnit, modifier: Modifier) {
    if (key.code < 0) {
        Spacer(modifier)
        return
    }
    var pressed by remember { mutableStateOf(false) }
    val slop = LocalViewConfiguration.current.touchSlop
    Box(
        modifier
            .clip(RoundedCornerShape(7.dp))
            .background(if (pressed) Q.NightSelected else Q.NightChip)
            .pointerInput(key) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    pressed = true
                    var held = false
                    var lifted = false
                    var wait = HOLD_MS
                    while (true) {
                        val event = withTimeoutOrNull(wait) { awaitPointerEvent() }
                        if (event == null) {
                            // Still resting on it: down now, then again as it repeats.
                            presses.keyDown(key.code)
                            wait = when {
                                !key.repeats -> Long.MAX_VALUE
                                held -> REPEAT_EVERY_MS
                                else -> REPEAT_DELAY_MS
                            }
                            held = true
                            continue
                        }
                        val change = event.changes.firstOrNull { it.id == down.id } ?: break
                        if (!change.pressed) {
                            lifted = true
                            break
                        }
                        if (!held && (change.position - down.position).getDistance() > slop) break
                    }
                    pressed = false
                    if (held) presses.keyUp(key.code) else if (lifted) presses.tap(key.code)
                }
            }
            .semantics {
                role = Role.Button
                onClick {
                    presses.tap(key.code)
                    true
                }
            }
            .testTag("pc_key_${key.label}"),
        contentAlignment = Alignment.Center,
    ) {
        if (key.upper.isEmpty()) {
            Text(key.label, color = Q.NightText, fontSize = font, maxLines = 1, textAlign = TextAlign.Center)
        } else {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(key.upper, color = Q.NightMuted, fontSize = font * 0.7f, maxLines = 1, lineHeight = font * 0.8f)
                Text(key.label, color = Q.NightText, fontSize = font, maxLines = 1, lineHeight = font * 1.05f)
            }
        }
    }
}
