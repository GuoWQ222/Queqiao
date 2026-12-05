package com.queqiao.app

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import kotlin.math.roundToInt

/** The wheel's drag for one notch (120, as Windows counts a notch). */
private val WHEEL_NOTCH = 24.dp

/** A drag on the wheel shorter than this is a tap: one notch up or down. */
private val WHEEL_TAP = 8.dp

/** The buttons' grey, see-through over the picture, and pressed. */
private val BUTTON = Color(0x99808080)
private val BUTTON_PRESSED = Color(0xCCA0A0A0)

/**
 * The on-screen buttons' sizes (the user, 2026-12-05: smaller, so that they are not pressed by mistake and leave more
 * of the picture to tap; about a remote-desktop app's own, a button an eighth of a landscape phone's height): the round
 * buttons at Android's smallest touch target, the wheel a narrow strip a little over a quarter of that height.
 */
private val KEY = 48.dp
private val WHEEL = DpSize(32.dp, 112.dp)
private val WHEEL_THUMB = DpSize(24.dp, 40.dp)

/** Which part of a drawn mouse is marked: its left or right button, its wheel, or none. */
enum class MousePart { Left, Right, Middle, None }

/**
 * The mouse's buttons and wheel on the screen in mouse pointer mode ("Show mouse buttons"): a round left and right
 * button side by side at the bottom, and at the right edge a round middle button beside a wheel strip (drag it up or
 * down as a wheel is rolled; a tap on its upper or lower half is one notch). A button stays down while it is held, so
 * a finger on the picture drags meanwhile. Each group moves by its grip.
 */
@Composable
fun BoxScope.MouseButtons(engine: Engine, viewOnly: Boolean, landscape: Boolean) {
    val send by rememberUpdatedState(!viewOnly)
    var pair by remember { mutableStateOf(Offset.Zero) }
    var side by remember { mutableStateOf(Offset.Zero) }
    // Left and right, at the bottom (above the rail in portrait, which sits at the bottom middle).
    Row(
        Modifier
            .align(Alignment.BottomCenter)
            .navigationBarsPadding()
            .padding(bottom = if (landscape) 16.dp else 96.dp)
            .offset { IntOffset(pair.x.roundToInt(), pair.y.roundToInt()) }
            .testTag("mouse_buttons"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RoundMouseKey(MousePart.Left, stringResource(R.string.mouse_left), "mouse_left", KEY) { down ->
            if (send) engine.button("left", down)
        }
        Grip(Modifier.size(28.dp)) { pair += it }
        RoundMouseKey(MousePart.Right, stringResource(R.string.mouse_right), "mouse_right", KEY) { down ->
            if (send) engine.button("right", down)
        }
    }
    // Middle and the wheel, at the right edge (left of the rail in landscape).
    Column(
        Modifier
            .align(Alignment.CenterEnd)
            .navigationBarsPadding()
            .padding(end = if (landscape) 96.dp else 12.dp)
            .offset { IntOffset(side.x.roundToInt(), side.y.roundToInt()) },
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Grip(Modifier.size(KEY, 24.dp)) { side += it }
        Row(verticalAlignment = Alignment.CenterVertically) {
            RoundMouseKey(MousePart.Middle, stringResource(R.string.mouse_middle), "mouse_middle", KEY) { down ->
                if (send) engine.button("middle", down)
            }
            Spacer(Modifier.width(8.dp))
            WheelStrip(stringResource(R.string.mouse_wheel), WHEEL.height, WHEEL.width, WHEEL_THUMB) { delta ->
                if (send) engine.wheel(delta)
            }
        }
    }
}

/** Where a group of buttons is moved from ([modifier] gives its size): dots on nothing, so the buttons only press. */
@Composable
private fun Grip(modifier: Modifier, onDrag: (Offset) -> Unit) {
    val drag by rememberUpdatedState(onDrag)
    Box(
        modifier
            .pointerInput(Unit) {
                detectDragGestures { change, amount ->
                    change.consume()
                    drag(amount)
                }
            },
        contentAlignment = Alignment.Center,
    ) { Text("⋮⋮", color = Color.White.copy(alpha = 0.7f), fontSize = 12.sp) }
}

/** A round mouse button: down while the finger is on it, up when it lifts (or leaves it). */
@Composable
fun RoundMouseKey(part: MousePart, label: String, tag: String, size: Dp = 64.dp, onPress: (Boolean) -> Unit) {
    var pressed by remember { mutableStateOf(false) }
    val press by rememberUpdatedState(onPress)
    Box(
        Modifier
            .size(size)
            .clip(CircleShape)
            .background(if (pressed) BUTTON_PRESSED else BUTTON)
            .semantics { contentDescription = label }
            .pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false).consume()
                    pressed = true
                    press(true)
                    waitForUpOrCancellation()?.consume()
                    pressed = false
                    press(false)
                }
            }
            .testTag(tag),
        contentAlignment = Alignment.Center,
    ) { MouseGlyph(part, Modifier.size(size * 0.5f)) }
}

