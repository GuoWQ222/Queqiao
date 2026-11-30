// A stream's shape from the sequence parameter set at the front of a keyframe (H.264 or H.265, Annex B): the
// picture's size after cropping, its chroma format and bit depth. The decoder needs the size to be set up (HarmonyOS's
// video decoder takes no stream without one) and compares it with what it was set up for to tell a new stream (another
// resolution or screen) from the same one going on. The same reading as the Android app's StreamShape.kt and the PCs'
// queqiao-codec sps.rs; H.264 with scaling matrices is left out, as Queqiao's encoders send none.
#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>

namespace queqiao {

// The codecs as the core numbers them (QqFrameInfo::codec).
constexpr uint32_t CODEC_H264 = 0;
constexpr uint32_t CODEC_AV1 = 1;
constexpr uint32_t CODEC_H265 = 2;

struct StreamShape {
    int width = 0;
    int height = 0;
    bool chroma444 = false;
    int bitDepth = 8;
};

// The shape from the first parameter set in data[0, length); none if there is none, or if it is cut short or names a
// size no screen has (the bytes come from the network: read, never trusted).
std::optional<StreamShape> ParseStreamShape(uint32_t codec, const uint8_t *data, size_t length);

// Whether an Annex B frame holds a keyframe: an IDR slice (H.264 type 5; H.265 types 16-21).
bool IsKeyframe(const uint8_t *data, size_t length, uint32_t codec);

} // namespace queqiao
