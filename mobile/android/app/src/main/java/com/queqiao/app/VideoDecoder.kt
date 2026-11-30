package com.queqiao.app

import android.graphics.SurfaceTexture
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Process
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.thread
import kotlin.concurrent.withLock
import kotlin.math.max
import kotlin.math.min

/**
 * The session's picture, decoded: frames from the core into the phone's decoder (MediaCodec), which writes its
 * pictures into its own [texture], made here at the start; the [Renderer] draws them onto the view. The view's surface
 * never reaches the decoder, so turning the phone, the keyboard, the app leaving the screen and zooming leave it alone
 * (the user, 2026-11-29: when the decoder drew onto the view's surface itself, turning to landscape lost its
 * pictures and the picture froze). Reports the picture's size through [onSize].
 *
 * - The decoder is chosen from the phone's list ([DeviceCodecs]): hardware first, set up for low latency (Android's
 *   "low-latency" where the decoder has it, "priority" 0, and the chip maker's own keys the decoder lists, see
 *   [Decoders.VENDOR_KEYS]). Behind it the system's software decoder: after repeated failures ([DecoderChain]) the
 *   next decoder is made and a keyframe asked for.
 * - A new stream (another codec, or a keyframe of another size) switches the decoder at that keyframe: a flush where
 *   the decoder takes the new size in place, a new decoder otherwise ([Decoders.cutover]). Each start and flush is
 *   numbered (its epoch) and whatever the output thread saw of an earlier one is dropped.
 * - Two threads: one feeds frames as they come; one takes pictures out as soon as they are decoded and, when several
 *   are ready at once, shows only the newest.
 *
 * The PCs send a keyframe only when asked, so this asks the core for one ([askKeyframe]): while it waits for one
 * (the start, after a loss, after a new decoder) and when frames go in but nothing comes out (a stall).
 */
class VideoDecoder(private val handle: Long, private val onSize: (Int, Int) -> Unit) {
    /** Where the decoder writes its pictures: its own, never the view's surface (detached until a renderer takes it). */
    val texture = SurfaceTexture(false)
    private val output = Surface(texture)

    @Volatile private var running = true
    @Volatile var framesShown = 0L
        private set
    /** When each frame went into the decoder (its presentation time, µs), until its picture comes out. */
    private val queuedAt = java.util.concurrent.ConcurrentHashMap<Long, Long>()

    /** A started decoder: its codec, which decoder of its chain it is, its epoch and what it was set up for. */
    private class Active(val codec: MediaCodec, val name: String, val epoch: Int, val config: Configured)

    /**
     * The decoder now. Changed only by the feeding thread and only holding [lock]; the output thread calls into the
     * codec only holding [lock] and only while it is still this one. Fair, so the feeding thread gets it between the
     * output thread's short waits.
     */
    @Volatile private var active: Active? = null
    private val lock = ReentrantLock(true)
    private var epochs = 0
    /** A failure the output thread saw (its decoder's epoch and what), for the feeding thread to act on. */
    private val outputFault = AtomicReference<Pair<Int, Fault>?>(null)
    /** The epoch whose codec failed: the output thread leaves it alone. */
    @Volatile private var failedEpoch = -1
    private val chains = HashMap<Int, DecoderChain>()

    // The feeding thread's.
    private var streamCodec = -1
    private var waitingForKeyframe = true
    private var lastAskAt = 0L
    private var keyframeFedAt = 0L
    /** Every decoder of the chain failed: keyframes wait until this time before they are tried again. */
    private var retryAt = 0L
    /** The largest frame seen: a decoder made after one did not fit gets input buffers for it. */
    private var largestFrame = 0
    private val probe = ByteArray(PROBE_BYTES)

    /** When pictures last came out, and how many frames went in since (the stall check; both threads). */
    private val fedSinceOutput = AtomicInteger()
    private val lastOutputAt = AtomicLong(SystemClock.elapsedRealtime())

