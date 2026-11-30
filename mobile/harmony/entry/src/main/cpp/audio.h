// The PC's sound: samples from the core's jitter buffer (crates/queqiao-mobile/src/jitter.rs: packets put back in
// order, losses made up by libopus, the delay kept to what the network's jitter needs and held against the clocks'
// drift) played by an OHAudio renderer in its low-latency (fast) mode, as the Android app plays them through a
// low-latency AudioTrack. The renderer asks for samples on its own thread (its write callback), which takes them from
// the core as asked (qq_pull_audio), so the output's own buffer paces it.
//
// While no sound comes (the PC is silent and sends nothing, or the app is away and the session paused) the renderer
// is paused; a watching thread asks the core every 10 ms and starts it again when sound comes. A renderer whose output
// changed (headphones, Bluetooth: the fast path and its buffer differ) is built again; one another app's sound
// interrupted waits for the system's word to go on.
#pragma once

#include <atomic>
#include <mutex>
#include <thread>

#include <ohaudio/native_audiorenderer.h>
#include <ohaudio/native_audiostreambuilder.h>

#include "queqiao_mobile.h"

namespace queqiao {

class AudioPlayer {
public:
    explicit AudioPlayer(QqCore *core);
    ~AudioPlayer();
    AudioPlayer(const AudioPlayer &) = delete;
    AudioPlayer &operator=(const AudioPlayer &) = delete;

    // Nothing heard on the phone; the samples are still taken (and silence played), so the delay stays right.
    void SetMuted(bool muted) { muted_ = muted; }

    // The renderer's callbacks (its threads).
    int32_t OnWrite(void *buffer, int32_t length);
    void OnInterrupt(OH_AudioInterrupt_ForceType type, OH_AudioInterrupt_Hint hint);
    void OnError();
    void OnDeviceChange();

private:
    enum class State { Closed, Playing, Paused, Interrupted };

    void Run();
    bool Open();
    void Close();

    QqCore *core_;
    std::atomic<bool> running_{true};
    std::atomic<bool> muted_{false};
    // The write callback found the sound idle (the core said so): the watcher pauses the renderer.
    std::atomic<bool> idle_{false};
    std::atomic<bool> rebuild_{false};
    std::atomic<bool> resume_{false};
    std::atomic<bool> interrupted_{false};
    std::mutex lock_;
    OH_AudioRenderer *renderer_ = nullptr;
    State state_ = State::Closed;
    std::thread watcher_;
};

} // namespace queqiao
