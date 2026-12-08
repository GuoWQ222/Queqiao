import AVFoundation
import UIKit

/// The PC's sound: the core decodes each Opus packet (libopus, qq_next_audio_pcm); AVAudioEngine plays the samples.
/// At most about 200 ms waits to be played: later packets are dropped rather than let the delay grow.
///
/// The engine runs for the whole session, sound or not (silence when there is none): with the audio background mode
/// (project.yml) that keeps the app, and so the session, running while it is in the background. An interruption (a
/// call, Siri) or a new output (headphones) stops it: it starts again after.
///
/// It also records the phone's microphone for the PC while the core says so (`microphone`): the same engine then
/// records and plays as a call does (iOS's voice processing), so the PC's sound from the phone's speaker is taken out
/// of what the microphone hears and does not go back to the PC. Its pieces (about 100 ms each) go to the core,
/// which encodes and sends them (qq_microphone_pcm).
final class AudioPlayer {
    private let engine = AVAudioEngine()
    private let node = AVAudioPlayerNode()
    private let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
    private var running = true
    private let lock = NSLock()
    private var queued = 0
    var muted = false
    private var observers: [NSObjectProtocol] = []
    /// The audio session and the engine are started and stopped here, in order: activating the session may take a
    /// while, which iOS warns against on the main thread.
    private let setup = DispatchQueue(label: "queqiao-audio-session")
    /// The microphone is wanted (the core's "record"), and is recorded now; it could not start since it was last
    /// wanted (said once, tried again only when the app comes back or a call ends): all only on `setup`.
    private var recordWanted = false
    private var recording = false
    private var recordFailed = false