    private val feeder = thread(name = "queqiao-video", isDaemon = true) { feedLoop() }
    private val drainer = thread(name = "queqiao-video-out", isDaemon = true) { drainLoop() }

    fun stop() {
        running = false
        feeder.join(1000)
        drainer.join(1000)
        release()
        output.release()
        texture.release()
    }

    /** Asks the core for a keyframe, at most every [ASK_GAP_MS] (the transport spaces them 600 ms apart too). */
    private fun askKeyframe() {
        val now = SystemClock.elapsedRealtime()
        if (now - lastAskAt < ASK_GAP_MS) return
        lastAskAt = now
        Core.command(handle, "{\"keyframe\":{}}")
    }

    // The feeding thread.

    private fun feedLoop() {
        var buffer = ByteBuffer.allocateDirect(8 * 1024 * 1024)
        val info = LongArray(3)
        askKeyframe()
        while (running) {
            val length = Core.nextFrame(handle, 20, buffer, info)
            if (!running) break
            outputFault.getAndSet(null)?.let { (epoch, fault) ->
                active?.takeIf { it.epoch == epoch }?.let { fail(it, fault) }
            }
            if (length > 0) {
                try {
                    feed(buffer, length, info[0].toInt(), info[1] != 0L, info[2])
                } catch (e: Exception) {
                    // Nothing a frame from the network does may end the app: a fault of the decoder, and a keyframe.
                    Log.w(TAG, "frame not decoded: $e")
                    active?.let { fail(it, Fault.CodecError) }
                    waitingForKeyframe = true
                    askKeyframe()
                }
            } else if (length < 0) {
                // A frame larger than the buffer was dropped by the core: a larger buffer, and a keyframe.
                if (-length <= MAX_INPUT) buffer = ByteBuffer.allocateDirect(-length + (-length shr 2))
                largestFrame = max(largestFrame, -length)
                waitingForKeyframe = true
                askKeyframe()
            }
            checkStall()
        }
    }

    private fun feed(buffer: ByteBuffer, length: Int, number: Int, afterLoss: Boolean, time90khz: Long) {
        if (number != streamCodec) {
            streamCodec = number
            waitingForKeyframe = true
        }
        if (afterLoss) waitingForKeyframe = true
        val keyframe = isKeyframe(buffer, length, number)
        if (!keyframe && waitingForKeyframe) {
            askKeyframe()
            return
        }
        if (keyframe) {
            if (SystemClock.elapsedRealtime() < retryAt || !prepare(buffer, length, number)) {
                waitingForKeyframe = true
                askKeyframe()
                return
            }
            waitingForKeyframe = false
        }
        val current = active
        if (current == null) {
            waitingForKeyframe = true
            return
        }
        queue(current, buffer, length, time90khz, keyframe)
    }

    /** At a keyframe: the decoder for it ready (the same, flushed, or a new one); false if none could start. */
    private fun prepare(buffer: ByteBuffer, length: Int, number: Int): Boolean {
        val n = min(length, probe.size)
        for (i in 0 until n) probe[i] = buffer.get(i)
        val shape = StreamShape.parse(number, probe, n)
        val current = active
        return when (Decoders.cutover(current?.config, number, shape?.width ?: 0, shape?.height ?: 0)) {
            Cutover.Keep -> true
            Cutover.Flush -> (current != null && shape != null && flush(current, shape)) || start(number, shape)
            Cutover.Rebuild -> start(number, shape)
        }
    }

