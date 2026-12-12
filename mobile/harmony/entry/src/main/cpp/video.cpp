// See video.h.
#include "video.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstring>
#include <sstream>

#include <multimedia/player_framework/native_avcapability.h>
#include <multimedia/player_framework/native_avcodec_videodecoder.h>
#include <multimedia/player_framework/native_avformat.h>

#include "log.h"

namespace queqiao {
namespace {

// A decoder that took this many frames and showed none for STALL_MS lost its pictures.
constexpr int STALL_FRAMES = 3;
// A keyframe and this many frames in all with no picture for STALL_MS: the decoder does not decode.
constexpr int NO_PICTURE_FRAMES = 6;
constexpr int64_t STALL_MS = 1000;
// No input buffer for this long: the decoder is stuck.
constexpr int64_t STUCK_MS = 1000;
constexpr int64_t ASK_GAP_MS = 500;
// Every decoder failed: the pause before trying them again.
constexpr int64_t RETRY_MS = 2000;
constexpr int DEFAULT_WIDTH = 1920;
constexpr int DEFAULT_HEIGHT = 1080;
constexpr size_t MIN_INPUT = 1 << 20;
constexpr size_t MAX_INPUT = 16 << 20;
// How much of a keyframe is read for its parameter sets (they come first).
constexpr size_t PROBE_BYTES = 16 * 1024;

int64_t NowMs()
{
    return std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::steady_clock::now().time_since_epoch())
        .count();
}

int64_t NowNs()
{
    return std::chrono::duration_cast<std::chrono::nanoseconds>(
               std::chrono::steady_clock::now().time_since_epoch())
        .count();
}

const char *MimeOf(uint32_t codec)
{
    return codec == CODEC_H265 ? OH_AVCODEC_MIMETYPE_VIDEO_HEVC : OH_AVCODEC_MIMETYPE_VIDEO_AVC;
}

const char *CodecName(uint32_t codec)
{
    switch (codec) {
        case CODEC_H265:
            return "H.265";
        case CODEC_AV1:
            return "AV1";
        default:
            return "H.264";
    }
}

std::string Escape(const std::string &text)
{
    std::string out;
    for (char c : text) {
        if (c == '"' || c == '\\') {
            out += '\\';
            out += c;
        } else if (static_cast<unsigned char>(c) >= 0x20) {
            out += c;
        }
    }
    return out;
}

// The decoders to try for `codec`, in turn: the kit's hardware decoder, the system's default for the codec (empty
// name), its software decoder; each once.
std::vector<std::string> DecoderNames(uint32_t codec)
{
    std::vector<std::string> names;
    const char *mime = MimeOf(codec);
    if (OH_AVCapability *hardware = OH_AVCodec_GetCapabilityByCategory(mime, false, HARDWARE)) {
        if (const char *name = OH_AVCapability_GetName(hardware); name != nullptr && *name != '\0') {
            names.emplace_back(name);
        }
    }
    names.emplace_back("");
    if (OH_AVCapability *software = OH_AVCodec_GetCapabilityByCategory(mime, false, SOFTWARE)) {
        if (const char *name = OH_AVCapability_GetName(software); name != nullptr && *name != '\0') {
            if (std::find(names.begin(), names.end(), name) == names.end()) {
                names.emplace_back(name);
            }
        }
    }
    return names;
}

bool SoftwareByName(const std::string &name)
{
    if (name.empty()) {
        return false;
    }
    OH_AVCapability *software = OH_AVCodec_GetCapabilityByCategory(OH_AVCODEC_MIMETYPE_VIDEO_AVC, false, SOFTWARE);
    OH_AVCapability *softwareHevc =
        OH_AVCodec_GetCapabilityByCategory(OH_AVCODEC_MIMETYPE_VIDEO_HEVC, false, SOFTWARE);
    for (OH_AVCapability *capability : {software, softwareHevc}) {
        if (capability != nullptr) {
            const char *own = OH_AVCapability_GetName(capability);
            if (own != nullptr && name == own) {
                return true;
            }
        }
    }
    std::string lower = name;
    std::transform(lower.begin(), lower.end(), lower.begin(), ::tolower);
    return lower.find("soft") != std::string::npos || lower.find("ffmpeg") != std::string::npos;
}

// The AVCodec kit's callbacks, to the decoder they were registered with.
void OnErrorThunk(OH_AVCodec *codec, int32_t error, void *user)
{
    static_cast<VideoDecoder *>(user)->OnError(codec, error);
}

void OnStreamChangedThunk(OH_AVCodec *codec, OH_AVFormat *format, void *user)
{
    static_cast<VideoDecoder *>(user)->OnStreamChanged(codec, format);
}

void OnNeedInputThunk(OH_AVCodec *codec, uint32_t index, OH_AVBuffer *buffer, void *user)
{
    static_cast<VideoDecoder *>(user)->OnNeedInput(codec, index, buffer);
}

void OnNewOutputThunk(OH_AVCodec *codec, uint32_t index, OH_AVBuffer *buffer, void *user)
{
    static_cast<VideoDecoder *>(user)->OnNewOutput(codec, index, buffer);
}

} // namespace

