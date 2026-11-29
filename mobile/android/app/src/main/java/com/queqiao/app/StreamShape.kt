package com.queqiao.app

/**
 * A stream's shape from the sequence parameter set at the front of a keyframe (H.264 or H.265, Annex B): the
 * picture's size after cropping, its chroma format and bit depth. The decoder compares it with what it was set up for
 * to tell a new stream (another resolution or screen) from the same one going on. The same reading as the PCs'
 * (queqiao-codec's sps.rs); H.264 with scaling matrices is left out, as Queqiao's encoders send none.
 */
data class StreamShape(val width: Int, val height: Int, val chroma444: Boolean = false, val bitDepth: Int = 8) {
    companion object {
        /**
         * The shape from the first parameter set in [data] (its first [length] bytes); null if there is none, or if
         * it is cut short or names a size no screen has (the bytes come from the network: read, never trusted).
         */
        fun parse(codec: Int, data: ByteArray, length: Int = data.size): StreamShape? {
            for ((start, end) in nalUnits(data, length.coerceIn(0, data.size))) {
                try {
                    when {
                        codec == 0 && data[start].toInt() and 0x1F == 7 -> return h264(Bits(data, start + 1, end))
                        codec == 2 && end - start > 2 && (data[start].toInt() shr 1) and 0x3F == 33 ->
                            return h265(Bits(data, start + 2, end))
                    }
                } catch (_: EndOfData) {
                    return null
                }
            }
            return null
        }

        /** The NAL units' [start, end) in an Annex B stream (start codes 00 00 01 or 00 00 00 01). */
        private fun nalUnits(data: ByteArray, length: Int): List<Pair<Int, Int>> {
            val starts = ArrayList<Int>()
            var i = 0
            while (i + 3 <= length) {
                if (data[i].toInt() == 0 && data[i + 1].toInt() == 0 && data[i + 2].toInt() == 1) {
                    starts.add(i + 3)
                    i += 3
                } else {
                    i++
                }
            }
            return starts.mapIndexed { n, start ->
                var end = if (n + 1 < starts.size) starts[n + 1] - 3 else length
                // A four-byte start code leaves a zero before it.
                while (end > start && data[end - 1].toInt() == 0) end--
                start to end
            }.filter { (start, end) -> end > start }
        }

        private fun h264(r: Bits): StreamShape? {
            val profile = r.bits(8)
            r.skip(16)
            r.ue()
            var chroma = 1
            var depth = 8
            if (profile in HIGH_PROFILES) {
                chroma = r.ue()
                if (chroma == 3) r.skip(1)
                depth = 8 + r.ue()
                r.ue()
                r.skip(1)
                if (r.bit() == 1) return null
            }
            r.ue()
            when (r.ue()) {
                0 -> r.ue()
                1 -> {
                    r.skip(1)
                    r.se()
                    r.se()
                    repeat(r.ue()) { r.se() }
                }
            }
            r.ue()
            r.skip(1)
            val widthMbs = r.ue() + 1
            val heightUnits = r.ue() + 1
            val frameMbsOnly = r.bit()
            if (frameMbsOnly == 0) r.skip(1)
            r.skip(1)
            val crop = if (r.bit() == 1) intArrayOf(r.ue(), r.ue(), r.ue(), r.ue()) else IntArray(4)
            val rowsPerUnit = 2 - frameMbsOnly
            val (cropX, cropY) = when (chroma) {
                1 -> 2 to 2 * rowsPerUnit
                2 -> 2 to rowsPerUnit
                else -> 1 to rowsPerUnit
            }
            val width = widthMbs * 16 - cropX * (crop[0] + crop[1])
            val height = heightUnits * 16 * rowsPerUnit - cropY * (crop[2] + crop[3])
            return shape(width, height, chroma == 3, depth)
        }

        private fun h265(r: Bits): StreamShape? {
            r.skip(4)
            val subLayers = r.bits(3)
            r.skip(1)
            // profile_tier_level: the general part (96 bits), then each sub-layer's flags, alignment and parts.
            r.skip(96)
            val present = List(subLayers) { r.bit() to r.bit() }
            if (subLayers > 0) r.skip(2 * (8 - subLayers))
            for ((profile, level) in present) {
                if (profile == 1) r.skip(88)
                if (level == 1) r.skip(8)
            }
            r.ue()
            val chroma = r.ue()
            if (chroma == 3) r.skip(1)
            val codedWidth = r.ue()
            val codedHeight = r.ue()
            val crop = if (r.bit() == 1) intArrayOf(r.ue(), r.ue(), r.ue(), r.ue()) else IntArray(4)
            val depth = 8 + r.ue()
            val (subX, subY) = when (chroma) {
                1 -> 2 to 2
                2 -> 2 to 1
                else -> 1 to 1
            }
            val width = codedWidth - subX * (crop[0] + crop[1])
            val height = codedHeight - subY * (crop[2] + crop[3])
            return shape(width, height, chroma == 3, depth)
        }

        /** Sides of 1 to 16384 pixels and depths of 8 to 16 bits; anything else (an overflow, a broken set): none. */
        private fun shape(width: Int, height: Int, chroma444: Boolean, depth: Int): StreamShape? =
            if (width in 1..MAX_SIDE && height in 1..MAX_SIDE && depth in 8..16) {
                StreamShape(width, height, chroma444, depth)
            } else {
                null
            }

        private const val MAX_SIDE = 16384

        private val HIGH_PROFILES = setOf(100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135)
    }

    private class EndOfData : Exception()

    /** Bits of a NAL unit's payload ([from, to) of [source]), the emulation-prevention bytes (00 00 03) taken out. */
    private class Bits(source: ByteArray, from: Int, to: Int) {
        private val data = ByteArray(to - from)
        private val size: Int
        private var position = 0

        init {
            var n = 0
            var zeros = 0
            for (i in from until to) {
                val byte = source[i].toInt() and 0xFF
                if (zeros >= 2 && byte == 3) {
                    zeros = 0
                    continue
                }
                zeros = if (byte == 0) zeros + 1 else 0
                data[n++] = byte.toByte()
            }
            size = n
        }

        fun bit(): Int {
            if (position / 8 >= size) throw EndOfData()
            val bit = (data[position / 8].toInt() shr (7 - position % 8)) and 1
            position++
            return bit
        }

        fun bits(count: Int): Int {
            var value = 0
            repeat(count) { value = (value shl 1) or bit() }
            return value
        }

        fun skip(count: Int) {
            position += count
            if (position > size * 8) throw EndOfData()
        }

        /** Unsigned Exp-Golomb (values up to 2^31 - 2; longer codes are not a parameter set Queqiao reads). */
        fun ue(): Int {
            var zeros = 0
            while (bit() == 0) {
                zeros++
                if (zeros > 30) throw EndOfData()
            }
            return (1 shl zeros) - 1 + bits(zeros)
        }

        /** Signed Exp-Golomb. */
        fun se(): Int {
            val value = ue()
            return if (value % 2 == 1) (value + 1) / 2 else -(value / 2)
        }
    }
}
