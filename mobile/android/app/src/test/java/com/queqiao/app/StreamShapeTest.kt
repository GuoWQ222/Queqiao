package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer

class StreamShapeTest {
    /** Writes bits and Exp-Golomb numbers, to make parameter sets. */
    private class Writer {
        val bits = ArrayList<Int>()

        fun put(value: Int, count: Int) {
            for (i in count - 1 downTo 0) bits.add((value shr i) and 1)
        }

        fun ue(value: Int) {
            val coded = value + 1
            val length = 32 - Integer.numberOfLeadingZeros(coded)
            put(0, length - 1)
            put(coded, length)
        }

        fun bytes(): ByteArray {
            val bytes = ByteArray((bits.size + 7) / 8)
            bits.forEachIndexed { i, bit -> bytes[i / 8] = (bytes[i / 8].toInt() or (bit shl (7 - i % 8))).toByte() }
            return bytes
        }
    }

    private fun h264Sps(widthMbs: Int, heightMbs: Int, cropBottom: Int): ByteArray {
        // High profile, 4:2:0, 8 bits, no scaling matrices, pic_order_cnt_type 2.
        val w = Writer()
        w.put(100, 8); w.put(0, 8); w.put(40, 8); w.ue(0)
        w.ue(1); w.ue(0); w.ue(0); w.put(0, 1); w.put(0, 1)
        w.ue(0); w.ue(2); w.ue(1); w.put(0, 1)
        w.ue(widthMbs - 1); w.ue(heightMbs - 1)
        w.put(1, 1); w.put(1, 1)
        w.put(1, 1); w.ue(0); w.ue(0); w.ue(0); w.ue(cropBottom)
        w.put(1, 1)
        return byteArrayOf(0, 0, 0, 1, 0x67) + w.bytes()
    }

    @Test
    fun anH264KeyframeGivesTheCroppedSize() {
        val idr = byteArrayOf(0, 0, 1, 0x68, 0x11, 0, 0, 1, 0x65, 0x22, 0x33)
        val frame = h264Sps(120, 68, 4) + idr
        assertEquals(StreamShape(1920, 1080), StreamShape.parse(0, frame))
        assertEquals(StreamShape(1280, 720), StreamShape.parse(0, h264Sps(80, 45, 0)))
    }

    @Test
    fun anH265SpsGivesSizeChromaAndDepth() {
        val w = Writer()
        w.put(0, 4); w.put(0, 3); w.put(1, 1)
        w.put(0, 32); w.put(0, 32); w.put(0, 32)
        w.ue(0); w.ue(3); w.put(0, 1)
        w.ue(2240); w.ue(1408)
        w.put(1, 1); w.ue(0); w.ue(0); w.ue(0); w.ue(8)
        w.ue(2); w.put(1, 1)
        val stream = byteArrayOf(0, 0, 1, 0x42, 0x01) + w.bytes()
        assertEquals(StreamShape(2240, 1400, chroma444 = true, bitDepth = 10), StreamShape.parse(2, stream))
    }

    /** Baseline profile, level 0, 1920x1080: with [spsId] 63 the payload starts 42 00 00 02. */
    private fun baselineSps(spsId: Int): ByteArray {
        val w = Writer()
        w.put(66, 8); w.put(0, 8); w.put(0, 8); w.ue(spsId)
        w.ue(0); w.ue(2); w.ue(1); w.put(0, 1)
        w.ue(119); w.ue(67)
        w.put(1, 1); w.put(1, 1)
        w.put(1, 1); w.ue(0); w.ue(0); w.ue(0); w.ue(4)
        w.put(1, 1)
        return w.bytes()
    }

    @Test
    fun emulationPreventionBytesAreTakenOut() {
        val raw = baselineSps(63)
        assertEquals(listOf<Byte>(0x42, 0, 0, 2), raw.take(4))
        // As an encoder sends it: 03 after the two zeros.
        val escaped = raw.copyOfRange(0, 3) + byteArrayOf(3) + raw.copyOfRange(3, raw.size)
        assertEquals(StreamShape(1920, 1080), StreamShape.parse(0, byteArrayOf(0, 0, 1, 0x67) + escaped))
    }

    /** Bytes from the network, whatever they are: never an exception, never a size no screen has. */
    @Test
    fun anyBytesGiveNoneOrASaneShape() {
        val random = java.util.Random(7)
        repeat(20_000) {
            val bytes = ByteArray(4 + random.nextInt(60)).also { random.nextBytes(it) }
            val codec = if (random.nextBoolean()) 0 else 2
            // A start code and the parameter set's header in front, so the reading goes past the first byte.
            bytes[0] = 0
            bytes[1] = 0
            bytes[2] = 1
            bytes[3] = if (codec == 0) 0x67 else 0x42
            val shape = StreamShape.parse(codec, bytes, bytes.size + random.nextInt(3))
            if (shape != null) {
                assertTrue(shape.toString(), shape.width in 1..16384 && shape.height in 1..16384)
                assertTrue(shape.toString(), shape.bitDepth in 8..16)
            }
        }
    }

    @Test
    fun noParameterSetIsNull() {
        assertNull(StreamShape.parse(0, byteArrayOf(0, 0, 1, 0x65, 1, 2, 3)))
        assertNull(StreamShape.parse(2, byteArrayOf(0, 0, 1, 0x42)))
        assertNull(StreamShape.parse(0, byteArrayOf(0, 0, 1, 0x67, 0x64)))
        assertNull(StreamShape.parse(1, byteArrayOf(0x12, 0)))
        assertNull(StreamShape.parse(0, ByteArray(0)))
    }

    @Test
    fun keyframesAreToldFromOtherFrames() {
        fun buffer(vararg bytes: Int): ByteBuffer = ByteBuffer.wrap(ByteArray(bytes.size) { bytes[it].toByte() })
        val h264Idr = buffer(0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x65, 1)
        val h264P = buffer(0, 0, 0, 1, 0x41, 1, 2)
        val h265Idr = buffer(0, 0, 1, 0x40, 1, 0, 0, 1, 0x26, 1, 2)
        val h265P = buffer(0, 0, 1, 0x02, 1, 2)
        assertTrue(VideoDecoder.isKeyframe(h264Idr, h264Idr.capacity(), 0))
        assertFalse(VideoDecoder.isKeyframe(h264P, h264P.capacity(), 0))
        assertTrue(VideoDecoder.isKeyframe(h265Idr, h265Idr.capacity(), 2))
        assertFalse(VideoDecoder.isKeyframe(h265P, h265P.capacity(), 2))
    }
}