Chain::Step Chain::OnFault(Fault fault, int64_t nowMs)
{
    if (fault == Fault::StartFailed) {
        return Next();
    }
    strikes_.erase(std::remove_if(strikes_.begin(), strikes_.end(), [&](int64_t at) { return nowMs - at > 30000; }),
                   strikes_.end());
    strikes_.push_back(nowMs);
    return strikes_.size() >= 2 ? Next() : Step::Same;
}

Chain::Step Chain::Next()
{
    strikes_.clear();
    level_++;
    if (level_ < names_.size()) {
        return Step::Next;
    }
    level_ = 0;
    return Step::Wrapped;
}

VideoDecoder::VideoDecoder(QqCore *core, OHNativeWindow *window, EventSink sink)
    : core_(core), window_(window), sink_(std::move(sink))
{
    lastOutputAt_ = NowMs();
    renderer_ = std::thread([this] { RenderLoop(); });
    feeder_ = std::thread([this] { FeedLoop(); });
}

void VideoDecoder::Stop()
{
    {
        // Synchronize with the renderer entering its condition-variable wait.
        std::lock_guard<std::mutex> guard(lock_);
        running_ = false;
    }
    inputReady_.notify_all();
    outputReady_.notify_all();
}

VideoDecoder::~VideoDecoder()
{
    Stop();
    feeder_.join();
    renderer_.join();
    Release();
}

void VideoDecoder::AskKeyframe(bool now)
{
    int64_t at = NowMs();
    if (!now && at - lastAskAt_ < ASK_GAP_MS) {
        return;
    }
    lastAskAt_ = at;
    qq_command(core_, "{\"keyframe\":{}}");
}

void VideoDecoder::FeedLoop()
{
    std::vector<uint8_t> buffer(8 * 1024 * 1024);
    AskKeyframe(true);
    while (running_) {
        QqFrameInfo info{};
        intptr_t length = qq_next_frame(core_, 20, buffer.data(), buffer.size(), &info);
        if (!running_) {
            break;
        }
        if (outputFault_.exchange(false)) {
            Fail(Fault::CodecError);
        }
        if (length > 0) {
            Feed(buffer.data(), static_cast<size_t>(length), info.codec, info.after_loss != 0, info.time_90khz);
        } else if (length < 0) {
            // A frame larger than the buffer was dropped by the core: a larger buffer, and a keyframe.
            size_t needed = static_cast<size_t>(-length);
            if (needed <= MAX_INPUT) {
                buffer.resize(needed + needed / 4);
            }
            largestFrame_ = std::max(largestFrame_, needed);
            waitingForKeyframe_ = true;
            AskKeyframe();
        }
        CheckStall();
    }
}

