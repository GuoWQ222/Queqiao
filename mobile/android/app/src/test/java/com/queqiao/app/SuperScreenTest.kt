package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Test

class SuperScreenTest {
    @Test
    fun theScaleFollowsTheSuperScreensHeight() {
        assertEquals(100, superScaleFor(720))
        assertEquals(150, superScaleFor(1080))
        assertEquals(200, superScaleFor(1440))
        assertEquals(150, superScaleFor(1200))
        assertEquals(100, superScaleFor(480))
        assertEquals(200, superScaleFor(2160))
    }

    @Test
    fun ninetyAndOneTwentyAreOfferedWhereThePhonesScreenShowsThem() {
        assertEquals(listOf(30, 60), frameRates(60f))
        assertEquals(listOf(30, 60, 90), frameRates(90f))
        assertEquals(listOf(30, 60, 90, 120), frameRates(120f))
        assertEquals(listOf(30, 60, 90, 120), frameRates(119.88f))
        assertEquals(listOf(30, 60, 90, 120, 144), frameRates(144f))
        assertEquals(listOf(30, 60, 90, 120, 144, 165), frameRates(165f))
        assertEquals(listOf(30, 60, 90, 120, 144, 165), frameRates(240f))
    }
}
