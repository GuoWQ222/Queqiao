// See stream_shape.h.
#include "stream_shape.h"

#include <utility>
#include <vector>

namespace queqiao {
namespace {

constexpr int MAX_SIDE = 16384;

struct EndOfData {};

// Bits of a NAL unit's payload, the emulation-prevention bytes (00 00 03) taken out.
class Bits {
public:
    Bits(const uint8_t *from, const uint8_t *to)
    {
        data_.reserve(static_cast<size_t>(to - from));
        int zeros = 0;
        for (const uint8_t *p = from; p < to; ++p) {
            if (zeros >= 2 && *p == 3) {
                zeros = 0;
                continue;
            }
            zeros = *p == 0 ? zeros + 1 : 0;
            data_.push_back(*p);
        }
    }

    int Bit()
    {
        if (position_ / 8 >= data_.size()) {
            throw EndOfData();
        }
        int bit = (data_[position_ / 8] >> (7 - position_ % 8)) & 1;
        position_++;
        return bit;
    }

    int Read(int count)
    {
        int value = 0;
        for (int i = 0; i < count; ++i) {
            value = (value << 1) | Bit();
        }
        return value;
    }

    void Skip(size_t count)
    {
        position_ += count;
        if (position_ > data_.size() * 8) {
            throw EndOfData();
        }
    }

    // Unsigned Exp-Golomb (values up to 2^31 - 2; longer codes are not a parameter set Queqiao reads).
    int Ue()
    {
        int zeros = 0;
        while (Bit() == 0) {
            if (++zeros > 30) {
                throw EndOfData();
            }
        }
        return (1 << zeros) - 1 + Read(zeros);
    }