    /** A decoder for [number] from its chain (the first that starts); false if none did, and a pause before more. */
    private fun start(number: Int, shape: StreamShape?): Boolean {
        release()
        val mime = mimeOf(number)
        val width = shape?.width ?: DEFAULT_WIDTH
        val height = shape?.height ?: DEFAULT_HEIGHT
        val chain = chains.getOrPut(number) {
            DecoderChain(DeviceCodecs.chain(mime, width, height)).also {
                Log.i(TAG, "decoders for $mime: ${it.names.joinToString(" then ") { name -> name.ifEmpty { "default" } }}")
            }
        }
        // Each decoder of the chain once, from the one it is at.
        for (attempt in 0 until chain.size) {
            val name = chain.current ?: break
            val codec = open(name, mime, width, height, shape != null)
            if (codec != null) {
                install(codec, name, number, width, height, shape != null)
                return true
            }
            chain.fault(Fault.StartFailed, SystemClock.elapsedRealtime())
        }
        retryAt = SystemClock.elapsedRealtime() + RETRY_MS
        Log.w(TAG, "no decoder for $mime started; again in ${RETRY_MS} ms")
        return false
    }

    private class Opened(val codec: MediaCodec, val adaptive: Boolean, val operatingRate: Boolean = false)

    /** Decoders given the highest operating rate that then failed: not given it again this session. */
    private val noOperatingRate = HashSet<String>()
    /** Whether the decoder now runs at the highest operating rate (set at install). */
    @Volatile private var activeOperatingRate = false

