package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Test

/** The sound output's buffer sizes (the playing itself needs a phone). */
class AudioPlayerTest {
    @Test
    fun theBufferIsTwiceTheLeastWithRoomForThree() {
        // An output that takes 20 ms at least (960 frames of 4 bytes).
        assertEquals(3 * 3840, PlaybackPlan.capacityBytes(3840))
        assertEquals(1920, PlaybackPlan.startFrames(3840, 2880))
        // A track that got less than asked for: within what it has.
        assertEquals(1500, PlaybackPlan.startFrames(3840, 1500))
    }

    @Test
    fun aTinyLeastStillHoldsTwoChunks() {
        // A fast output whose least is 2 ms (96 frames).
        assertEquals(3 * PlaybackPlan.CHUNK_FRAMES * PlaybackPlan.FRAME_BYTES, PlaybackPlan.capacityBytes(384))
        assertEquals(2 * PlaybackPlan.CHUNK_FRAMES, PlaybackPlan.startFrames(384, 720))
    }

    @Test
    fun underrunsGrowTheBufferUpToItsCapacity() {
        assertEquals(2880, PlaybackPlan.grown(1920, 960, 2880))
        assertEquals(2880, PlaybackPlan.grown(2880, 960, 2880))
    }

    @Test
    fun aChunkIsFiveMilliseconds() {
        assertEquals(5, PlaybackPlan.CHUNK_FRAMES * 1000 / PlaybackPlan.RATE)
    }
}
