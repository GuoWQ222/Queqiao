package com.queqiao.app

import java.nio.ByteBuffer

/** The Rust core (crates/queqiao-mobile, libqueqiao_mobile.so): its native methods (android.rs). */
object Core {
    init {
        System.loadLibrary("queqiao_mobile")
    }

    /** Starts the core: [folder] for this device's files, [deviceName] as the device list shows the phone. */
    @JvmStatic external fun start(folder: String, deviceName: String): Long

    @JvmStatic external fun stop(handle: Long)

    /** A complete invitation as "id/code", or null for an ordinary edit. */
    @JvmStatic external fun parseInvitation(text: String): String?

    /** A command as JSON (see Core::command in the core); false if it is not understood. */
    @JvmStatic external fun command(handle: Long, json: String): Boolean

    /** The next event as JSON, or null when none came within [timeoutMs]. */
    @JvmStatic external fun nextEvent(handle: Long, timeoutMs: Int): String?

    /**
     * The next frame (Annex B) into [out] (direct): its length, 0 if none came, minus its length if [out] is too
     * small. [info]: codec (0 H.264, 1 AV1, 2 H.265), after a loss (0/1), time in 90 kHz units.
     */
    @JvmStatic external fun nextFrame(handle: Long, timeoutMs: Int, out: ByteBuffer, info: LongArray): Int
    @JvmStatic external fun videoDecoded(handle: Long, micros: Int, delayed: Boolean)

    /** The next Opus packet into [out]: as [nextFrame]; time[0] in 48 kHz units. */
    @JvmStatic external fun nextAudio(handle: Long, timeoutMs: Int, out: ByteBuffer, time: LongArray): Int

    /**
     * The PC's sound from the core's jitter buffer: [frames] stereo frames of 16-bit samples (48 kHz, native byte
     * order) into [out] (direct), always all of them (made up or silent where nothing came). 1 while sound plays, 0
     * when it has been idle a while (nothing came, or the session paused), -1 if [out] is too small.
     */
    @JvmStatic external fun pullAudio(handle: Long, out: ByteBuffer, frames: Int): Int

    /**
     * What the app recorded of the phone's microphone: [frames] mono 16-bit samples (native byte order) at [rate] Hz in
     * [pcm] (direct). True while the phone records for the PC (the "microphone" event's "record"); false when it does
     * not (the recorder stops when the event says so).
     */
    @JvmStatic external fun microphone(handle: Long, pcm: ByteBuffer, frames: Int, rate: Int): Boolean

    /** The update feed's address: the APK's manifest is the feed and its name (Updates.kt), its signature beside it. */
    @JvmStatic external fun updateFeed(): String

    /**
     * The APK's [manifest] (its exact bytes) and [signature] (hex) checked as the desktops check theirs, for the app
     * at version [current] that has seen manifests published up to [newestSeen] (Unix seconds). JSON: {"offer":
     * {version, installer, size, sha256, notes, published, url}, "published"} for a later version, {"latest": true,
     * "published"} when up to date, {"error"} when refused.
     */
    @JvmStatic external fun checkUpdate(manifest: ByteArray, signature: String, current: String, newestSeen: Long): String
}
