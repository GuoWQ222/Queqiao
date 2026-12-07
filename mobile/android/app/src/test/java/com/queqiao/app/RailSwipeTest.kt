package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RailSwipeTest {
    /** 48 px to count, or 1000 px a second. */
    private fun target(current: Int, count: Int, dy: Float, velocity: Float = 0f) =
        RailSwipe.target(current, count, dy, velocity, distance = 48f, fling = 1000f)

    @Test
    fun upShowsTheNextScreenAndDownTheOneBeforeRoundAtTheEnds() {
        assertEquals(1, target(0, 3, -60f))
        assertEquals(2, target(1, 3, -60f))
        assertEquals(0, target(2, 3, -60f))
        assertEquals(0, target(1, 3, 60f))
        assertEquals(2, target(0, 3, 60f))
        // Two screens: either way, the other one.
        assertEquals(1, target(0, 2, -48f))
        assertEquals(1, target(0, 2, 48f))
    }

    @Test
    fun aShortSwipeCountsOnlyWhenQuickInItsOwnDirection() {
        assertNull(target(0, 3, -20f))
        assertEquals(1, target(0, 3, -20f, velocity = -1500f))
        assertEquals(2, target(0, 3, 20f, velocity = 1500f))
        // A flick back against the swipe's way: nothing.
        assertNull(target(0, 3, -20f, velocity = 1500f))
        assertNull(target(0, 3, -20f, velocity = -999f))
    }

    @Test
    fun nothingWithOneScreenOrNoMove() {
        assertNull(target(0, 1, -200f, velocity = -5000f))
        assertNull(target(0, 0, -200f))
        assertNull(target(1, 3, 0f, velocity = -5000f))
    }

    @Test
    fun aCurrentScreenOutOfRangeIsTakenAsTheNearestOne() {
        // That PC told fewer screens than the one shown (one was unplugged): from the last one.
        assertEquals(0, target(5, 3, -60f))
        assertEquals(1, target(5, 3, 60f))
    }
}
