package com.queqiao.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.hypot
import kotlin.math.roundToInt

/** A touch on the pad shorter than this and not moved past the touch slop is a click. */
private const val PAD_TAP_MS = 250L

/**
 * The virtual mouse, in screen touch mode: a small touchpad over the picture with the mouse's buttons, for the
 * moments a finger on the picture is not enough (hovering, a precise spot, a right click where the finger would
 * cover it). Moving a finger on the pad moves that PC's pointer (drawn on the picture, faster for a faster finger);
 * a tap on the pad is a left click. Beside it a wheel (drag up or down; a tap is a notch); below it the left, middle
 * and right buttons (each down while held, so the pad drags meanwhile). The bar on top moves the panel; "–" folds it into a round button
 * that opens it again. Fingers on the picture beside it still touch where they land.
 */
@Composable
fun BoxScope.VirtualMouse(engine: Engine, view: () -> SessionView?, viewOnly: Boolean, landscape: Boolean) {
    val send by rememberUpdatedState(!viewOnly)
    var place by remember { mutableStateOf(Offset.Zero) }
    var open by remember { mutableStateOf(true) }
    val slop = LocalViewConfiguration.current.touchSlop
    val moveBy: (Offset) -> Unit = { place += it }
    Box(
        Modifier
            .align(if (landscape) Alignment.CenterStart else Alignment.BottomStart)
            .navigationBarsPadding()
            .padding(start = 12.dp, bottom = if (landscape) 0.dp else 96.dp)
            .offset { IntOffset(place.x.roundToInt(), place.y.roundToInt()) }
            .testTag("virtual_mouse"),
    ) {
        if (!open) {
            // Folded: a round button that opens it again, and moves it when dragged.
            Box(
                Modifier
                    .size(52.dp)
                    .clip(CircleShape)
                    .background(PAD)
                    .border(1.5.dp, Color.White.copy(alpha = 0.6f), CircleShape)
                    .pointerInput(Unit) { detectDragGestures { change, amount -> change.consume(); moveBy(amount) } }
                    .clickable { open = true }
                    .testTag("virtual_mouse_open"),
                contentAlignment = Alignment.Center,
            ) { MouseGlyph(MousePart.None, Modifier.size(28.dp)) }
            return@Box
        }
        Column(
            Modifier
                .width(220.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(PAD)
                .border(1.dp, Color.White.copy(alpha = 0.35f), RoundedCornerShape(16.dp))
                .padding(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            // The bar: drag to move, "–" to fold.
            Row(
                Modifier
                    .fillMaxWidth()
                    .height(24.dp)
                    .pointerInput(Unit) { detectDragGestures { change, amount -> change.consume(); moveBy(amount) } },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("⋮⋮", color = Color.White.copy(alpha = 0.7f), fontSize = 13.sp, modifier = Modifier.weight(1f))
                Box(
                    Modifier
                        .size(28.dp, 24.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .clickable { open = false }
                        .testTag("virtual_mouse_fold"),
                    contentAlignment = Alignment.Center,
                ) { Text("–", color = Color.White, fontSize = 16.sp) }
            }
            // The pad, and the wheel beside it.
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Box(
                Modifier
                    .weight(1f)
                    .height(120.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(Color.White.copy(alpha = 0.12f))
                    .border(1.dp, Color.White.copy(alpha = 0.4f), RoundedCornerShape(12.dp))
                    .pointerInput(Unit) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            var last = down.position
                            var lastAt = down.uptimeMillis
                            var moved = 0f
                            while (true) {
                                val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                                if (!change.pressed) {
                                    val quick = change.uptimeMillis - down.uptimeMillis < PAD_TAP_MS
                                    if (quick && moved < slop && send) {
                                        engine.button("left", true)
                                        engine.button("left", false)
                                    }
                                    break
                                }
                                val d = change.position - last
                                moved += hypot(d.x, d.y)
                                if (send && (d.x != 0f || d.y != 0f)) {
                                    view()?.nudgePointer(d.x, d.y, change.uptimeMillis - lastAt)
                                }
                                last = change.position
                                lastAt = change.uptimeMillis
                                change.consume()
                            }
                        }
                    }
                    .testTag("virtual_mouse_pad"),
            )
            WheelStrip(stringResource(R.string.mouse_wheel), height = 120.dp) { delta -> if (send) engine.wheel(delta) }
            }
            // The buttons and the wheel.
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RoundMouseKey(MousePart.Left, stringResource(R.string.mouse_left), "virtual_left", 48.dp) { down ->
                    if (send) engine.button("left", down)
                }
                RoundMouseKey(MousePart.Middle, stringResource(R.string.mouse_middle), "virtual_middle", 40.dp) { d ->
                    if (send) engine.button("middle", d)
                }
                RoundMouseKey(MousePart.Right, stringResource(R.string.mouse_right), "virtual_right", 48.dp) { down ->
                    if (send) engine.button("right", down)
                }
            }
        }
    }
}
