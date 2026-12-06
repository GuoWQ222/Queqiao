import AVFoundation

/// Keeps the app running in the background while files move with no session sound engine (a files-only session):
/// an audio engine that plays silence, mixed with other apps' sound, under the audio background mode (project.yml).
/// The picture session's own sound engine (AudioPlayer) does the same for itself. Without either, iOS gives a
/// background app about 30 s (the files' background task) before it stops it, and the transfer with it.
final class KeepAlive {
    static let shared = KeepAlive()

    private var engine: AVAudioEngine?
    private var observer: NSObjectProtocol?
    /// The audio session and the engine are started and stopped here, in order, off the main thread (as AudioPlayer).
    private let setup = DispatchQueue(label: "queqiao-keep-alive")

    /// Silence playing (`on`), or not.
    func hold(_ on: Bool) {
        if on == (engine != nil) { return }
        if on {
            let engine = AVAudioEngine()
            self.engine = engine
            setup.async {
                let session = AVAudioSession.sharedInstance()
                try? session.setCategory(.playback, options: [.mixWithOthers])
                try? session.setActive(true)
                // The mixer connected to the output with nothing playing into it: the output runs, rendering silence.
                _ = engine.mainMixerNode
                engine.mainMixerNode.outputVolume = 0
                try? engine.start()
            }
            // A call or Siri stops it: it starts again after.
            observer = NotificationCenter.default.addObserver(
                forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] note in
                let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
                guard raw.flatMap(AVAudioSession.InterruptionType.init) == .ended, let self,
                      let engine = self.engine else { return }
                self.setup.async {
                    guard !engine.isRunning else { return }
                    try? AVAudioSession.sharedInstance().setActive(true)
                    try? engine.start()
                }
            }
        } else {
            if let observer { NotificationCenter.default.removeObserver(observer) }
            observer = nil
            if let engine { setup.async { engine.stop() } }
            engine = nil
        }
    }
}