void VideoDecoder::RenderLoop()
{
    while (running_) {
        {
            std::unique_lock<std::mutex> guard(lock_);
            outputReady_.wait(guard, [&] { return !running_ || !outputs_.empty(); });
        }
        std::lock_guard<std::mutex> operation(rendering_);
        std::deque<uint32_t> ready;
        OH_AVCodec *codec = nullptr;
        {
            std::lock_guard<std::mutex> guard(lock_);
            if (!running_) {
                return;
            }
            codec = active_;
            ready.swap(outputs_);
        }
        if (codec == nullptr || ready.empty()) {
            continue;
        }
        while (ready.size() > 1) {
            OH_VideoDecoder_FreeOutputBuffer(codec, ready.front());
            ready.pop_front();
        }
        if (OH_VideoDecoder_RenderOutputBuffer(codec, ready.front()) == AV_ERR_OK) {
            shown_++;
        } else {
            OH_VideoDecoder_FreeOutputBuffer(codec, ready.front());
        }
    }
}

void VideoDecoder::Feed(const uint8_t *data, size_t length, uint32_t codec, bool afterLoss, uint64_t time90khz)
{
    if (codec == CODEC_AV1) {
        // The phone asks for H.264 and H.265 only; an AV1 frame is none of its stream.
        return;
    }
    if (static_cast<int64_t>(codec) != streamCodec_) {
        streamCodec_ = codec;
        waitingForKeyframe_ = true;
    }
    if (afterLoss) {
        waitingForKeyframe_ = true;
    }
    bool keyframe = IsKeyframe(data, length, codec);
    if (!keyframe && waitingForKeyframe_) {
        AskKeyframe();
        return;
    }
    if (keyframe) {
        if (NowMs() < retryAt_ || !Prepare(data, length, codec)) {
            waitingForKeyframe_ = true;
            AskKeyframe();
            return;
        }
        waitingForKeyframe_ = false;
    }
    {
        std::lock_guard<std::mutex> guard(lock_);
        if (active_ == nullptr) {
            waitingForKeyframe_ = true;
            return;
        }
    }
    Queue(data, length, time90khz, keyframe);
}

bool VideoDecoder::Prepare(const uint8_t *data, size_t length, uint32_t codec)
{
    std::optional<StreamShape> shape = ParseStreamShape(codec, data, std::min(length, PROBE_BYTES));
    {
        std::lock_guard<std::mutex> guard(lock_);
        // The same codec and size (or a keyframe whose parameter set was not read): the decoder goes on.
        if (active_ != nullptr && activeCodec_ == codec &&
            (!shape || (shape->width == activeShape_.width && shape->height == activeShape_.height))) {
            return true;
        }
    }
    StreamShape size = shape.value_or(StreamShape{DEFAULT_WIDTH, DEFAULT_HEIGHT});
    if (shape) {
        ReportSize(shape->width, shape->height);
    }
    // Another codec or another size: a new decoder (HarmonyOS's decoders are set up for one size).
    return Start(codec, size);
}

