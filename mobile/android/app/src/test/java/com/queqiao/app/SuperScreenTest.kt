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
}
