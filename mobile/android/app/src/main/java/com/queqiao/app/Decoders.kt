package com.queqiao.app

import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.os.Build
import org.json.JSONArray
import org.json.JSONObject

/**
 * One decoder of the phone, as [Decoders] weighs it (read from MediaCodecList by [DeviceCodecs]; plain values, so the
 * choice is tested without a phone).
 */
data class CodecEntry(
    val name: String,
    val encoder: Boolean = false,
    /** Another name for a decoder listed under its own name too (API 29+). */
    val alias: Boolean = false,
    /** Only for protected content (a ".secure" decoder, or one that requires secure playback or tunnelling). */
    val secure: Boolean = false,
    /** API 29+: the platform says whether it runs on hardware; null below (then the name decides). */
    val hardware: Boolean? = null,
    val softwareOnly: Boolean? = null,
    /** It offers FEATURE_LowLatency (API 30+). */
    val lowLatency: Boolean = false,
    /** It says it takes the stream's size. */
    val sizeSupported: Boolean = true,
)

/** Why a decoder is given up on, or started again. */
enum class Fault {
    /** It could not be made, configured or started. */
    StartFailed,
    /** A codec exception, or its error state. */
    CodecError,
    /** A keyframe went in and no picture came out. */
    NoPicture,
    /** It took no input for a long time, or a frame did not fit its input buffer. */
    Stuck,
    /** The system took it for another app (resource reclaim): the same decoder again, no strike. */
    Reclaimed,
}

/** What the decoder does at a keyframe: go on, flush the decoder it has, or make a new one. */
enum class Cutover { Keep, Flush, Rebuild }

/** What a decoder was set up for: its codec (as the core numbers them), the stream's size now, its largest size. */
data class Configured(
    val codec: Int,
    val width: Int,
    val height: Int,
    val maxWidth: Int,
    val maxHeight: Int,
    /** It changes size in place (FEATURE_AdaptivePlayback, set up with a largest size). */
    val adaptive: Boolean,
)

/** A low-latency setting a decoder may list among its vendor parameters (Android 12+), with the value given. */
data class VendorKey(val name: String, val value: Int)

/**
 * How fully a decoder is set up, tried in this order when one refuses a format (the decoder's settings stepped
 * down): everything for low latency, then only Android's own low-latency keys, then codec and size only.
 */
enum class Setup { Full, Standard, Plain }

/**
 * Which decoder to use and how: the choice from the phone's list, the low-latency settings, when to switch decoders
 * at a keyframe. No Android calls here.
 */
object Decoders {
    /**
     * Decoders that call themselves hardware but are not, or are known to fail on a PC's screen: Qualcomm's software
     * H.265 decoder (slow, and named as a vendor's).
     */
    private val KNOWN_BAD = setOf("omx.qcom.video.decoder.hevcswvdec")

    fun isKnownBad(name: String): Boolean = name.lowercase() in KNOWN_BAD

    /** Android's own software decoders, on every phone: Codec2's (Android 10+) and the older OpenMAX ones. */
    fun isSystemSoftware(name: String): Boolean {
        val n = name.lowercase()
        return n.startsWith("c2.android.") || n.startsWith("omx.google.")
    }

    /** Below Android 10 the list does not say what runs on hardware: the name does (software names as listed). */
    fun softwareByName(name: String): Boolean {
        val n = name.lowercase()
        return n.startsWith("omx.google.") || n.startsWith("c2.android.") || n.startsWith("c2.google.") ||
            n.startsWith("omx.ffmpeg.") || n.contains(".sw.") || n.endsWith(".sw") ||
            n.contains("swvdec") || (!n.startsWith("omx.") && !n.startsWith("c2."))
    }

    fun isHardware(entry: CodecEntry): Boolean = when (val hardware = entry.hardware) {
        null -> !softwareByName(entry.name)
        else -> hardware && entry.softwareOnly != true
    }

    private fun usable(entries: List<CodecEntry>): List<CodecEntry> =
        entries.filter { !it.encoder && !it.alias && !it.secure && !isKnownBad(it.name) }

