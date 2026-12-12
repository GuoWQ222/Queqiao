// The native module's parameter-set reading (entry/src/main/cpp/stream_shape.cpp), tested on the build machine with
// its own compiler, as the Android app's StreamShapeTest.kt tests StreamShape.kt (the same cases), from the repository:
//   c++ -std=c++17 -I mobile/harmony/entry/src/main/cpp mobile/harmony/entry/src/main/cpp/stream_shape.cpp
//       mobile/harmony/tests/stream_shape_test.cpp -o stream_shape_test && ./stream_shape_test
#include <cstdio>
#include <cstdlib>
#include <random>
#include <vector>

#include "stream_shape.h"

using queqiao::ParseStreamShape;
using queqiao::IsKeyframe;
using Bytes = std::vector<uint8_t>;

static int failures = 0;

#define CHECK(condition)                                                                                               \
    do {                                                                                                               \
        if (!(condition)) {                                                                                            \
            std::printf("FAILED line %d: %s\n", __LINE__, #condition);                                                 \
            failures++;                                                                                                \
        }                                                                                                              \
    } while (0)

// Writes bits and Exp-Golomb numbers, to make parameter sets.
struct Writer {
    std::vector<int> bits;
    void Put(int value, int count)
    {
        for (int i = count - 1; i >= 0; --i) {
            bits.push_back((value >> i) & 1);
        }
    }
    void Ue(int value)
    {
        unsigned coded = static_cast<unsigned>(value) + 1;
        int length = 1;
        for (unsigned remaining = coded; remaining > 1; remaining >>= 1) {
            ++length;
        }
        Put(0, length - 1);
        Put(static_cast<int>(coded), length);
    }
    Bytes Out() const
    {
        Bytes bytes((bits.size() + 7) / 8, 0);
        for (size_t i = 0; i < bits.size(); ++i) {
            bytes[i / 8] |= static_cast<uint8_t>(bits[i] << (7 - i % 8));
        }
        return bytes;
    }
};

static Bytes Join(Bytes a, const Bytes &b)
{
    a.insert(a.end(), b.begin(), b.end());
    return a;
}

static Bytes H264Sps(int widthMbs, int heightMbs, int cropBottom)
{
    // High profile, 4:2:0, 8 bits, no scaling matrices, pic_order_cnt_type 2.
    Writer w;
    w.Put(100, 8); w.Put(0, 8); w.Put(40, 8); w.Ue(0);
    w.Ue(1); w.Ue(0); w.Ue(0); w.Put(0, 1); w.Put(0, 1);
    w.Ue(0); w.Ue(2); w.Ue(1); w.Put(0, 1);
    w.Ue(widthMbs - 1); w.Ue(heightMbs - 1);
    w.Put(1, 1); w.Put(1, 1);
    w.Put(1, 1); w.Ue(0); w.Ue(0); w.Ue(0); w.Ue(cropBottom);
    w.Put(1, 1);
    return Join({0, 0, 0, 1, 0x67}, w.Out());
}

static Bytes BaselineSps(int spsId)
{
    Writer w;
    w.Put(66, 8); w.Put(0, 8); w.Put(0, 8); w.Ue(spsId);
    w.Ue(0); w.Ue(2); w.Ue(1); w.Put(0, 1);
    w.Ue(119); w.Ue(67);
    w.Put(1, 1); w.Put(1, 1);
    w.Put(1, 1); w.Ue(0); w.Ue(0); w.Ue(0); w.Ue(4);
    w.Put(1, 1);
    return w.Out();
}

int main()
{
    // An H.264 keyframe gives the cropped size.
    Bytes frame = Join(H264Sps(120, 68, 4), {0, 0, 1, 0x68, 0x11, 0, 0, 1, 0x65, 0x22, 0x33});
    auto shape = ParseStreamShape(queqiao::CODEC_H264, frame.data(), frame.size());
    CHECK(shape && shape->width == 1920 && shape->height == 1080 && !shape->chroma444 && shape->bitDepth == 8);
    Bytes small = H264Sps(80, 45, 0);
    shape = ParseStreamShape(queqiao::CODEC_H264, small.data(), small.size());
    CHECK(shape && shape->width == 1280 && shape->height == 720);

    // An H.265 SPS gives size, chroma and depth.
    Writer w;
    w.Put(0, 4); w.Put(0, 3); w.Put(1, 1);
    w.Put(0, 32); w.Put(0, 32); w.Put(0, 32);
    w.Ue(0); w.Ue(3); w.Put(0, 1);
    w.Ue(2240); w.Ue(1408);
    w.Put(1, 1); w.Ue(0); w.Ue(0); w.Ue(0); w.Ue(8);
    w.Ue(2); w.Put(1, 1);
    Bytes stream = Join({0, 0, 1, 0x42, 0x01}, w.Out());
    shape = ParseStreamShape(queqiao::CODEC_H265, stream.data(), stream.size());
    CHECK(shape && shape->width == 2240 && shape->height == 1400 && shape->chroma444 && shape->bitDepth == 10);

    // Emulation-prevention bytes are taken out.
    Bytes raw = BaselineSps(63);
    CHECK(raw.size() > 4 && raw[0] == 0x42 && raw[1] == 0 && raw[2] == 0 && raw[3] == 2);
    Bytes escaped = {0, 0, 1, 0x67, raw[0], raw[1], raw[2], 3};
    escaped.insert(escaped.end(), raw.begin() + 3, raw.end());
    shape = ParseStreamShape(queqiao::CODEC_H264, escaped.data(), escaped.size());
    CHECK(shape && shape->width == 1920 && shape->height == 1080);

    // Bytes from the network, whatever they are: never a crash, never a size no screen has.
    std::mt19937 random(7);
    for (int round = 0; round < 20000; ++round) {
        Bytes bytes(4 + random() % 60);
        for (auto &b : bytes) {
            b = static_cast<uint8_t>(random());
        }
        uint32_t codec = random() % 2 ? queqiao::CODEC_H264 : queqiao::CODEC_H265;
        bytes[0] = 0;
        bytes[1] = 0;
        bytes[2] = 1;
        bytes[3] = codec == queqiao::CODEC_H264 ? 0x67 : 0x42;
        auto any = ParseStreamShape(codec, bytes.data(), bytes.size());
        if (any) {
            CHECK(any->width >= 1 && any->width <= 16384 && any->height >= 1 && any->height <= 16384);
            CHECK(any->bitDepth >= 8 && any->bitDepth <= 16);
        }
    }

    // No parameter set: none.
    Bytes none1 = {0, 0, 1, 0x65, 1, 2, 3};
    Bytes none2 = {0, 0, 1, 0x42};
    Bytes none3 = {0, 0, 1, 0x67, 0x64};
    CHECK(!ParseStreamShape(queqiao::CODEC_H264, none1.data(), none1.size()));
    CHECK(!ParseStreamShape(queqiao::CODEC_H265, none2.data(), none2.size()));
    CHECK(!ParseStreamShape(queqiao::CODEC_H264, none3.data(), none3.size()));
    CHECK(!ParseStreamShape(queqiao::CODEC_H264, nullptr, 0));

    // Keyframes told from other frames.
    Bytes h264Idr = {0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x65, 1};
    Bytes h264P = {0, 0, 0, 1, 0x41, 1, 2};
    Bytes h265Idr = {0, 0, 1, 0x40, 1, 0, 0, 1, 0x26, 1, 2};
    Bytes h265P = {0, 0, 1, 0x02, 1, 2};
    CHECK(IsKeyframe(h264Idr.data(), h264Idr.size(), queqiao::CODEC_H264));
    CHECK(!IsKeyframe(h264P.data(), h264P.size(), queqiao::CODEC_H264));
    CHECK(IsKeyframe(h265Idr.data(), h265Idr.size(), queqiao::CODEC_H265));
    CHECK(!IsKeyframe(h265P.data(), h265P.size(), queqiao::CODEC_H265));

    std::printf(failures == 0 ? "STREAM_SHAPE_PASS\n" : "STREAM_SHAPE_FAIL %d\n", failures);
    return failures == 0 ? 0 : 1;
}
