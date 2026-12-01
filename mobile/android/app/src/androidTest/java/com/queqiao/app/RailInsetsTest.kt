package com.queqiao.app

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The landscape rail's buttons keep their width whatever the screen's other edges take (2026-12-02: a phone turned with
 * its camera or navigation buttons on the left had the rail's buttons squeezed against its right edge, their labels
 * cut to one character).
 */
@RunWith(AndroidJUnit4::class)
class RailInsetsTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun theButtonsKeepTheRailsWidthWhateverTheOtherEdgesTake() {
        var insets by mutableStateOf(WindowInsets(left = 48.dp))
        rule.setContent {
            Box(Modifier.fillMaxSize()) {
                LandscapeRail(Modifier.align(Alignment.CenterEnd), insets) {
                    Box(Modifier.fillMaxWidth().height(40.dp).testTag("rail_button"))
                }
            }
        }
        val density = rule.activity.resources.displayMetrics.density
        fun widthDp(tag: String): Float {
            rule.waitForIdle()
            return rule.onNodeWithTag(tag).fetchSemanticsNode().size.width / density
        }
        // The left edge's cutout or bar is not the rail's: the buttons have all of it.
        assertEquals(RAIL.value, widthDp("rail_button"), 1f)
        assertEquals(RAIL.value, widthDp("rail"), 1f)
        // Its own edge's is added to the rail, the buttons keeping theirs.
        insets = WindowInsets(right = 48.dp)
        assertEquals(RAIL.value, widthDp("rail_button"), 1f)
        assertEquals(RAIL.value + 48f, widthDp("rail"), 1f)
    }
}