    /**
     * The hardware decoder to use: one that takes the stream's size before one that says it does not, then one with
     * the low-latency feature; otherwise the phone's own order (its list is ordered by preference). Null if there is
     * no hardware decoder.
     */
    fun hardware(entries: List<CodecEntry>): CodecEntry? =
        usable(entries).filter { isHardware(it) }
            .sortedWith(compareByDescending<CodecEntry> { it.sizeSupported }.thenByDescending { it.lowLatency })
            .firstOrNull()

    /** The system's software decoder: Codec2's before OpenMAX's. */
    fun software(entries: List<CodecEntry>): CodecEntry? =
        usable(entries).filter { isSystemSoftware(it.name) && !isHardware(it) }
            .sortedBy { if (it.name.lowercase().startsWith("c2.")) 0 else 1 }
            .firstOrNull()

    /**
     * The decoders to try in turn, by name: the chosen hardware one, then the system's software one. A phone that
     * lists neither keeps whatever usable decoder it has; one that lists nothing gets "" (the platform's default
     * decoder for the type).
     */
    fun chain(entries: List<CodecEntry>): List<String> {
        val chain = listOfNotNull(hardware(entries)?.name, software(entries)?.name).distinct()
        if (chain.isNotEmpty()) return chain
        return listOf(usable(entries).firstOrNull()?.name ?: "")
    }

    /**
     * Low-latency vendor parameters by chip maker, taken only when the chosen decoder lists the name (exactly, or with
     * ".value" or ".enable" after it, as some makers name their fields). Only settings that make the decoder put out
     * each picture as soon as it is decoded: a low-latency mode, and output in decoding order (Queqiao's encoders
     * make no B-frames, so that order is the display order). Left alone: clock, power and CPU boosts, thread
     * priority (the standard "priority" key does that), error concealment (the app waits for a keyframe after a loss
     * instead of showing a broken picture), output fences, queue depths, tunnelling and frame skipping.
     */
    val VENDOR_KEYS: Map<String, List<VendorKey>> = linkedMapOf(
        "Qualcomm" to listOf(
            VendorKey("vendor.qti-ext-dec-low-latency.enable", 1),
            VendorKey("vendor.qti-ext-dec-picture-order.enable", 1),
        ),
        "MediaTek" to listOf(
            VendorKey("vendor.mtk.vdec.low-latency.mode", 1),
            VendorKey("vendor.mtk.vdec.no-reorder", 1),
        ),
        "Samsung" to listOf(
            VendorKey("vendor.sec.dec.low-latency.enable", 1),
            VendorKey("vendor.sec.dec.output-order.enable", 1),
        ),
        "HiSilicon" to listOf(
            VendorKey("vendor.hisi-ext-dec-low-latency.enable", 1),
            VendorKey("vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req", 1),
        ),
        "NVIDIA" to listOf(VendorKey("vendor.nvidia.low-latency.enable", 1)),
        "Amlogic" to listOf(VendorKey("vendor.amlogic.lowlatency.mode", 1)),
        "generic" to listOf(
            VendorKey("vendor.low-latency.enable", 1),
            VendorKey("vendor.rtc-ext-dec-low-latency.enable", 1),
        ),
    )

    /** MediaFormat's value types (MediaFormat.TYPE_INTEGER, TYPE_LONG) as the vendor parameters' descriptors give them. */
    const val TYPE_INTEGER = 1
    const val TYPE_LONG = 2

    /**
     * The vendor keys to set for a decoder that lists [supported] (its vendor parameters' names and value types):
     * each a name it lists with a number type, never one it does not.
     */
    fun vendorKeys(supported: Map<String, Int>): List<Pair<String, VendorKey>> {
        val chosen = ArrayList<Pair<String, VendorKey>>()
        for (key in VENDOR_KEYS.values.flatten()) {
            val name = listOf(key.name, key.name + ".value", key.name + ".enable").firstOrNull { it in supported }
                ?: continue
            val type = supported.getValue(name)
            if (type == TYPE_INTEGER || type == TYPE_LONG) chosen.add(name to key)
        }
        return chosen
    }