    int Se()
    {
        int value = Ue();
        return value % 2 == 1 ? (value + 1) / 2 : -(value / 2);
    }

private:
    std::vector<uint8_t> data_;
    size_t position_ = 0;
};

std::optional<StreamShape> Shape(int width, int height, bool chroma444, int depth)
{
    if (width >= 1 && width <= MAX_SIDE && height >= 1 && height <= MAX_SIDE && depth >= 8 && depth <= 16) {
        return StreamShape{width, height, chroma444, depth};
    }
    return std::nullopt;
}

bool HighProfile(int profile)
{
    switch (profile) {
        case 100: case 110: case 122: case 244: case 44: case 83: case 86: case 118: case 128: case 138: case 139:
        case 134: case 135:
            return true;
        default:
            return false;
    }
}

std::optional<StreamShape> H264(Bits &r)
{
    int profile = r.Read(8);
    r.Skip(16);
    r.Ue();
    int chroma = 1;
    int depth = 8;
    if (HighProfile(profile)) {
        chroma = r.Ue();
        if (chroma == 3) {
            r.Skip(1);
        }
        depth = 8 + r.Ue();
        r.Ue();
        r.Skip(1);
        if (r.Bit() == 1) {
            return std::nullopt;
        }
    }
    r.Ue();
    switch (r.Ue()) {
        case 0:
            r.Ue();
            break;
        case 1: {
            r.Skip(1);
            r.Se();
            r.Se();
            int cycle = r.Ue();
            for (int i = 0; i < cycle; ++i) {
                r.Se();
            }
            break;
        }
        default:
            break;
    }
    r.Ue();
    r.Skip(1);
    int widthMbs = r.Ue() + 1;
    int heightUnits = r.Ue() + 1;
    int frameMbsOnly = r.Bit();
    if (frameMbsOnly == 0) {
        r.Skip(1);
    }
    r.Skip(1);
    int crop[4] = {0, 0, 0, 0};
    if (r.Bit() == 1) {
        for (int &c : crop) {
            c = r.Ue();
        }
    }
    int rowsPerUnit = 2 - frameMbsOnly;
    int cropX = chroma == 1 || chroma == 2 ? 2 : 1;
    int cropY = chroma == 1 ? 2 * rowsPerUnit : rowsPerUnit;
    long width = static_cast<long>(widthMbs) * 16 - static_cast<long>(cropX) * (crop[0] + crop[1]);
    long height = static_cast<long>(heightUnits) * 16 * rowsPerUnit - static_cast<long>(cropY) * (crop[2] + crop[3]);
    if (width > MAX_SIDE || height > MAX_SIDE) {
        return std::nullopt;
    }
    return Shape(static_cast<int>(width), static_cast<int>(height), chroma == 3, depth);
}

std::optional<StreamShape> H265(Bits &r)
{
    r.Skip(4);
    int subLayers = r.Read(3);
    r.Skip(1);
    // profile_tier_level: the general part (96 bits), then each sub-layer's flags, alignment and parts.
    r.Skip(96);
    std::vector<std::pair<int, int>> present;
    for (int i = 0; i < subLayers; ++i) {
        int profile = r.Bit();
        int level = r.Bit();
        present.emplace_back(profile, level);
    }
    if (subLayers > 0) {
        r.Skip(2 * (8 - subLayers));
    }
    for (auto [profile, level] : present) {
        if (profile == 1) {
            r.Skip(88);
        }
        if (level == 1) {
            r.Skip(8);
        }
    }
    r.Ue();
    int chroma = r.Ue();
    if (chroma == 3) {
        r.Skip(1);
    }
    long codedWidth = r.Ue();
    long codedHeight = r.Ue();
    int crop[4] = {0, 0, 0, 0};
    if (r.Bit() == 1) {
        for (int &c : crop) {
            c = r.Ue();
        }
    }
    int depth = 8 + r.Ue();
    int subX = chroma == 1 || chroma == 2 ? 2 : 1;
    int subY = chroma == 1 ? 2 : 1;
    long width = codedWidth - static_cast<long>(subX) * (crop[0] + crop[1]);
    long height = codedHeight - static_cast<long>(subY) * (crop[2] + crop[3]);
    if (width > MAX_SIDE || height > MAX_SIDE) {
        return std::nullopt;
    }
    return Shape(static_cast<int>(width), static_cast<int>(height), chroma == 3, depth);
}

} // namespace

std::optional<StreamShape> ParseStreamShape(uint32_t codec, const uint8_t *data, size_t length)
{
    // The NAL units' [start, end) (start codes 00 00 01 or 00 00 00 01).
    std::vector<size_t> starts;
    for (size_t i = 0; i + 3 <= length;) {
        if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1) {
            starts.push_back(i + 3);
            i += 3;
        } else {
            i++;
        }
    }
    for (size_t n = 0; n < starts.size(); ++n) {
        size_t start = starts[n];
        size_t end = n + 1 < starts.size() ? starts[n + 1] - 3 : length;
        // A four-byte start code leaves a zero before it.
        while (end > start && data[end - 1] == 0) {
            end--;
        }
        if (end <= start) {
            continue;
        }
        try {
            if (codec == CODEC_H264 && (data[start] & 0x1F) == 7) {
                Bits bits(data + start + 1, data + end);
                return H264(bits);
            }
            if (codec == CODEC_H265 && end - start > 2 && ((data[start] >> 1) & 0x3F) == 33) {
                Bits bits(data + start + 2, data + end);
                return H265(bits);
            }
        } catch (const EndOfData &) {
            return std::nullopt;
        }
    }
    return std::nullopt;
}

bool IsKeyframe(const uint8_t *data, size_t length, uint32_t codec)
{
    for (size_t i = 0; i + 3 < length;) {
        if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1) {
            uint8_t header = data[i + 3];
            if (codec == CODEC_H265) {
                int type = (header >> 1) & 0x3F;
                if (type >= 16 && type <= 21) {
                    return true;
                }
            } else if (codec == CODEC_H264) {
                if ((header & 0x1F) == 5) {
                    return true;
                }
            } else {
                return true;
            }
            i += 3;
        } else {
            i++;
        }
    }
    return false;
}

} // namespace queqiao