bool VideoDecoder::Start(uint32_t codec, const StreamShape &shape)
{
    Release();
    auto found = chains_.find(codec);
    if (found == chains_.end()) {
        found = chains_.emplace(codec, Chain(DecoderNames(codec))).first;
        QLOGI("decoders for %{public}s: %{public}zu in turn", MimeOf(codec), found->second.Size());
    }
    Chain &chain = found->second;
    // Each decoder of the chain once, from the one it is at.
    for (size_t attempt = 0; attempt < chain.Size(); ++attempt) {
        const std::string *name = chain.Current();
        if (name == nullptr) {
            break;
        }
        OH_AVCodec *made = Open(*name, codec, shape, true);
        if (made == nullptr) {
            made = Open(*name, codec, shape, false);
        }
        if (made != nullptr) {
            std::lock_guard<std::mutex> guard(lock_);
            active_ = made;
            activeCodec_ = codec;
            activeShape_ = shape;
            activeName_ = name->empty() ? "default" : *name;
            activeSoftware_ = SoftwareByName(*name);
            fedSinceOutput_ = 0;
            lastOutputAt_ = NowMs();
            QLOGI("decoding %{public}s %{public}dx%{public}d with %{public}s", MimeOf(codec), shape.width,
                  shape.height, activeName_.c_str());
            std::ostringstream event;
            event << "{\"decoding\":{\"codec\":\"" << CodecName(codec) << "\",\"width\":" << shape.width
                  << ",\"height\":" << shape.height << ",\"decoder\":\"" << Escape(activeName_)
                  << "\",\"software\":" << (activeSoftware_ ? "true" : "false") << "}}";
            sink_(event.str());
            return true;
        }
        chain.OnFault(Fault::StartFailed, NowMs());
    }
    retryAt_ = NowMs() + RETRY_MS;
    QLOGW("no decoder for %{public}s started; again in %{public}lld ms", MimeOf(codec),
          static_cast<long long>(RETRY_MS));
    return false;
}

OH_AVCodec *VideoDecoder::Open(const std::string &name, uint32_t codec, const StreamShape &shape, bool lowLatency)
{
    OH_AVCodec *made =
        name.empty() ? OH_VideoDecoder_CreateByMime(MimeOf(codec)) : OH_VideoDecoder_CreateByName(name.c_str());
    if (made == nullptr) {
        QLOGW("decoder %{public}s could not be made", name.c_str());
        return nullptr;
    }
    OH_AVCodecCallback callbacks = {OnErrorThunk, OnStreamChangedThunk, OnNeedInputThunk, OnNewOutputThunk};
    OH_AVFormat *format = OH_AVFormat_Create();
    OH_AVFormat_SetIntValue(format, OH_MD_KEY_WIDTH, shape.width);
    OH_AVFormat_SetIntValue(format, OH_MD_KEY_HEIGHT, shape.height);
    OH_AVFormat_SetIntValue(format, OH_MD_KEY_PIXEL_FORMAT, AV_PIXEL_FORMAT_NV12);
    size_t input = std::clamp(std::max<size_t>(static_cast<size_t>(shape.width) * shape.height,
                                               largestFrame_ + largestFrame_ / 2),
                              MIN_INPUT, MAX_INPUT);
    OH_AVFormat_SetIntValue(format, OH_MD_KEY_MAX_INPUT_SIZE, static_cast<int32_t>(input));
    if (lowLatency) {
        // Each picture out as soon as it is decoded (no reordering wait): Queqiao's encoders send no B-frames.
        OH_AVFormat_SetIntValue(format, OH_MD_KEY_VIDEO_ENABLE_LOW_LATENCY, 1);
    }
    bool ok = OH_VideoDecoder_RegisterCallback(made, callbacks, this) == AV_ERR_OK &&
              OH_VideoDecoder_Configure(made, format) == AV_ERR_OK &&
              OH_VideoDecoder_SetSurface(made, window_) == AV_ERR_OK && OH_VideoDecoder_Prepare(made) == AV_ERR_OK;
    OH_AVFormat_Destroy(format);
    if (ok) {
        // The picture fills the XComponent, whose shape the app keeps to the picture's.
        OH_NativeWindow_NativeWindowSetScalingModeV2(window_, OH_SCALING_MODE_SCALE_TO_WINDOW_V2);
        {
            std::lock_guard<std::mutex> guard(lock_);
            // The callbacks of this decoder are taken from here (the kit asks for input as it starts).
            active_ = made;
            inputs_.clear();
        }
        ok = OH_VideoDecoder_Start(made) == AV_ERR_OK;
        if (!ok) {
            Release();
            made = nullptr;
        }
    }
    if (!ok) {
        QLOGW("decoder %{public}s did not start (low latency %{public}d)", name.c_str(), lowLatency ? 1 : 0);
        if (made != nullptr) {
            OH_VideoDecoder_Stop(made);
            OH_VideoDecoder_Destroy(made);
        }
        return nullptr;
    }
    return made;
}

