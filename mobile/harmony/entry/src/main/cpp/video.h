// The session's picture, decoded: frames from the core into HarmonyOS's video decoder (the AVCodec kit's
// OH_VideoDecoder, hardware first), which renders straight onto the XComponent's surface. As the Android app's
// VideoDecoder.kt:
//
// - The decoder is chosen in turn: the hardware decoder the AVCodec kit lists for the codec, then the system's default
//   for it, then its software one; one that cannot start is left at once, one that fails twice within 30 s for the
//   next ([Chain]). Past the last, after a pause, from the first again.
// - It is set up for the stream's size from the keyframe's parameter set (SPS/PPS, and VPS for H.265, stay in the
//   Annex B frame and go into the decoder with it), with the low-latency setting where the decoder takes it (else
//   plain). Another codec or another size at a keyframe: a new decoder.
// - The PCs send keyframes only when asked, so this asks the core for one ({"keyframe": {}}, at most every 500 ms):
//   while it waits for one (the start, after a loss, after a new decoder) and when frames go in but no picture comes
//   out (a stall).
// - A feeder submits encoded frames. A presentation thread returns old decoded buffers and renders the newest
//   one. The codec callbacks only report the available input and output buffers.
//
// The picture's size and what decodes it go to the app as events ({"video_size": ...}, {"decoding": ...}).
#pragma once

#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <functional>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include <multimedia/player_framework/native_avbuffer.h>
#include <multimedia/player_framework/native_avcodec_base.h>
#include <native_window/external_window.h>

#include "queqiao_mobile.h"
#include "stream_shape.h"

namespace queqiao {

// Sends an event to the app (JSON, on its main thread).
using EventSink = std::function<void(std::string)>;

// Why a decoder is given up on, or started again.
enum class Fault { StartFailed, CodecError, NoPicture, Stuck };

// The decoders tried in turn for one codec (by name; empty: the system's default for the codec) and when to move on.
class Chain {
public:
    enum class Step { Same, Next, Wrapped };
    explicit Chain(std::vector<std::string> names) : names_(std::move(names)) {}
    const std::string *Current() const { return level_ < names_.size() ? &names_[level_] : nullptr; }
    size_t Size() const { return names_.size(); }
    Step OnFault(Fault fault, int64_t nowMs);

private:
    Step Next();
    std::vector<std::string> names_;
    size_t level_ = 0;
    std::vector<int64_t> strikes_;
};

class VideoDecoder {
public:
    VideoDecoder(QqCore *core, OHNativeWindow *window, EventSink sink);
    ~VideoDecoder();
    void Stop();
    VideoDecoder(const VideoDecoder &) = delete;
    VideoDecoder &operator=(const VideoDecoder &) = delete;

    // What decodes the picture now, as JSON for the Network page (codec, size, decoder, software, decode_ms, shown).
    std::string Decoding();

    // The AVCodec kit's callbacks (on its threads).
    void OnError(OH_AVCodec *codec, int32_t error);
    void OnStreamChanged(OH_AVCodec *codec, OH_AVFormat *format);
    void OnNeedInput(OH_AVCodec *codec, uint32_t index, OH_AVBuffer *buffer);
    void OnNewOutput(OH_AVCodec *codec, uint32_t index, OH_AVBuffer *buffer);

private:
    struct Input {
        uint32_t index;
        OH_AVBuffer *buffer;
    };

    void FeedLoop();
    void RenderLoop();
    void Feed(const uint8_t *data, size_t length, uint32_t codec, bool afterLoss, uint64_t time90khz);
    bool Prepare(const uint8_t *data, size_t length, uint32_t codec);
    bool Start(uint32_t codec, const StreamShape &shape);
    OH_AVCodec *Open(const std::string &name, uint32_t codec, const StreamShape &shape, bool lowLatency);
    void Release();
    void Queue(const uint8_t *data, size_t length, uint64_t time90khz, bool keyframe);
    void CheckStall();
    void Fail(Fault fault);
    void AskKeyframe(bool now = false);
    void ReportSize(int width, int height);

    QqCore *core_;
    OHNativeWindow *window_;
    EventSink sink_;
    std::atomic<bool> running_{true};

    // The decoder now and what it was set up for; changed by the feeding thread holding lock_, read by the callbacks
    // holding it (a callback of a decoder that is no longer this one does nothing).
    std::mutex lock_;
    std::condition_variable inputReady_;
    std::condition_variable outputReady_;
    // Buffer indices are owned by the codec until returned. The codec's output
    // pool bounds the number waiting here.
    std::deque<uint32_t> outputs_;
    // The feeder retires a codec only after its current render call has returned.
    std::mutex rendering_;
    OH_AVCodec *active_ = nullptr;
    std::deque<Input> inputs_;
    uint32_t activeCodec_ = 0;
    StreamShape activeShape_;
    std::string activeName_;
    bool activeSoftware_ = false;
    // A failure a callback saw, for the feeding thread to act on.
    std::atomic<bool> outputFault_{false};

    // The feeding thread's.
    std::map<uint32_t, Chain> chains_;
    int64_t streamCodec_ = -1;
    bool waitingForKeyframe_ = true;
    int64_t lastAskAt_ = 0;
    int64_t keyframeFedAt_ = 0;
    int64_t retryAt_ = 0;
    size_t largestFrame_ = 0;

    // The stall check (both threads).
    std::atomic<int> fedSinceOutput_{0};
    std::atomic<int64_t> lastOutputAt_{0};

    // The figures.
    std::mutex timesLock_;
    std::map<int64_t, int64_t> queuedAt_;
    std::atomic<double> decodeMs_{0.0};
    std::atomic<int64_t> shown_{0};
    int reportedWidth_ = 0;
    int reportedHeight_ = 0;

    std::thread feeder_;
    std::thread renderer_;
};

// What the phone's decoders take, as the core's {"decoders": ...} command wants it: whether a hardware decoder takes
// H.265, and each codec's largest size and the largest it decodes at 60 and at 30 frames a second.
std::string DecoderLimitsJson();

} // namespace queqiao
