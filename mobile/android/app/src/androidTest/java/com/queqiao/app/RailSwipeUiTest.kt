package com.queqiao.app

import androidx.activity.ComponentActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * A swipe along the landscape rail is the rail's (it switches that PC's screens: a user's request, 2026-12-07), even when
 * it starts on one of its buttons: that button gets no click. A tap stays the button's.
 */
@RunWith(AndroidJUnit4::class)
class RailSwipeUiTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun aSwipeStartingOnAButtonIsTheRailsAndATapStaysTheButtons() {
        var clicks = 0
        val swipes = mutableListOf<Float>()
        rule.setContent {
            Box(Modifier.fillMaxSize()) {
                LandscapeRail(
                    Modifier
                        .align(Alignment.CenterEnd)
                        .screenSwipe(enabled = true, onDrag = {}, onEnd = { dy, _ -> swipes += dy }),
                    WindowInsets(0.dp),
                ) {
                    Box(Modifier.fillMaxWidth().height(160.dp).clickable { clicks++ }.testTag("rail_button"))
                }
            }
        }
        rule.onNodeWithTag("rail_button").performTouchInput { swipeUp() }
        rule.waitForIdle()
        assertEquals(0, clicks)
        assertEquals(1, swipes.size)
        assertTrue("up: ${swipes[0]}", swipes[0] < 0)
        rule.onNodeWithTag("rail_button").performTouchInput { swipeDown() }
        rule.waitForIdle()
        assertEquals(0, clicks)
        assertTrue("down: ${swipes.last()}", swipes.size == 2 && swipes.last() > 0)
        rule.onNodeWithTag("rail_button").performTouchInput { click() }
        rule.waitForIdle()
        assertEquals(1, clicks)
        assertEquals(2, swipes.size)
    }
}