/** A mouse seen from above, the [part] pressed marked. */
@Composable
fun MouseGlyph(part: MousePart, modifier: Modifier) {
    Canvas(modifier) {
        val w = size.width * 0.62f
        val h = size.height * 0.9f
        val left = (size.width - w) / 2
        val top = (size.height - h) / 2
        val r = CornerRadius(w / 2, w / 2)
        val stroke = Stroke(width = size.width * 0.07f)
        val split = top + h * 0.42f
        val mid = left + w / 2
        // The marked button: the left or right half of the top, or the wheel.
        when (part) {
            MousePart.Left, MousePart.Right -> {
                val half = Path().apply {
                    val x0 = if (part == MousePart.Left) left else mid
                    addRoundRect(
                        androidx.compose.ui.geometry.RoundRect(
                            x0, top, x0 + w / 2, split,
                            topLeftCornerRadius = if (part == MousePart.Left) r else CornerRadius.Zero,
                            topRightCornerRadius = if (part == MousePart.Right) r else CornerRadius.Zero,
                        ),
                    )
                }
                drawPath(half, Q.Gold)
            }
            MousePart.Middle -> drawRoundRect(
                Q.Gold, Offset(mid - w * 0.09f, top + h * 0.1f), Size(w * 0.18f, h * 0.26f), CornerRadius(w * 0.09f),
            )
            MousePart.None -> {}
        }
        drawRoundRect(Color.White, Offset(left, top), Size(w, h), r, style = stroke)
        drawLine(Color.White, Offset(left, split), Offset(left + w, split), stroke.width)
        if (part != MousePart.Middle) drawLine(Color.White, Offset(mid, top), Offset(mid, split), stroke.width)
    }
}

/**
 * The wheel: a strip with a thumb that follows the finger. A drag scrolls (up rolls it away from the person: the page
 * goes up; 120 per [WHEEL_NOTCH]); a tap on the upper or lower half is one notch that way. [width] and [thumbSize]: the
 * strip's width and its thumb's size (the virtual mouse's panel keeps the larger ones).
 */
@Composable
fun WheelStrip(
    label: String,
    height: Dp = 200.dp,
    width: Dp = 48.dp,
    thumbSize: DpSize = DpSize(40.dp, 72.dp),
    onWheel: (Int) -> Unit,
) {
    val wheel by rememberUpdatedState(onWheel)
    var thumb by remember { mutableFloatStateOf(0f) }
    Box(
        Modifier
            .size(width, height)
            .clip(RoundedCornerShape(width * 0.3f))
            .background(BUTTON)
            .semantics { contentDescription = label }
            .pointerInput(Unit) {
                val notch = WHEEL_NOTCH.toPx()
                val tap = WHEEL_TAP.toPx()
                val travel = (size.height - thumbSize.height.toPx()) / 2
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    down.consume()
                    var rest = 0f
                    var moved = 0f
                    while (true) {
                        val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                        if (!change.pressed) break
                        val dy = change.positionChange().y
                        change.consume()
                        moved += abs(dy)
                        thumb = (thumb + dy).coerceIn(-travel, travel)
                        rest += -dy / notch * 120f
                        val delta = rest.toInt()
                        if (delta != 0) {
                            wheel(delta)
                            rest -= delta
                        }
                    }
                    if (moved < tap) wheel(if (down.position.y < size.height / 2) 120 else -120)
                    thumb = 0f
                }
            }
            .testTag("mouse_wheel"),
        contentAlignment = Alignment.Center,
    ) {
        Column(
            Modifier
                .offset { IntOffset(0, thumb.roundToInt()) }
                .size(thumbSize)
                .clip(RoundedCornerShape(thumbSize.width * 0.3f))
                .background(Q.Night.copy(alpha = 0.55f))
                .border(
                    if (thumbSize.width < 32.dp) 1.5.dp else 2.dp,
                    Color.White.copy(alpha = 0.85f),
                    RoundedCornerShape(thumbSize.width * 0.3f),
                ),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.SpaceEvenly,
        ) {
            // The arrows and the dot in proportion to the thumb (13 sp and 8 dp in a 72 dp one), legible at 8 sp.
            val arrow = (thumbSize.height.value * 13f / 72f).coerceAtLeast(8f).sp
            Text("▲", color = Q.Gold, fontSize = arrow, lineHeight = arrow)
            Box(Modifier.size(thumbSize.height * (8f / 72f)).clip(CircleShape).background(Q.Gold))
            Text("▼", color = Q.Gold, fontSize = arrow, lineHeight = arrow)
        }
    }
}

/** The fill used by the virtual mouse's pad and panel. */
internal val PAD = Color(0x80202640)