    init() {
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        setup.async { [engine, node] in
            let session = AVAudioSession.sharedInstance()
            try? session.setCategory(.playback, options: [.mixWithOthers])
            try? session.setActive(true)
            try? engine.start()
            node.play()
        }
        let thread = Thread { [weak self] in self?.run() }
        thread.name = "queqiao-audio"
        thread.qualityOfService = .userInteractive
        thread.start()
        let center = NotificationCenter.default
        // Back in front: a microphone that could not start out of sight starts now.
        observers.append(center.addObserver(forName: UIApplication.willEnterForegroundNotification, object: nil,
                                            queue: .main) { [weak self] _ in self?.restart(retry: true) })
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: nil,
                                            queue: .main) { [weak self] note in
            let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            if raw.flatMap(AVAudioSession.InterruptionType.init) == .ended { self?.restart(retry: true) }
        })
        observers.append(center.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine,
                                            queue: .main) { [weak self] _ in self?.restart() })
        observers.append(center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: nil,
                                            queue: .main) { [weak self] _ in self?.restart() })
    }

    /// The engine running again (after an interruption or a change of output), while the session lasts. `retry`
    /// (the app back in front, a call over): a microphone that could not start is tried again.
    private func restart(retry: Bool = false) {
        setup.async { [self] in
            guard running else { return }
            if recordWanted != recording && (retry || !recordFailed) {
                record(recordWanted)
                return
            }
            try? AVAudioSession.sharedInstance().setActive(true)
            if !engine.isRunning { try? engine.start() }
            node.play()
        }
    }

    /// Records the phone's microphone for the PC (`on`), or stops: as the core says ("record").
    func microphone(_ on: Bool) {
        setup.async { [self] in
            if on != recordWanted { recordFailed = false }
            recordWanted = on
            guard running, on != recording else { return }
            record(on)
        }
    }

    /// On `setup`: the session and the engine as a call's (play and record, voice processing) and the microphone's
    /// pieces to the core, or back to playing only.
    private func record(_ on: Bool) {
        let session = AVAudioSession.sharedInstance()
        let input = engine.inputNode
        engine.stop()
        if recording {
            input.removeTap(onBus: 0)
            recording = false
        }
        if on {
            do {
                try session.setCategory(.playAndRecord, mode: .voiceChat,
                                        options: [.defaultToSpeaker, .allowBluetooth, .allowBluetoothA2DP, .mixWithOthers])
                try? session.setPreferredIOBufferDuration(0.01)
                try session.setActive(true)
                try input.setVoiceProcessingEnabled(true)
                if #available(iOS 17.0, *) {
                    // Other apps' sound as loud as it was (iOS lowers it during a call otherwise).
                    input.voiceProcessingOtherAudioDuckingConfiguration =
                        AVAudioVoiceProcessingOtherAudioDuckingConfiguration(enableAdvancedDucking: false, duckingLevel: .min)
                }
                let format = input.outputFormat(forBus: 0)
                let rate = UInt32(format.sampleRate.rounded())
                guard format.channelCount > 0, (8_000...192_000).contains(rate) else { throw RecordError.format }
                input.installTap(onBus: 0, bufferSize: AVAudioFrameCount(rate / 100), format: format) { buffer, _ in
                    // The first channel (voice processing gives one; some phones more, the same voice).
                    guard let channels = buffer.floatChannelData, buffer.frameLength > 0 else { return }
                    _ = qq_microphone_pcm(Engine.shared.core, channels[0], Int(buffer.frameLength), rate)
                }
                recording = true
                engine.prepare()
                try engine.start()
                node.play()
                recordFailed = false
                return
            } catch {
                // Not now (iOS refuses to start recording for an app out of sight, the microphone taken by a call):
                // playing only, and again when the engine restarts or the app comes back.
                if recording {
                    input.removeTap(onBus: 0)
                    recording = false
                }
                if !recordFailed {
                    recordFailed = true
                    DispatchQueue.main.async {
                        Engine.shared.say(NSLocalizedString(
                            "This phone's microphone cannot be recorded now (another app may be using it).", comment: ""))
                    }
                }
            }
        }
        try? input.setVoiceProcessingEnabled(false)
        try? session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
        try? session.setActive(true)
        engine.prepare()
        try? engine.start()
        node.play()
    }

    private enum RecordError: Error { case format }

    func stop() {
        running = false
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        setup.async { [self] in
            node.stop()
            engine.stop()
            if recording {
                engine.inputNode.removeTap(onBus: 0)
                recording = false
                try? engine.inputNode.setVoiceProcessingEnabled(false)
                try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .default, options: [.mixWithOthers])
            }
        }
    }

    private func run() {
        let capacity = 5760 * 2
        let pcm = UnsafeMutablePointer<Float>.allocate(capacity: capacity)
        defer { pcm.deallocate() }
        var time: UInt64 = 0
        while running {
            let samples = qq_next_audio_pcm(Engine.shared.core, 20, pcm, capacity, &time)
            guard samples > 0, !muted else { continue }
            lock.lock()
            let waiting = queued
            lock.unlock()
            if waiting >= 20 { continue } // ~200 ms behind: catch up.
            guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(samples)),
                  let channels = buffer.floatChannelData else { continue }
            buffer.frameLength = AVAudioFrameCount(samples)
            for i in 0..<samples {
                channels[0][i] = pcm[2 * i]
                channels[1][i] = pcm[2 * i + 1]
            }
            lock.lock()
            queued += 1
            lock.unlock()
            node.scheduleBuffer(buffer) { [weak self] in
                guard let self else { return }
                self.lock.lock()
                self.queued -= 1
                self.lock.unlock()
            }
        }
    }
}

/// Whether Queqiao may use the phone's microphone, and asking for it (the system asks the person the first time only).
enum MicrophonePermission {
    static var granted: Bool {
        if #available(iOS 17.0, *) { return AVAudioApplication.shared.recordPermission == .granted }
        return AVAudioSession.sharedInstance().recordPermission == .granted
    }

    /// The person's answer (at once when they gave it before), on the main thread.
    static func ask(_ done: @escaping (Bool) -> Void) {
        let answer: (Bool) -> Void = { granted in DispatchQueue.main.async { done(granted) } }
        if #available(iOS 17.0, *) {
            AVAudioApplication.requestRecordPermission(completionHandler: answer)
        } else {
            AVAudioSession.sharedInstance().requestRecordPermission(answer)
        }
    }
}
