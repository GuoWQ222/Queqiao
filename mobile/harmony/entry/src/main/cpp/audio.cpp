// See audio.h.
#include "audio.h"

#include <chrono>
#include <cstring>
#include <vector>

#include "log.h"

namespace queqiao {
namespace {

constexpr int32_t RATE = 48000;
constexpr int32_t CHANNELS = 2;
// 16-bit stereo.
constexpr int32_t FRAME_BYTES = 4;
// Taken from the core at a time while the renderer is paused: 5 ms.
constexpr size_t CHUNK_FRAMES = 240;
// While no sound comes, how often the core is asked again.
constexpr auto IDLE_POLL = std::chrono::milliseconds(10);
// A renderer that would not build is tried again after this.
constexpr auto RETRY = std::chrono::milliseconds(500);

int32_t OnWriteThunk(OH_AudioRenderer *, void *user, void *buffer, int32_t length)
{
    return static_cast<AudioPlayer *>(user)->OnWrite(buffer, length);
}

int32_t OnStreamEventThunk(OH_AudioRenderer *, void *, OH_AudioStream_Event)
{
    return 0;
}

int32_t OnInterruptThunk(OH_AudioRenderer *, void *user, OH_AudioInterrupt_ForceType type, OH_AudioInterrupt_Hint hint)
{
    static_cast<AudioPlayer *>(user)->OnInterrupt(type, hint);
    return 0;
}

int32_t OnErrorThunk(OH_AudioRenderer *, void *user, OH_AudioStream_Result)
{
    static_cast<AudioPlayer *>(user)->OnError();
    return 0;
}

void OnDeviceChangeThunk(OH_AudioRenderer *, void *user, OH_AudioStream_DeviceChangeReason)
{
    static_cast<AudioPlayer *>(user)->OnDeviceChange();
}

} // namespace

AudioPlayer::AudioPlayer(QqCore *core) : core_(core)
{
    watcher_ = std::thread([this] { Run(); });
}

AudioPlayer::~AudioPlayer()
{
    running_ = false;
    if (watcher_.joinable()) {
        watcher_.join();
    }
    Close();
}

int32_t AudioPlayer::OnWrite(void *buffer, int32_t length)
{
    size_t frames = static_cast<size_t>(length / FRAME_BYTES);
    int32_t sound = qq_pull_audio(core_, static_cast<int16_t *>(buffer), frames);
    if (sound <= 0) {
        idle_ = true;
    }
    if (sound < 0 || muted_) {
        std::memset(buffer, 0, static_cast<size_t>(length));
    }
    return 0;
}

void AudioPlayer::OnInterrupt(OH_AudioInterrupt_ForceType, OH_AudioInterrupt_Hint hint)
{
    switch (hint) {
        case AUDIOSTREAM_INTERRUPT_HINT_PAUSE:
        case AUDIOSTREAM_INTERRUPT_HINT_STOP:
            // Another app's sound (a call): the system paused us; we wait for its word.
            interrupted_ = true;
            break;
        case AUDIOSTREAM_INTERRUPT_HINT_RESUME:
            interrupted_ = false;
            resume_ = true;
            break;
        default:
            break;
    }
}

void AudioPlayer::OnError()
{
    rebuild_ = true;
}

void AudioPlayer::OnDeviceChange()
{
    rebuild_ = true;
}

bool AudioPlayer::Open()
{
    for (OH_AudioStream_LatencyMode mode : {AUDIOSTREAM_LATENCY_MODE_FAST, AUDIOSTREAM_LATENCY_MODE_NORMAL}) {
        OH_AudioStreamBuilder *builder = nullptr;
        if (OH_AudioStreamBuilder_Create(&builder, AUDIOSTREAM_TYPE_RENDERER) != AUDIOSTREAM_SUCCESS) {
            return false;
        }
        OH_AudioStreamBuilder_SetSamplingRate(builder, RATE);
        OH_AudioStreamBuilder_SetChannelCount(builder, CHANNELS);
        OH_AudioStreamBuilder_SetSampleFormat(builder, AUDIOSTREAM_SAMPLE_S16LE);
        OH_AudioStreamBuilder_SetEncodingType(builder, AUDIOSTREAM_ENCODING_TYPE_RAW);
        OH_AudioStreamBuilder_SetRendererInfo(builder, AUDIOSTREAM_USAGE_MOVIE);
        OH_AudioStreamBuilder_SetLatencyMode(builder, mode);
        OH_AudioRenderer_Callbacks callbacks{};
        callbacks.OH_AudioRenderer_OnWriteData = OnWriteThunk;
        callbacks.OH_AudioRenderer_OnStreamEvent = OnStreamEventThunk;
        callbacks.OH_AudioRenderer_OnInterruptEvent = OnInterruptThunk;
        callbacks.OH_AudioRenderer_OnError = OnErrorThunk;
        OH_AudioStreamBuilder_SetRendererCallback(builder, callbacks, this);
        OH_AudioStreamBuilder_SetRendererOutputDeviceChangeCallback(builder, OnDeviceChangeThunk, this);
        OH_AudioRenderer *renderer = nullptr;
        OH_AudioStream_Result made = OH_AudioStreamBuilder_GenerateRenderer(builder, &renderer);
        OH_AudioStreamBuilder_Destroy(builder);
        if (made == AUDIOSTREAM_SUCCESS && renderer != nullptr) {
            std::lock_guard<std::mutex> guard(lock_);
            renderer_ = renderer;
            state_ = State::Paused;
            QLOGI("sound: a renderer at 48 kHz, %{public}s latency",
                  mode == AUDIOSTREAM_LATENCY_MODE_FAST ? "low" : "normal");
            return true;
        }
        QLOGW("sound: no renderer in mode %{public}d (%{public}d)", static_cast<int>(mode), static_cast<int>(made));
    }
    return false;
}

void AudioPlayer::Close()
{
    std::lock_guard<std::mutex> guard(lock_);
    if (renderer_ != nullptr) {
        OH_AudioRenderer_Stop(renderer_);
        OH_AudioRenderer_Release(renderer_);
        renderer_ = nullptr;
    }
    state_ = State::Closed;
}

void AudioPlayer::Run()
{
    std::vector<int16_t> samples(CHUNK_FRAMES * CHANNELS);
    while (running_) {
        if (rebuild_.exchange(false)) {
            Close();
        }
        State state;
        {
            std::lock_guard<std::mutex> guard(lock_);
            state = state_;
        }
        if (state == State::Playing) {
            // The callback takes the samples; this only pauses the renderer once the sound has been idle a while.
            if (idle_.exchange(false)) {
                std::lock_guard<std::mutex> guard(lock_);
                if (renderer_ != nullptr) {
                    OH_AudioRenderer_Pause(renderer_);
                    OH_AudioRenderer_Flush(renderer_);
                }
                state_ = State::Paused;
            } else if (interrupted_) {
                std::lock_guard<std::mutex> guard(lock_);
                state_ = State::Interrupted;
            }
            std::this_thread::sleep_for(IDLE_POLL);
            continue;
        }
        if (state == State::Interrupted && interrupted_ && !resume_) {
            // Taken from the core all the same, so its delay stays right for when the sound goes on.
            qq_pull_audio(core_, samples.data(), CHUNK_FRAMES);
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
            continue;
        }
        resume_ = false;
        int32_t sound = qq_pull_audio(core_, samples.data(), CHUNK_FRAMES);
        if (sound < 0) {
            break;
        }
        if (sound == 0) {
            std::this_thread::sleep_for(IDLE_POLL);
            continue;
        }
        if (state == State::Closed && !Open()) {
            std::this_thread::sleep_for(RETRY);
            continue;
        }
        std::lock_guard<std::mutex> guard(lock_);
        if (renderer_ != nullptr) {
            idle_ = false;
            if (OH_AudioRenderer_Start(renderer_) == AUDIOSTREAM_SUCCESS) {
                state_ = State::Playing;
            } else {
                rebuild_ = true;
            }
        }
    }
}

} // namespace queqiao
