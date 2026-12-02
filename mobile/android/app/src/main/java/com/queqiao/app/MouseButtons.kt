package com.queqiao.app

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import kotlin.math.roundToInt

/** The wheel's drag for one notch (120, as Windows counts a notch). */
private val WHEEL_NOTCH = 24.dp

/** A drag on the wheel shorter than this is a tap: the middle button. */
private val WHEEL_TAP = 8.dp

/**
 * The mouse's buttons and wheel on the screen, in mouse mode (the user, 2026-12-02: "Add dedicated on-screen controls
 * for left-click, right-click, and the mouse wheel"): a small bar over the picture with the left button, the
 * wheel (drag it up or down to scroll, as a wheel is rolled; tap it for the middle button) and the right button. A
 * button stays down while it is held, so a finger on the picture drags meanwhile. The grip moves the bar.
 */
@Composable
fun MouseButtons(engine: Engine, viewOnly: Boolean, modifier: Modifier = Modifier) {
    var offset by remember { mutableStateOf(Offset.Zero) }
    val send by rememberUpdatedState(!viewOnly)
    Row(
        modifier
            .offset { IntOffset(offset.x.roundToInt(), offset.y.roundToInt()) }
            .clip(RoundedCornerShape(14.dp))
            .background(Q.Night.copy(alpha = 0.85f))
            .padding(4.dp)
            .testTag("mouse_buttons"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(24.dp, 52.dp)
                .pointerInput(Unit) {
                    detectDragGestures { change, drag ->
                        change.consume()
                        offset += drag
                    }
                }
                .testTag("mouse_grip"),
            contentAlignment = Alignment.Center,
        ) { Text("⋮", color = Q.NightMuted, fontSize = 20.sp) }
        MouseKey(stringResource(R.string.mouse_left), "mouse_left") { down -> if (send) engine.button("left", down) }
        Wheel(stringResource(R.string.mouse_wheel)) { delta ->
            if (send) {
                if (delta == 0) {
                    engine.button("middle", true)
                    engine.button("middle", false)
                } else {
                    engine.wheel(delta)
                }
            }
        }
        MouseKey(stringResource(R.string.mouse_right), "mouse_right") { down -> if (send) engine.button("right", down) }
    }
}

/** A mouse button: down while the finger is on it, up when it lifts (or leaves it). */
@Composable
private fun MouseKey(label: String, tag: String, onPress: (Boolean) -> Unit) {
    var pressed by remember { mutableStateOf(false) }
    val press by rememberUpdatedState(onPress)
    Box(
        Modifier
            .padding(horizontal = 2.dp)
            .size(60.dp, 52.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(if (pressed) Q.NightSelected else Q.NightChip)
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
    ) { Text(label, color = Q.NightText, fontSize = 13.sp) }
}

/**
 * The wheel: a drag scrolls (down rolls it toward the person: the page goes down; 120 per [WHEEL_NOTCH]), a tap is
 * the middle button ([onWheel] with 0).
 */
@Composable
private fun Wheel(label: String, onWheel: (Int) -> Unit) {
    val wheel by rememberUpdatedState(onWheel)
    Box(
        Modifier
            .padding(horizontal = 2.dp)
            .size(40.dp, 52.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(Q.NightChip)
            .semantics { contentDescription = label }
            .pointerInput(Unit) {
                val notch = WHEEL_NOTCH.toPx()
                val tap = WHEEL_TAP.toPx()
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
                        rest += -dy / notch * 120f
                        val delta = rest.toInt()
                        if (delta != 0) {
                            wheel(delta)
                            rest -= delta
                        }
                    }
                    if (moved < tap) wheel(0)
                }
            }
            .testTag("mouse_wheel"),
        contentAlignment = Alignment.Center,
    ) { Text("⇅", color = Q.NightText, fontSize = 18.sp) }
}
