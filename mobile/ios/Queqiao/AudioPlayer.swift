import AVFoundation

/// The PC's sound: the core decodes each Opus packet (libopus, qq_next_audio_pcm); AVAudioEngine plays the samples.
/// At most about 200 ms waits to be played: later packets are dropped rather than let the delay grow.
///
/// The engine runs for the whole session, sound or not (silence when there is none): with the audio background mode
/// (project.yml) that keeps the app, and so the session, running while it is in the background. An interruption (a
/// call, Siri) or a new output (headphones) stops it: it starts again after.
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
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: nil,
                                            queue: .main) { [weak self] note in
            let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            if raw.flatMap(AVAudioSession.InterruptionType.init) == .ended { self?.restart() }
        })
        observers.append(center.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine,
                                            queue: .main) { [weak self] _ in self?.restart() })
        observers.append(center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: nil,
                                            queue: .main) { [weak self] _ in self?.restart() })
    }

    /// The engine running again (after an interruption or a change of output), while the session lasts.
    private func restart() {
        setup.async { [self] in
            guard running else { return }
            try? AVAudioSession.sharedInstance().setActive(true)
            if !engine.isRunning { try? engine.start() }
            node.play()
        }
    }

    func stop() {
        running = false
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        setup.async { [engine, node] in
            node.stop()
            engine.stop()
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