void VideoDecoder::Release()
{
    OH_AVCodec *old = nullptr;
    {
        std::lock_guard<std::mutex> guard(lock_);
        old = active_;
        active_ = nullptr;
        inputs_.clear();
        outputs_.clear();
    }
    {
        // Take the gate after removing this decoder from the shared state.
        // Existing native calls finish, and no new output call can acquire it.
        std::lock_guard<std::mutex> operation(rendering_);
    }
    inputReady_.notify_all();
    if (old != nullptr) {
        OH_VideoDecoder_Stop(old);
        OH_VideoDecoder_Destroy(old);
    }
}

void VideoDecoder::Queue(const uint8_t *data, size_t length, uint64_t time90khz, bool keyframe)
{
    // Waits for an input buffer rather than dropping the frame: a frame left out breaks the pictures after it.
    std::unique_lock<std::mutex> guard(lock_);
    OH_AVCodec *codec = active_;
    bool ready = inputReady_.wait_for(guard, std::chrono::milliseconds(STUCK_MS),
                                      [&] { return !running_ || active_ != codec || !inputs_.empty(); });
    if (!running_ || active_ != codec || codec == nullptr) {
        return;
    }
    if (!ready) {
        guard.unlock();
        Fail(Fault::Stuck);
        return;
    }
    Input input = inputs_.front();
    inputs_.pop_front();
    // Only this thread releases decoders: the one taken here stays until it returns.
    guard.unlock();
    uint8_t *address = OH_AVBuffer_GetAddr(input.buffer);
    int32_t capacity = OH_AVBuffer_GetCapacity(input.buffer);
    if (address == nullptr || capacity < 0 || static_cast<size_t>(capacity) < length) {
        // Too large for its buffers: given back, and a decoder with larger ones is made.
        largestFrame_ = std::max(largestFrame_, length);
        QLOGW("decoder %{public}s: a frame of %{public}zu bytes did not fit its input buffer", activeName_.c_str(),
              length);
        Fail(Fault::Stuck);
        return;
    }
    std::memcpy(address, data, length);
    int64_t pts = static_cast<int64_t>(time90khz * 100 / 9);
    OH_AVCodecBufferAttr attr{};
    attr.pts = pts;
    attr.size = static_cast<int32_t>(length);
    attr.offset = 0;
    attr.flags = keyframe ? AVCODEC_BUFFER_FLAGS_SYNC_FRAME : AVCODEC_BUFFER_FLAGS_NONE;
    OH_AVBuffer_SetBufferAttr(input.buffer, &attr);
    OH_AVErrCode pushed = OH_VideoDecoder_PushInputBuffer(codec, input.index);
    if (pushed != AV_ERR_OK) {
        QLOGW("decoder %{public}s: a frame was not taken (%{public}d)", activeName_.c_str(), pushed);
        waitingForKeyframe_ = true;
        AskKeyframe();
        return;
    }
    {
        // When it went in, for the time to its picture (the figures' decode time).
        std::lock_guard<std::mutex> times(timesLock_);
        if (queuedAt_.size() > 256) {
            queuedAt_.clear();
        }
        queuedAt_[pts] = NowNs();
    }
    fedSinceOutput_++;
    if (keyframe) {
        keyframeFedAt_ = NowMs();
    }
}