    /**
     * The format keys for low latency at [setup]: "low-latency" when the decoder has the feature (Android 11+) and
     * "priority" 0 (real time) unless [Setup.Plain]; at [Setup.Full] also the vendor keys it lists and, for a
     * Qualcomm decoder ([operatingRate]), "operating-rate" at its highest (the decoder runs at full clock instead of
     * the rate a video file needs: pictures out sooner). Name to value; a value of type Long goes in as one.
     */
    fun formatKeys(
        lowLatencyFeature: Boolean,
        vendor: Map<String, Int>,
        setup: Setup = Setup.Full,
        operatingRate: Boolean = false,
    ): Map<String, Number> {
        val keys = LinkedHashMap<String, Number>()
        if (setup == Setup.Plain) return keys
        if (lowLatencyFeature) keys["low-latency"] = 1
        keys["priority"] = 0
        if (setup != Setup.Full) return keys
        if (operatingRate) keys["operating-rate"] = Short.MAX_VALUE.toInt()
        for ((name, key) in vendorKeys(vendor)) {
            keys[name] = if (vendor[name] == TYPE_LONG) key.value.toLong() else key.value
        }
        return keys
    }

    /** Qualcomm's hardware decoders (Codec2 "c2.qti.", OpenMAX "omx.qcom."): the ones given the highest operating rate. */
    fun operatingRate(name: String): Boolean {
        val n = name.lowercase()
        return (n.startsWith("c2.qti.") || n.startsWith("omx.qcom.")) && !isKnownBad(n) && !softwareByName(n)
    }

    /** Sizes tried for what a decoder does in real time, largest first (16:9, landscape). */
    val REAL_TIME_SIZES = listOf(
        7680 to 4320, 5120 to 2880, 3840 to 2160, 3200 to 1800, 2560 to 1440, 2240 to 1260, 1920 to 1080,
        1600 to 900, 1280 to 720, 960 to 540, 640 to 360,
    )

    /**
     * The largest of [REAL_TIME_SIZES] the decoder takes at [fps] frames a second ([supported]: its own answer, Android's
     * areSizeAndRateSupported), or 0 x 0 when none.
     */
    fun realTimeSize(fps: Double, supported: (Int, Int, Double) -> Boolean): Pair<Int, Int> =
        REAL_TIME_SIZES.firstOrNull { (w, h) -> supported(w, h, fps) } ?: (0 to 0)

    /**
     * At a keyframe of [codec] and [width] x [height] (0 when its parameter set was not read): what to do with the
     * decoder set up as [now]. Another codec, or a size it cannot take in place: a new decoder. A size it can take
     * (an adaptive decoder, no larger than it was set up for): a flush, the same decoder going on with the new
     * stream. The same stream: nothing.
     */
    fun cutover(now: Configured?, codec: Int, width: Int, height: Int): Cutover = when {
        now == null || now.codec != codec -> Cutover.Rebuild
        width <= 0 || height <= 0 || (width == now.width && height == now.height) -> Cutover.Keep
        now.adaptive && width <= now.maxWidth && height <= now.maxHeight -> Cutover.Flush
        else -> Cutover.Rebuild
    }
}

/**
 * The decoders tried in turn for one codec (hardware, then the system's software one) and when to move on: a decoder
 * that cannot start is left at once; one that fails twice within [windowMs] (codec errors, keyframes that give no
 * picture, a stuck input) is left for the next; a single failure makes the same decoder again. Past the last one the
 * chain starts again from the first.
 */
class DecoderChain(val names: List<String>, private val strikesToMove: Int = 2, private val windowMs: Long = 30_000) {
    enum class Step {
        /** The same decoder again. */
        Same,
        /** The next decoder of the chain. */
        Next,
        /** Every decoder failed: from the first again, after a pause. */
        Wrapped,
    }

