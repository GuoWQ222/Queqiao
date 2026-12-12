// The app's native module (libqueqiao.so, imported in ArkTS as 'libqueqiao.so'): the Rust core's C interface
// (crates/queqiao-mobile/include/queqiao_mobile.h, in libqueqiao_mobile.so next to this one) for ArkTS, and what the
// app does natively, as the Android app's Kotlin does it with Android's own classes:
//
// - the core: started once per process; its commands (JSON) go straight in; its events come out on a thread of their
//   own (qq_next_event) and are handed to ArkTS's main thread through a thread-safe function, as Android's
//   "queqiao-events" thread hands them on;
// - the picture: the video decoder (video.cpp) on the XComponent's surface, given by its surface ID;
// - the sound: the OHAudio renderer (audio.cpp) fed from the core's jitter buffer;
// - the decoders' limits for the core, and a picked document's descriptor duplicated for the core to own.
//
// The phone only views and controls: nothing here captures its screen or takes input for it.
#include <atomic>
#include <cstdlib>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unistd.h>
#include <vector>

#include <napi/native_api.h>
#include <native_window/external_window.h>

#include "audio.h"
#include "log.h"
#include "queqiao_mobile.h"
#include "video.h"

namespace {

QqCore *g_core = nullptr;
napi_threadsafe_function g_events = nullptr;
std::mutex g_lock;
std::unique_ptr<queqiao::VideoDecoder> g_video;
OHNativeWindow *g_window = nullptr;
std::unique_ptr<queqiao::AudioPlayer> g_audio;
bool g_muted = false;

// Events are JSON; the largest are a folder listing or a pointer's picture (a 256 x 256 one is ~350 KB as base64).
constexpr size_t EVENT_BUFFER = 8 * 1024 * 1024;

std::string StringArg(napi_env env, napi_value value)
{
    size_t length = 0;
    if (napi_get_value_string_utf8(env, value, nullptr, 0, &length) != napi_ok) {
        return {};
    }
    std::string text(length, '\0');
    napi_get_value_string_utf8(env, value, text.data(), length + 1, &length);
    text.resize(length);
    return text;
}

napi_value Bool(napi_env env, bool value)
{
    napi_value result;
    napi_get_boolean(env, value, &result);
    return result;
}

napi_value Undefined(napi_env env)
{
    napi_value result;
    napi_get_undefined(env, &result);
    return result;
}

napi_value String(napi_env env, const std::string &text)
{
    napi_value result;
    napi_create_string_utf8(env, text.c_str(), text.size(), &result);
    return result;
}

// An event to ArkTS's main thread (from any thread).
void Emit(std::string event)
{
    if (g_events == nullptr) {
        return;
    }
    auto *data = new std::string(std::move(event));
    if (napi_call_threadsafe_function(g_events, data, napi_tsfn_nonblocking) != napi_ok) {
        delete data;
    }
}

// On ArkTS's main thread: the event to the app's callback.
void CallJs(napi_env env, napi_value callback, void *, void *data)
{
    std::unique_ptr<std::string> event(static_cast<std::string *>(data));
    if (env == nullptr || callback == nullptr) {
        return;
    }
    napi_value argument = String(env, *event);
    napi_value result;
    napi_call_function(env, Undefined(env), callback, 1, &argument, &result);
}

void EventLoop(QqCore *core)
{
    std::vector<uint8_t> buffer(EVENT_BUFFER);
    while (true) {
        intptr_t length = qq_next_event(core, 500, buffer.data(), buffer.size());
        if (length > 0) {
            Emit(std::string(reinterpret_cast<char *>(buffer.data()), static_cast<size_t>(length)));
        } else if (length < 0) {
            QLOGW("an event of %{public}lld bytes was too large", static_cast<long long>(-length));
        }
    }
}

// start(folder: string, deviceName: string, onEvent: (json: string) => void): boolean
napi_value Start(napi_env env, napi_callback_info info)
{
    size_t count = 3;
    napi_value args[3];
    napi_get_cb_info(env, info, &count, args, nullptr, nullptr);
    if (count < 3) {
        return Bool(env, false);
    }
    std::lock_guard<std::mutex> guard(g_lock);
    if (g_core != nullptr) {
        // One core per process (the account and the session live in it); the app's callback stays the first one.
        return Bool(env, true);
    }
    std::string folder = StringArg(env, args[0]);
    std::string name = StringArg(env, args[1]);
    napi_value resource = String(env, "queqiao-events");
    if (napi_create_threadsafe_function(env, args[2], nullptr, resource, 0, 1, nullptr, nullptr, nullptr, CallJs,
                                        &g_events) != napi_ok) {
        return Bool(env, false);
    }
    g_core = qq_start(folder.c_str(), name.c_str());
    if (g_core == nullptr) {
        return Bool(env, false);
    }
    std::thread(EventLoop, g_core).detach();
    QLOGI("core started");
    return Bool(env, true);
}

// parseInvitation(text: string): "id/code", or an empty string for ordinary text.
napi_value ParseInvitation(napi_env env, napi_callback_info info)
{
    size_t count = 1;
    napi_value args[1];
    napi_get_cb_info(env, info, &count, args, nullptr, nullptr);
    if (count < 1) {
        return String(env, "");
    }
    uint8_t pair[32];
    const size_t length = qq_parse_invitation(StringArg(env, args[0]).c_str(), pair, sizeof(pair));
    return String(env, std::string(reinterpret_cast<const char *>(pair), length));
}

// command(json: string): boolean
napi_value Command(napi_env env, napi_callback_info info)
{
    size_t count = 1;
    napi_value args[1];
    napi_get_cb_info(env, info, &count, args, nullptr, nullptr);
    if (count < 1 || g_core == nullptr) {
        return Bool(env, false);
    }
    std::string json = StringArg(env, args[0]);
    return Bool(env, qq_command(g_core, json.c_str()) != 0);
}

// decoders(): string, the core's {"decoders": ...} body
napi_value Decoders(napi_env env, napi_callback_info)
{
    return String(env, queqiao::DecoderLimitsJson());
}

void StopPictureLocked()
{
    auto video = std::move(g_video);
    auto *window = g_window;
    g_window = nullptr;
    if (video) {
        video->Stop();
        std::thread([video = std::move(video), window]() mutable {
            video.reset();
            if (window != nullptr) {
                OH_NativeWindow_DestroyNativeWindow(window);
            }
        }).detach();
    } else if (window != nullptr) {
        OH_NativeWindow_DestroyNativeWindow(window);
    }
}

// pictureStart(surfaceId: string): boolean. The XComponent's surface (its ID from the XComponentController): the
// decoder renders onto it from the next keyframe (asked for at once).
napi_value PictureStart(napi_env env, napi_callback_info info)
{
    size_t count = 1;
    napi_value args[1];
    napi_get_cb_info(env, info, &count, args, nullptr, nullptr);
    if (count < 1 || g_core == nullptr) {
        return Bool(env, false);
    }
    uint64_t surface = std::strtoull(StringArg(env, args[0]).c_str(), nullptr, 10);
    std::lock_guard<std::mutex> guard(g_lock);
    StopPictureLocked();
    if (surface == 0 || OH_NativeWindow_CreateNativeWindowFromSurfaceId(surface, &g_window) != 0 ||
        g_window == nullptr) {
        g_window = nullptr;
        QLOGW("no window for surface %{public}llu", static_cast<unsigned long long>(surface));
        return Bool(env, false);
    }
    g_video = std::make_unique<queqiao::VideoDecoder>(g_core, g_window, Emit);
    return Bool(env, true);
}

// pictureStop(): the decoder ends (the surface is going away, or the session).
napi_value PictureStop(napi_env env, napi_callback_info)
{
    std::lock_guard<std::mutex> guard(g_lock);
    StopPictureLocked();
    return Undefined(env);
}

// decoding(): string, what decodes the picture now (JSON) for the Network page
napi_value Decoding(napi_env env, napi_callback_info)
{
    std::lock_guard<std::mutex> guard(g_lock);
    return String(env, g_video ? g_video->Decoding() : "{}");
}

// audioStart(): the PC's sound on the phone for the session
napi_value AudioStart(napi_env env, napi_callback_info)
{
    std::lock_guard<std::mutex> guard(g_lock);
    if (g_core != nullptr && !g_audio) {
        g_audio = std::make_unique<queqiao::AudioPlayer>(g_core);
        g_audio->SetMuted(g_muted);
    }
    return Undefined(env);
}

napi_value AudioStop(napi_env env, napi_callback_info)
{
    std::lock_guard<std::mutex> guard(g_lock);
    g_audio.reset();
    return Undefined(env);
}

// audioMute(muted: boolean): nothing heard on the phone (the samples still taken, so the delay stays right)
napi_value AudioMute(napi_env env, napi_callback_info info)
{
    size_t count = 1;
    napi_value args[1];
    napi_get_cb_info(env, info, &count, args, nullptr, nullptr);
    bool muted = false;
    if (count >= 1) {
        napi_get_value_bool(env, args[0], &muted);
    }
    std::lock_guard<std::mutex> guard(g_lock);
    g_muted = muted;
    if (g_audio) {
        g_audio->SetMuted(muted);
    }
    return Undefined(env);
}

// dupFd(fd: number): number. A picked document's descriptor duplicated for the core, which owns and closes the copy
// ({"send_files": {"files": [{"fd", "name"}]}}); the app closes its own at once. -1 if it could not be.
napi_value DupFd(napi_env env, napi_callback_info info)
{
    size_t count = 1;
    napi_value args[1];
    napi_get_cb_info(env, info, &count, args, nullptr, nullptr);
    int32_t fd = -1;
    if (count >= 1) {
        napi_get_value_int32(env, args[0], &fd);
    }
    int32_t copy = fd >= 0 ? dup(fd) : -1;
    napi_value result;
    napi_create_int32(env, copy, &result);
    return result;
}

napi_value Init(napi_env env, napi_value exports)
{
    napi_property_descriptor methods[] = {
        {"start", nullptr, Start, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"parseInvitation", nullptr, ParseInvitation, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"command", nullptr, Command, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"decoders", nullptr, Decoders, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"pictureStart", nullptr, PictureStart, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"pictureStop", nullptr, PictureStop, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"decoding", nullptr, Decoding, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"audioStart", nullptr, AudioStart, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"audioStop", nullptr, AudioStop, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"audioMute", nullptr, AudioMute, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"dupFd", nullptr, DupFd, nullptr, nullptr, nullptr, napi_default, nullptr},
    };
    napi_define_properties(env, exports, sizeof(methods) / sizeof(methods[0]), methods);
    return exports;
}

napi_module g_module = {
    .nm_version = 1,
    .nm_flags = 0,
    .nm_filename = nullptr,
    .nm_register_func = Init,
    .nm_modname = "queqiao",
    .nm_priv = nullptr,
    .reserved = {0},
};

} // namespace

extern "C" __attribute__((constructor)) void RegisterQueqiaoModule()
{
    napi_module_register(&g_module);
}