void VideoDecoder::CheckStall()
{
    {
        std::lock_guard<std::mutex> guard(lock_);
        if (active_ == nullptr) {
            return;
        }
    }
    int64_t now = NowMs();
    int64_t since = lastOutputAt_;
    if (now - since <= STALL_MS) {
        return;
    }
    int fed = fedSinceOutput_;
    bool afterKeyframe = keyframeFedAt_ >= since;
    if (afterKeyframe && fed >= NO_PICTURE_FRAMES) {
        QLOGW("decoder %{public}s: a keyframe and %{public}d frames more, no picture", activeName_.c_str(), fed - 1);
        Fail(Fault::NoPicture);
    } else if (!afterKeyframe && fed >= STALL_FRAMES) {
        fedSinceOutput_ = 0;
        lastOutputAt_ = now;
        waitingForKeyframe_ = true;
        AskKeyframe();
    }
}

void VideoDecoder::Fail(Fault fault)
{
    uint32_t codec = 0;
    {
        std::lock_guard<std::mutex> guard(lock_);
        if (active_ == nullptr) {
            return;
        }
        codec = activeCodec_;
    }
    int64_t now = NowMs();
    auto found = chains_.find(codec);
    Chain::Step step = found == chains_.end() ? Chain::Step::Same : found->second.OnFault(fault, now);
    QLOGW("decoder %{public}s failed (%{public}d); next step %{public}d", activeName_.c_str(),
          static_cast<int>(fault), static_cast<int>(step));
    Release();
    if (step == Chain::Step::Wrapped) {
        retryAt_ = now + RETRY_MS;
    }
    fedSinceOutput_ = 0;
    lastOutputAt_ = now;
    waitingForKeyframe_ = true;
    AskKeyframe(true);
}

void VideoDecoder::ReportSize(int width, int height)
{
    if (width <= 0 || height <= 0 || (width == reportedWidth_ && height == reportedHeight_)) {
        return;
    }
    reportedWidth_ = width;
    reportedHeight_ = height;
    sink_("{\"video_size\":{\"width\":" + std::to_string(width) + ",\"height\":" + std::to_string(height) + "}}");
}

std::string VideoDecoder::Decoding()
{
    std::lock_guard<std::mutex> guard(lock_);
    std::ostringstream out;
    out << "{\"shown\":" << shown_.load() << ",\"decode_ms\":" << decodeMs_.load();
    if (active_ != nullptr) {
        out << ",\"codec\":\"" << CodecName(activeCodec_) << "\",\"width\":" << activeShape_.width
            << ",\"height\":" << activeShape_.height << ",\"decoder\":\"" << Escape(activeName_)
            << "\",\"software\":" << (activeSoftware_ ? "true" : "false");
    }
    out << "}";
    return out.str();
}

// The callbacks.

void VideoDecoder::OnError(OH_AVCodec *codec, int32_t error)
{
    std::lock_guard<std::mutex> guard(lock_);
    if (codec != active_) {
        return;
    }
    QLOGW("decoder %{public}s: error %{public}d", activeName_.c_str(), error);
    outputFault_ = true;
}

void VideoDecoder::OnStreamChanged(OH_AVCodec *codec, OH_AVFormat *format)
{
    int32_t width = 0;
    int32_t height = 0;
    {
        std::lock_guard<std::mutex> guard(lock_);
        if (codec != active_) {
            return;
        }
    }
    // The picture's own size (after cropping); the coded size where the decoder does not say it.
    if (!OH_AVFormat_GetIntValue(format, OH_MD_KEY_VIDEO_PIC_WIDTH, &width) ||
        !OH_AVFormat_GetIntValue(format, OH_MD_KEY_VIDEO_PIC_HEIGHT, &height) || width <= 0 || height <= 0) {
        OH_AVFormat_GetIntValue(format, OH_MD_KEY_WIDTH, &width);
        OH_AVFormat_GetIntValue(format, OH_MD_KEY_HEIGHT, &height);
    }
    if (running_ && width > 0 && height > 0) {
        sink_("{\"video_size\":{\"width\":" + std::to_string(width) + ",\"height\":" + std::to_string(height) + "}}");
    }
}