    var level = 0
        private set
    val current: String? get() = names.getOrNull(level)
    val size: Int get() = names.size
    private val strikes = ArrayList<Long>()

    fun fault(fault: Fault, nowMs: Long): Step = when (fault) {
        Fault.Reclaimed -> Step.Same
        Fault.StartFailed -> next()
        else -> {
            strikes.removeAll { nowMs - it > windowMs }
            strikes.add(nowMs)
            if (strikes.size >= strikesToMove) next() else Step.Same
        }
    }

    private fun next(): Step {
        strikes.clear()
        level++
        if (level < names.size) return Step.Next
        level = 0
        return Step.Wrapped
    }
}

/** The phone's decoders from MediaCodecList, as [Decoders] weighs them. */
object DeviceCodecs {
    fun entries(mime: String, width: Int, height: Int): List<CodecEntry> = try {
        MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            .filter { info -> !info.isEncoder && info.supportedTypes.any { it.equals(mime, ignoreCase = true) } }
            .mapNotNull { info -> entry(info, mime, width, height) }
    } catch (_: Exception) {
        emptyList()
    }

    private fun entry(info: MediaCodecInfo, mime: String, width: Int, height: Int): CodecEntry? = try {
        val caps = info.getCapabilitiesForType(mime)
        CodecEntry(
            name = info.name,
            encoder = info.isEncoder,
            alias = Build.VERSION.SDK_INT >= 29 && info.isAlias,
            secure = info.name.endsWith(".secure", ignoreCase = true) ||
                caps.isFeatureRequired(MediaCodecInfo.CodecCapabilities.FEATURE_SecurePlayback) ||
                caps.isFeatureRequired(MediaCodecInfo.CodecCapabilities.FEATURE_TunneledPlayback),
            hardware = if (Build.VERSION.SDK_INT >= 29) info.isHardwareAccelerated else null,
            softwareOnly = if (Build.VERSION.SDK_INT >= 29) info.isSoftwareOnly else null,
            lowLatency = Build.VERSION.SDK_INT >= 30 &&
                caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency),
            sizeSupported = width <= 0 || height <= 0 ||
                (caps.videoCapabilities?.isSizeSupported(width, height) ?: true),
        )
    } catch (_: Exception) {
        null
    }

    /** The decoders to try for [mime] at [width] x [height], in turn (see [Decoders.chain]). */
    fun chain(mime: String, width: Int, height: Int): List<String> = Decoders.chain(entries(mime, width, height))

    /** Whether a hardware decoder for [mime] is there, as the decoder would choose it (the core is told for H.265). */
    fun hasHardware(mime: String): Boolean = Decoders.hardware(entries(mime, 0, 0)) != null

    /**
     * What the decoder the session would choose for [mime] takes (told to the PC as the phone connects): its largest
     * size and the largest it decodes at 60 and at 30 frames a second, each [w, h] landscape; for the core ({"max",
     * "at60", "at30"}). Null when the phone has no such hardware decoder.
     */
    fun limits(mime: String): JSONObject? = try {
        val name = Decoders.hardware(entries(mime, 0, 0))?.name
        val info = name?.let { n -> MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.firstOrNull { it.name == n } }
        val video = info?.getCapabilitiesForType(mime)?.videoCapabilities
        if (video == null) {
            null
        } else {
            val supported = { w: Int, h: Int, fps: Double ->
                try {
                    video.areSizeAndRateSupported(w, h, fps)
                } catch (_: Exception) {
                    false
                }
            }
            val (w60, h60) = Decoders.realTimeSize(60.0, supported)
            val (w30, h30) = Decoders.realTimeSize(30.0, supported)
            val maxW = video.supportedWidths.upper
            val maxH = video.supportedHeights.upper
            JSONObject()
                .put("max", JSONArray(listOf(maxOf(maxW, maxH), minOf(maxW, maxH))))
                .put("at60", JSONArray(listOf(w60, h60)))
                .put("at30", JSONArray(listOf(w30, h30)))
        }
    } catch (_: Exception) {
        null
    }
}
