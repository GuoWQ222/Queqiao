package com.queqiao.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs

/**
 * Switching that PC's screens with a swipe along the landscape rail (a user's request, 2026-12-07: a quick way between
 * the screens while the phone is on its side). The rail is never input for the PC, so the swipe works the same in screen
 * touch mode, in mouse pointer mode and in view only. Up shows the next screen, down the one before, round at the ends.
 */
internal object RailSwipe {
    /** How far a swipe goes to count, and how fast one that ends sooner must be, in its own direction (per second). */
    val DISTANCE = 48.dp
    val FLING = 1000.dp

    /**
     * The screen a swipe shows, counted from 0: [dy] how far the finger went along the rail (negative: up), [velocity]
     * how fast it went at the end (negative: up), both in pixels ([distance] and [fling] too). Null when the swipe is
     * too short and too slow, or when that PC has one screen.
     */
    fun target(current: Int, count: Int, dy: Float, velocity: Float, distance: Float, fling: Float): Int? {
        if (count < 2 || dy == 0f) return null
        val far = abs(dy) >= distance
        val quick = abs(velocity) >= fling && (velocity < 0) == (dy < 0)
        if (!far && !quick) return null
        val step = if (dy < 0) 1 else -1
        return Math.floorMod(current.coerceIn(0, count - 1) + step, count)
    }
}

/**
 * A vertical swipe on this (the rail): once the finger has gone past the system's touch slop along it, the swipe is the
 * rail's own: the buttons under the finger get no click ([onDrag] each move with how far it went, [onEnd] at the end
 * with how far and how fast). A tap, or a press that moves less, stays the buttons'. Nothing while not [enabled]. The
 * callbacks are the first ones given: they read what changes from states (rememberUpdatedState).
 */
internal fun Modifier.screenSwipe(
    enabled: Boolean,
    onDrag: (dy: Float) -> Unit,
    onEnd: (dy: Float, velocity: Float) -> Unit,
): Modifier = if (!enabled) {
    this
} else {
    this.then(
        Modifier.pointerInput(Unit) {
            awaitEachGesture {
                // Seen before the buttons see it (the Initial pass), not taken from them while it may be a tap.
                val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                val tracker = VelocityTracker()
                tracker.addPosition(down.uptimeMillis, down.position)
                val slop = viewConfiguration.touchSlop
                var swiping = false
                var ended = false
                while (true) {
                    val event = awaitPointerEvent(PointerEventPass.Initial)
                    val change = event.changes.firstOrNull { it.id == down.id } ?: break
                    tracker.addPosition(change.uptimeMillis, change.position)
                    val dy = change.position.y - down.position.y
                    val dx = change.position.x - down.position.x
                    if (!swiping && abs(dy) > slop && abs(dy) > abs(dx)) swiping = true
                    if (swiping) {
                        // Taken: the button pressed first lets it go without a click.
                        event.changes.forEach { it.consume() }
                        if (change.pressed) {
                            onDrag(dy)
                        } else {
                            onEnd(dy, tracker.calculateVelocity().y)
                            ended = true
                        }
                    }
                    if (!change.pressed) break
                }
                // The finger's pointer gone without being let go (the system took the touch): no screen changes.
                if (swiping && !ended) onEnd(0f, 0f)
            }
        },
    )
}

/**
 * Beside the rail while a swipe goes on, and a moment after: the screen it shows ("Screen 2 of 3"), gold once the swipe
 * is far enough to switch; or the one-time hint that the rail switches screens.
 */
@Composable
internal fun RailSwipeLabel(text: String, strong: Boolean, up: Boolean?, modifier: Modifier = Modifier) {
    Row(
        modifier
            .widthIn(max = 220.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(Q.Night.copy(alpha = 0.92f))
            .border(1.dp, if (strong) Q.Gold else Q.NightMuted.copy(alpha = 0.5f), RoundedCornerShape(10.dp))
            .padding(horizontal = 12.dp, vertical = 8.dp)
            .testTag("rail_screen_label"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (up != null) {
            Icon(
                if (up) QIcons.ChevronUp else QIcons.ChevronDown, null,
                tint = if (strong) Q.Gold else Q.NightMuted, modifier = Modifier.size(16.dp),
            )
            Spacer(Modifier.width(6.dp))
        }
        Text(
            text, color = if (strong) Q.Gold else Q.NightText, fontSize = 14.sp,
            fontWeight = if (strong) FontWeight.SemiBold else FontWeight.Normal,
        )
    }
}