void VideoDecoder::OnNeedInput(OH_AVCodec *codec, uint32_t index, OH_AVBuffer *buffer)
{
    {
        std::lock_guard<std::mutex> guard(lock_);
        if (codec != active_) {
            return;
        }
        inputs_.push_back(Input{index, buffer});
    }
    inputReady_.notify_all();
}

void VideoDecoder::OnNewOutput(OH_AVCodec *codec, uint32_t index, OH_AVBuffer *buffer)
{
    int64_t pts = -1;
    {
        std::lock_guard<std::mutex> guard(lock_);
        if (codec != active_) {
            return;
        }
        OH_AVCodecBufferAttr attr{};
        if (buffer != nullptr && OH_AVBuffer_GetBufferAttr(buffer, &attr) == AV_ERR_OK) {
            pts = attr.pts;
        }
        outputs_.push_back(index);
    }
    outputReady_.notify_one();
    if (pts >= 0) {
        std::lock_guard<std::mutex> times(timesLock_);
        auto found = queuedAt_.find(pts);
        if (found != queuedAt_.end()) {
            double ms = static_cast<double>(NowNs() - found->second) / 1e6;
            queuedAt_.erase(found);
            // Smoothed over about 16 pictures.
            double before = decodeMs_;
            decodeMs_ = before == 0.0 ? ms : before + (ms - before) / 16;
        }
    }
    fedSinceOutput_ = 0;
    lastOutputAt_ = NowMs();
}

std::string DecoderLimitsJson()
{
    // Sizes tried for what a decoder does in real time, largest first (16:9, landscape).
    static const int SIZES[][2] = {{7680, 4320}, {5120, 2880}, {3840, 2160}, {3200, 1800}, {2560, 1440},
                                   {2240, 1260}, {1920, 1080}, {1600, 900},  {1280, 720},  {960, 540},
                                   {640, 360}};
    auto limits = [](const char *mime) -> std::string {
        OH_AVCapability *capability = OH_AVCodec_GetCapabilityByCategory(mime, false, HARDWARE);
        if (capability == nullptr) {
            return "";
        }
        OH_AVRange widths{};
        OH_AVRange heights{};
        if (OH_AVCapability_GetVideoWidthRange(capability, &widths) != AV_ERR_OK ||
            OH_AVCapability_GetVideoHeightRange(capability, &heights) != AV_ERR_OK) {
            return "";
        }
        auto realTime = [&](double fps) {
            for (const auto &size : SIZES) {
                if (OH_AVCapability_AreVideoSizeAndFrameRateSupported(capability, size[0], size[1], fps)) {
                    return std::make_pair(size[0], size[1]);
                }
            }
            return std::make_pair(0, 0);
        };
        auto at60 = realTime(60.0);
        auto at30 = realTime(30.0);
        std::ostringstream out;
        out << "{\"max\":[" << std::max(widths.maxVal, heights.maxVal) << "," << std::min(widths.maxVal, heights.maxVal)
            << "],\"at60\":[" << at60.first << "," << at60.second << "],\"at30\":[" << at30.first << ","
            << at30.second << "]}";
        return out.str();
    };
    std::string h264 = limits(OH_AVCODEC_MIMETYPE_VIDEO_AVC);
    std::string h265 = limits(OH_AVCODEC_MIMETYPE_VIDEO_HEVC);
    // A software decoder is too slow for a PC's screen: H.265 only where the hardware decodes it.
    bool hevc = OH_AVCodec_GetCapabilityByCategory(OH_AVCODEC_MIMETYPE_VIDEO_HEVC, false, HARDWARE) != nullptr;
    std::string out = std::string("{\"hevc\":") + (hevc ? "true" : "false");
    if (!h264.empty()) {
        out += ",\"h264\":" + h264;
    }
    if (!h265.empty()) {
        out += ",\"h265\":" + h265;
    }
    return out + "}";
}

} // namespace queqiao
