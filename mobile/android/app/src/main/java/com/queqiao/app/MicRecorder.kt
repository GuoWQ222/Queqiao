package com.queqiao.app

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.AudioEffect
import android.media.audiofx.AutomaticGainControl
import android.media.audiofx.NoiseSuppressor
import android.os.Process
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

/**
 * The phone's microphone for the PC (the core's microphone.rs): recorded while the core says so (its "microphone"
 * event's "record": a program on that PC records from the virtual microphone Queqiao plays into) and handed to the
 * core 10 ms at a time, which encodes and sends it. Recorded as calls are (VOICE_COMMUNICATION, with the phone's echo
 * canceller, noise suppressor and gain control where it has them), so the PC's own sound from the phone's speaker
 * does not go back to the PC. [problem] is called (on the recording thread) with what to tell the person when the
 * microphone cannot be recorded.
 */
class MicRecorder(
    private val handle: Long,
    private val context: Context,
    private val problem: (Int) -> Unit,
) {
    /** The recording going on (its number), 0 for none: a recording that ended by itself leaves it 0 again. */
    private val current = AtomicInteger(0)
    private var started = 0
    private var worker: Thread? = null

    /** Records ([on]) or stops; again and again as the core says, each start a new recording. */
    @Synchronized
    fun record(on: Boolean) {
        if (on == (current.get() != 0)) return
        if (on) {
            started += 1
            val mine = started
            current.set(mine)
            worker = thread(name = "queqiao-microphone", isDaemon = true) {
                try {
                    run(mine)
                } finally {
                    current.compareAndSet(mine, 0)
                }
            }
        } else {
            current.set(0)
            worker?.join(500)
            worker = null
        }
    }

    private fun run(mine: Int) {
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        } catch (_: Exception) {
        }
        if (!granted(context)) {
            problem(R.string.mic_no_permission)
            return
        }
        val record = open()
        if (record == null) {
            problem(R.string.mic_unavailable)
            return
        }
        val effects = listOfNotNull(
            effect(AcousticEchoCanceler.isAvailable()) { AcousticEchoCanceler.create(record.audioSessionId) },
            effect(NoiseSuppressor.isAvailable()) { NoiseSuppressor.create(record.audioSessionId) },
            effect(AutomaticGainControl.isAvailable()) { AutomaticGainControl.create(record.audioSessionId) },
        )
        val rate = record.sampleRate
        val frames = rate / 100
        val buffer = ByteBuffer.allocateDirect(frames * 2).order(ByteOrder.nativeOrder())
        try {
            record.startRecording()
            if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                problem(R.string.mic_unavailable)
                return
            }
            while (current.get() == mine) {
                buffer.clear()
                val bytes = record.read(buffer, frames * 2, AudioRecord.READ_BLOCKING)
                if (bytes < 0) {
                    problem(R.string.mic_unavailable)
                    break
                }
                if (bytes > 0) Core.microphone(handle, buffer, bytes / 2, rate)
            }
        } catch (_: Exception) {
            problem(R.string.mic_unavailable)
        } finally {
            try {
                record.stop()
            } catch (_: Exception) {
            }
            effects.forEach { it.release() }
            record.release()
        }
    }

    /** The microphone opened for a call's voice: 48 kHz where it takes it, else 16 or 44.1 kHz (the core takes any). */
    @SuppressLint("MissingPermission") // Checked by run() just before, and here again.
    private fun open(): AudioRecord? {
        if (!granted(context)) return null
        for (rate in RATES) {
            val least = AudioRecord.getMinBufferSize(rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
            if (least <= 0) continue
            val record = try {
                AudioRecord(
                    MediaRecorder.AudioSource.VOICE_COMMUNICATION, rate, AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT, maxOf(least, rate / 100 * 2 * 4),
                )
            } catch (_: Exception) {
                null
            } ?: continue
            if (record.state == AudioRecord.STATE_INITIALIZED) return record
            record.release()
        }
        return null
    }

    /** An effect on the recording, on, where the phone has it. */
    private fun effect(available: Boolean, make: () -> AudioEffect?): AudioEffect? {
        if (!available) return null
        return try {
            make()?.also { it.enabled = true }
        } catch (_: Exception) {
            null
        }
    }

    companion object {
        private val RATES = intArrayOf(48000, 16000, 44100)

        /** Whether the person let Queqiao use the microphone. */
        fun granted(context: Context): Boolean =
            context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
    }
}