    /**
     * The decoder [name] made, set up for [width] x [height] with the low-latency settings and started on [output].
     * One that refuses that format is made again with less ([Setup]: Android's own low-latency keys only, then codec
     * and size only); null if it does not start at all.
     */
    private fun open(name: String, mime: String, width: Int, height: Int, sized: Boolean): Opened? {
        for (setup in Setup.values()) {
            val plain = setup == Setup.Plain
            val codec = try {
                if (name.isEmpty()) MediaCodec.createDecoderByType(mime) else MediaCodec.createByCodecName(name)
            } catch (e: Exception) {
                Log.w(TAG, "decoder $name could not be made: $e")
                return null
            }
            try {
                val caps = codec.codecInfo.getCapabilitiesForType(mime)
                // A decoder that changes size in place: set up with its largest size, so a smaller stream is a flush.
                val adaptive = !plain && sized &&
                    caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_AdaptivePlayback)
                val format = MediaFormat.createVideoFormat(mime, width, height)
                if (adaptive) {
                    format.setInteger(MediaFormat.KEY_MAX_WIDTH, width)
                    format.setInteger(MediaFormat.KEY_MAX_HEIGHT, height)
                }
                if (!plain) {
                    format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, inputSize(width, height))
                    val lowLatency = Build.VERSION.SDK_INT >= 30 &&
                        caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
                    val vendor = if (setup == Setup.Full) vendorParameters(codec) else emptyMap()
                    val rate = setup == Setup.Full && Decoders.operatingRate(name) && name !in noOperatingRate
                    val keys = Decoders.formatKeys(lowLatency, vendor, setup, rate)
                    for ((key, value) in keys) {
                        if (value is Long) format.setLong(key, value) else format.setInteger(key, value.toInt())
                    }
                    Log.i(TAG, "decoder $name: ${keys.entries.joinToString { "${it.key}=${it.value}" }}")
                }
                codec.configure(format, output, null, 0)
                codec.start()
                return Opened(codec, adaptive, setup == Setup.Full && format.containsKey("operating-rate"))
            } catch (e: Exception) {
                Log.w(TAG, "decoder $name did not start with the $setup format: $e")
                try {
                    codec.release()
                } catch (_: Exception) {
                }
            }
        }
        return null
    }

    /** The vendor parameters [codec] lists (Android 12+), with their value types. */
    private fun vendorParameters(codec: MediaCodec): Map<String, Int> {
        if (Build.VERSION.SDK_INT < 31) return emptyMap()
        return try {
            codec.supportedVendorParameters.associateWith { name ->
                try {
                    codec.getParameterDescriptor(name)?.type ?: -1
                } catch (_: Exception) {
                    -1
                }
            }
        } catch (_: Exception) {
            emptyMap()
        }
    }

    private fun inputSize(width: Int, height: Int): Int =
        max(width * height, largestFrame + largestFrame / 2).coerceIn(MIN_INPUT, MAX_INPUT)

    private fun install(opened: Opened, name: String, number: Int, width: Int, height: Int, sized: Boolean) {
        val config = Configured(
            codec = number,
            width = if (sized) width else 0,
            height = if (sized) height else 0,
            maxWidth = if (sized) width else 0,
            maxHeight = if (sized) height else 0,
            adaptive = opened.adaptive,
        )
        lock.withLock { active = Active(opened.codec, name, ++epochs, config) }
        activeOperatingRate = opened.operatingRate
        fedSinceOutput.set(0)
        lastOutputAt.set(SystemClock.elapsedRealtime())
        Log.i(TAG, "decoding ${mimeOf(number)} ${width}x$height with ${name.ifEmpty { "the default decoder" }}")
        val software = name.isNotEmpty() && Decoders.softwareByName(name)
        decoding = Decoding(codecName(number), width, height, name.ifEmpty { "default" }, software)
    }

    /** The same decoder for a new stream of [shape]: flushed, a new epoch. False if it failed (then a new one). */
    private fun flush(current: Active, shape: StreamShape): Boolean = try {
        lock.withLock {
            current.codec.flush()
            active = Active(
                current.codec, current.name, ++epochs,
                current.config.copy(width = shape.width, height = shape.height),
            )
        }
        fedSinceOutput.set(0)
        lastOutputAt.set(SystemClock.elapsedRealtime())
        Log.i(TAG, "decoder ${current.name} flushed for ${shape.width}x${shape.height}")
        true
    } catch (e: Exception) {
        Log.w(TAG, "decoder ${current.name} could not be flushed: $e")
        false
    }

    private fun release() {
        val old = lock.withLock { active.also { active = null } } ?: return
        try {
            old.codec.stop()
        } catch (_: Exception) {
        }
        try {
            old.codec.release()
        } catch (_: Exception) {
        }
    }

    private fun queue(current: Active, buffer: ByteBuffer, length: Int, time90khz: Long, keyframe: Boolean) {
        val codec = current.codec
        try {
            // Waits for room rather than dropping the frame: a frame left out breaks the pictures after it.
            val since = SystemClock.elapsedRealtime()
            var index = codec.dequeueInputBuffer(INPUT_WAIT_US)
            while (index < 0) {
                if (!running || failedEpoch == current.epoch) return
                if (SystemClock.elapsedRealtime() - since > STUCK_MS) {
                    fail(current, Fault.Stuck)
                    return
                }
                index = codec.dequeueInputBuffer(INPUT_WAIT_US)
            }
            val input = codec.getInputBuffer(index)
            if (input == null || input.capacity() < length) {
                // Too large for its buffers: given back empty, and a decoder with larger ones is made.
                codec.queueInputBuffer(index, 0, 0, 0, 0)
                largestFrame = max(largestFrame, length)
                Log.w(TAG, "decoder ${current.name}: a frame of $length bytes did not fit its input buffer")
                fail(current, Fault.Stuck)
                return
            }
            buffer.position(0)
            buffer.limit(length)
            input.clear()
            input.put(buffer)
            buffer.clear()
            val presentationUs = time90khz * 100 / 9
            codec.queueInputBuffer(index, 0, length, presentationUs, 0)
            // When it went in, for the time to its picture (the figures' decode time).
            if (queuedAt.size > 256) queuedAt.clear()
            queuedAt[presentationUs] = SystemClock.elapsedRealtimeNanos()
        } catch (e: Exception) {
            val fault = classify(e)
            if (fault != null) {
                Log.w(TAG, "decoder ${current.name}: $e")
                fail(current, fault)
            } else {
                // A passing error: this frame is lost, so the pictures wait for a keyframe.
                waitingForKeyframe = true
                askKeyframe()
            }
            return
        }
        fedSinceOutput.incrementAndGet()
        if (keyframe) keyframeFedAt = SystemClock.elapsedRealtime()
    }

    /**
     * Frames go in, none come out. After a keyframe (and a few frames more): the decoder does not decode, a strike
     * against it. Otherwise it lost its pictures (references): a keyframe asked for and waited for.
     */
    private fun checkStall() {
        val current = active ?: return
        val now = SystemClock.elapsedRealtime()
        val since = lastOutputAt.get()
        if (now - since <= STALL_MS) return
        val fed = fedSinceOutput.get()
        val afterKeyframe = keyframeFedAt >= since
        if (afterKeyframe && fed >= NO_PICTURE_FRAMES) {
            Log.w(TAG, "decoder ${current.name}: a keyframe and ${fed - 1} frames more, no picture")
            fail(current, Fault.NoPicture)
        } else if (!afterKeyframe && fed >= STALL_FRAMES) {
            fedSinceOutput.set(0)
            lastOutputAt.set(now)
            waitingForKeyframe = true
            askKeyframe()
        }
    }

    /** [current] failed with [fault]: it goes, and the next keyframe makes the decoder its chain says. */
    private fun fail(current: Active, fault: Fault) {
        if (active !== current) return
        val now = SystemClock.elapsedRealtime()
        val chain = chains[current.config.codec]
        val step = chain?.fault(fault, now) ?: DecoderChain.Step.Same
        Log.w(TAG, "decoder ${current.name}: $fault; next: ${chain?.current ?: "?"} ($step)")
        // A fault at the highest operating rate: the next start of this decoder goes without it.
        if (activeOperatingRate && fault != Fault.Reclaimed) noOperatingRate.add(current.name)
        release()
        if (step == DecoderChain.Step.Wrapped) retryAt = now + RETRY_MS
        fedSinceOutput.set(0)
        lastOutputAt.set(now)
        waitingForKeyframe = true
        lastAskAt = 0
        askKeyframe()
    }

    // The output thread.

    private fun drainLoop() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_DISPLAY)
        val info = MediaCodec.BufferInfo()
        while (running) {
            val current = active
            if (current == null || current.epoch == failedEpoch) {
                SystemClock.sleep(2)
                continue
            }
            lock.withLock {
                if (active === current) drain(current, info)
            }
        }
    }

    /** Pictures out of [current] (holding [lock]): the newest of those ready shown, the others dropped. */
    private fun drain(current: Active, info: MediaCodec.BufferInfo) {
        val codec = current.codec
        try {
            var newest = codec.dequeueOutputBuffer(info, OUTPUT_WAIT_US)
            if (newest == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                reportSize(codec.outputFormat)
                return
            }
            if (newest < 0) return
            var changed = false
            while (true) {
                val next = codec.dequeueOutputBuffer(info, 0)
                if (next >= 0) {
                    // Superseded before it was shown.
                    codec.releaseOutputBuffer(newest, false)
                    newest = next
                    continue
                }
                changed = next == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED
                break
            }
            codec.releaseOutputBuffer(newest, true)
            queuedAt.remove(info.presentationTimeUs)?.let { at ->
                val ms = (SystemClock.elapsedRealtimeNanos() - at) / 1e6
                // Smoothed over about 16 pictures.
                decodeMs = if (decodeMs == 0.0) ms else decodeMs + (ms - decodeMs) / 16
            }
            framesShown++
            shownTotal++
            fedSinceOutput.set(0)
            lastOutputAt.set(SystemClock.elapsedRealtime())
            if (changed) reportSize(codec.outputFormat)
        } catch (e: Exception) {
            val fault = classify(e) ?: return
            Log.w(TAG, "decoder ${current.name} (output): $e")
            failedEpoch = current.epoch
            outputFault.set(current.epoch to fault)
        }
    }

    private fun reportSize(format: MediaFormat) {
        val width = if (format.containsKey("crop-right") && format.containsKey("crop-left")) {
            format.getInteger("crop-right") - format.getInteger("crop-left") + 1
        } else {
            format.getInteger(MediaFormat.KEY_WIDTH)
        }
        val height = if (format.containsKey("crop-bottom") && format.containsKey("crop-top")) {
            format.getInteger("crop-bottom") - format.getInteger("crop-top") + 1
        } else {
            format.getInteger(MediaFormat.KEY_HEIGHT)
        }
        if (width > 0 && height > 0) onSize(width, height)
    }

    /** What decodes the picture now, for the session's Network page. */
    data class Decoding(val codec: String, val width: Int, val height: Int, val decoder: String, val software: Boolean)

    companion object {
        private const val TAG = "Queqiao"

        /** The decoder of the session now (null before the first one starts). */
        @Volatile @JvmStatic var decoding: Decoding? = null

        /** From a frame going into the decoder to its picture shown, ms, smoothed (0 before the first picture). */
        @Volatile @JvmStatic var decodeMs = 0.0

        fun codecName(codec: Int): String = when (codec) {
            2 -> "H.265"
            1 -> "AV1"
            else -> "H.264"
        }
        /** A decoder that took this many frames and showed none for STALL_MS lost its pictures. */
        private const val STALL_FRAMES = 3
        /** A keyframe and this many frames in all with no picture for STALL_MS: the decoder does not decode. */
        private const val NO_PICTURE_FRAMES = 6
        private const val STALL_MS = 1000L
        /** No room for a frame this long: the decoder is stuck. */
        private const val STUCK_MS = 1000L
        private const val ASK_GAP_MS = 500L
        /** Every decoder failed: the pause before trying them again. */
        private const val RETRY_MS = 2000L
        private const val INPUT_WAIT_US = 10_000L
        /** The output thread's wait for a picture (it holds the lock that long at most). */
        private const val OUTPUT_WAIT_US = 5_000L
        private const val DEFAULT_WIDTH = 1920
        private const val DEFAULT_HEIGHT = 1080
        private const val MIN_INPUT = 1 shl 20
        private const val MAX_INPUT = 16 shl 20
        /** How much of a keyframe is read for its parameter sets (they come first). */
        private const val PROBE_BYTES = 16 * 1024

        /** Frames the decoders put out for showing since the app started (the tests read it). */
        @Volatile @JvmStatic var shownTotal = 0L

        fun mimeOf(codec: Int): String = when (codec) {
            2 -> MediaFormat.MIMETYPE_VIDEO_HEVC
            1 -> MediaFormat.MIMETYPE_VIDEO_AV1
            else -> MediaFormat.MIMETYPE_VIDEO_AVC
        }

        /** A codec exception's meaning here: null for a passing one (try again), else the fault. */
        private fun classify(e: Exception): Fault? {
            if (e is MediaCodec.CodecException) {
                if (e.isTransient) return null
                if (e.errorCode == MediaCodec.CodecException.ERROR_RECLAIMED) return Fault.Reclaimed
            }
            return Fault.CodecError
        }

        /** Whether an Annex B frame holds a keyframe: an IDR slice (H.264 type 5; H.265 types 16-21). */
        fun isKeyframe(buffer: ByteBuffer, length: Int, codec: Int): Boolean {
            var i = 0
            while (i + 3 < length) {
                if (buffer.get(i).toInt() == 0 && buffer.get(i + 1).toInt() == 0 && buffer.get(i + 2).toInt() == 1) {
                    val header = buffer.get(i + 3).toInt() and 0xFF
                    if (codec == 2) {
                        val type = (header shr 1) and 0x3F
                        if (type in 16..21) return true
                    } else if (codec == 0) {
                        if (header and 0x1F == 5) return true
                    } else {
                        return true
                    }
                    i += 3
                } else {
                    i++
                }
            }
            return false
        }
    }
}
