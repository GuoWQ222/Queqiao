package com.queqiao.app

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRouting
import android.media.AudioTrack
import android.os.Process
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread

/**
 * The PC's sound: samples from the core's jitter buffer (crates/queqiao-mobile/src/jitter.rs: packets put back in
 * order, losses made up by libopus, the delay kept to what the network's jitter needs and held against the clocks'
 * drift) played through a low-latency AudioTrack. One thread takes 5 ms at a time and blocks writing it, so the
 * track's small buffer paces it. The track is built again when the sound's output changes (headphones, Bluetooth):
 * the fast path and the buffer the output takes differ. While no sound comes (the PC is silent and sends nothing, or
 * the app is away and the session paused) the track is paused.
 */
class AudioPlayer(private val handle: Long) {
    @Volatile private var running = true

    /** Nothing heard on the phone; the samples are still taken (and silence written), so the delay stays right. */
    @Volatile var muted = false

    /** Set on the main thread when the track's output changed: the sound thread builds a new track. */
    @Volatile private var outputChanged = false

    private val worker = thread(name = "queqiao-audio", isDaemon = true) { run() }

    fun stop() {
        running = false
        worker.join(1000)
    }

    private fun run() {
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
        } catch (_: Exception) {
        }
        val bytes = PlaybackPlan.CHUNK_FRAMES * PlaybackPlan.FRAME_BYTES
        val samples = ByteBuffer.allocateDirect(bytes).order(ByteOrder.nativeOrder())
        val silence = ByteBuffer.allocateDirect(bytes).order(ByteOrder.nativeOrder())
        var output: Output? = null
        try {
            while (running) {
                val sound = Core.pullAudio(handle, samples, PlaybackPlan.CHUNK_FRAMES)
                if (sound < 0) break
                if (sound == 0) {
                    output?.pause()
                    Thread.sleep(PlaybackPlan.IDLE_POLL_MS)
                    continue
                }
                if (output != null && outputChanged) {
                    output.release()
                    output = null
                }
                if (output == null) {
                    outputChanged = false
                    output = Output.open { outputChanged = true }
                    if (output == null) {
                        Thread.sleep(PlaybackPlan.RETRY_MS)
                        continue
                    }
                }
                if (!output.write(if (muted) silence else samples, bytes)) {
                    // The track died (its output went away): a new one with the next samples.
                    output.release()
                    output = null
                }
            }
        } finally {
            output?.release()
        }
    }

    /** One AudioTrack on the output media goes to, built for it; [changed] is called when that output changes. */
    private class Output(private val track: AudioTrack, private val minFrames: Int, changed: () -> Unit) {
        /** The output device's ID (0: not known yet). */
        @Volatile private var device = 0
        private var underruns = 0
        private var playing = false
        private val routing = AudioRouting.OnRoutingChangedListener { router ->
            val id = router.routedDevice?.id ?: 0
            if (device != 0 && id != 0 && id != device) changed()
            if (id != 0) device = id
        }

        init {
            // Called on the main thread.
            track.addOnRoutingChangedListener(routing, null)
        }

        /** Writes [bytes] of [data], blocking until the track took them all; false if the track is gone. */
        fun write(data: ByteBuffer, bytes: Int): Boolean {
            if (!playing) {
                track.play()
                playing = true
                if (device == 0) device = track.routedDevice?.id ?: 0
            }
            data.clear()
            if (track.write(data, bytes, AudioTrack.WRITE_BLOCKING) < 0) return false
            // The output ran dry: a little more buffer (and latency) from now on.
            val count = track.underrunCount
            if (count > underruns) {
                underruns = count
                track.setBufferSizeInFrames(
                    PlaybackPlan.grown(track.bufferSizeInFrames, minFrames, track.bufferCapacityInFrames),
                )
            }
            return true
        }

        fun pause() {
            if (!playing) return
            track.pause()
            track.flush()
            playing = false
        }

        fun release() {
            track.removeOnRoutingChangedListener(routing)
            track.release()
        }

        companion object {
            fun open(changed: () -> Unit): Output? {
                val minBytes = AudioTrack.getMinBufferSize(
                    PlaybackPlan.RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT,
                )
                if (minBytes <= 0) return null
                val track = try {
                    AudioTrack.Builder()
                        .setAudioAttributes(
                            AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                                .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE).build(),
                        )
                        .setAudioFormat(
                            AudioFormat.Builder().setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                                .setSampleRate(PlaybackPlan.RATE)
                                .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO).build(),
                        )
                        .setBufferSizeInBytes(PlaybackPlan.capacityBytes(minBytes))
                        .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                        .setTransferMode(AudioTrack.MODE_STREAM)
                        .build()
                } catch (_: Exception) {
                    return null
                }
                if (track.state != AudioTrack.STATE_INITIALIZED) {
                    track.release()
                    return null
                }
                track.setBufferSizeInFrames(PlaybackPlan.startFrames(minBytes, track.bufferCapacityInFrames))
                return Output(track, minBytes / PlaybackPlan.FRAME_BYTES, changed)
            }
        }
    }
}

/** The sound output's numbers, apart from Android's classes (tested on the JVM). */
internal object PlaybackPlan {
    const val RATE = 48000

    /** 16-bit stereo. */
    const val FRAME_BYTES = 4

    /** Taken from the core and written at a time: 5 ms. */
    const val CHUNK_FRAMES = 240

    /** While no sound comes, how often the core is asked again. */
    const val IDLE_POLL_MS = 10L

    /** A track that would not build is tried again after this. */
    const val RETRY_MS = 500L

    /** The track's buffer: three times the least the output takes (and at least a chunk's), room to grow into. */
    fun capacityBytes(minBytes: Int): Int = 3 * minBytes.coerceAtLeast(CHUNK_FRAMES * FRAME_BYTES)

    /** The part of it used at first: twice the least (at least two chunks), within the capacity the track got. */
    fun startFrames(minBytes: Int, capacityFrames: Int): Int =
        (2 * minBytes / FRAME_BYTES).coerceAtLeast(2 * CHUNK_FRAMES).coerceAtMost(capacityFrames)

    /** After an underrun: one least size more, up to the capacity. */
    fun grown(currentFrames: Int, minFrames: Int, capacityFrames: Int): Int =
        (currentFrames + minFrames).coerceAtMost(capacityFrames)
}
