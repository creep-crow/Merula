// SPDX-License-Identifier: GPL-3.0-only
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include "asio_format.h"
#include "tpdf_dither.h"
#include <algorithm>
#include <bit>
#include <cmath>
#include <cstring>
#include <stdexcept>

namespace spatial {
int AsioSampleBytes(long type) {
    const long base = type >= 16 && type <= 27 ? type - 16 : type;
    switch (base) {
    case 0: return 2;
    case 1: return 3;
    case 2: case 3: case 8: case 9: case 10: case 11: return 4;
    case 4: return 8;
    default: throw std::runtime_error("ASIO：不支持此采样格式（DSD 不是 PCM）。");
    }
}
void WriteAsioSample(void* destination, long type, double value,
                     std::uint64_t* ditherState) noexcept {
    if (!std::isfinite(value)) value = 0;
    const bool little = type >= 16;
    const long base = little ? type - 16 : type;
    int bytes = 4;
    std::uint64_t bits = 0;
    if (base == 3) bits = std::bit_cast<std::uint32_t>(static_cast<float>(value));
    else if (base == 4) { bytes = 8; bits = std::bit_cast<std::uint64_t>(value); }
    else {
        int valid = 32;
        switch (base) {
        case 0: valid = 16; bytes = 2; break;
        case 1: valid = 24; bytes = 3; break;
        case 2: break;
        case 8: valid = 16; break;
        case 9: valid = 18; break;
        case 10: valid = 20; break;
        case 11: valid = 24; break;
        default: return;
        }
        value = std::clamp(value, -2.0, 2.0);
        const double scale = std::ldexp(1.0, valid - 1);
        double scaled = value * scale;
        if (valid == 16 && ditherState != nullptr) {
            scaled += NextTpdfLsb(*ditherState);
        }
        bits = static_cast<std::uint64_t>(static_cast<std::int64_t>(
            std::clamp(std::round(scaled), -scale, scale - 1)));
    }
    auto* target = static_cast<unsigned char*>(destination);
    for (int i = 0; i < bytes; ++i) {
        target[little ? i : bytes - 1 - i] = static_cast<unsigned char>(bits >> (8 * i));
    }
}
namespace {
inline std::int64_t RoundAwayFromZero(double x) noexcept {
    const auto t = static_cast<std::int64_t>(x);
    const double frac = x - static_cast<double>(t);
    return t + static_cast<std::int64_t>(frac >= 0.5) - static_cast<std::int64_t>(frac <= -0.5);
}

void WriteNoopChannel(void*, const float*, std::size_t, std::size_t, std::uint64_t*) noexcept {}

template <long Type, int Bytes>
void WriteFallbackChannel(void* destination, const float* source,
                          std::size_t sourceStride, std::size_t frames,
                          std::uint64_t* ditherState) noexcept {
    auto* dst = static_cast<unsigned char*>(destination);
    for (std::size_t f = 0; f < frames; ++f) {
        WriteAsioSample(dst + f * static_cast<std::size_t>(Bytes), Type,
                        source[f * sourceStride], ditherState);
    }
}

void WriteFloat32LsbChannel(void* destination, const float* source,
                            std::size_t sourceStride, std::size_t frames,
                            std::uint64_t*) noexcept {
    auto* dst = static_cast<unsigned char*>(destination);
    for (std::size_t f = 0; f < frames; ++f) {
        float v = source[f * sourceStride];
        if (!std::isfinite(v)) v = 0.0f;
        std::memcpy(dst + f * 4, &v, sizeof(v));
    }
}

void WriteFloat64LsbChannel(void* destination, const float* source,
                            std::size_t sourceStride, std::size_t frames,
                            std::uint64_t*) noexcept {
    auto* dst = static_cast<unsigned char*>(destination);
    for (std::size_t f = 0; f < frames; ++f) {
        double v = static_cast<double>(source[f * sourceStride]);
        if (!std::isfinite(v)) v = 0.0;
        std::memcpy(dst + f * 8, &v, sizeof(v));
    }
}

template <int ValidBits, int Bytes>
void WriteIntLsbChannel(void* destination, const float* source,
                        std::size_t sourceStride, std::size_t frames,
                        std::uint64_t* ditherState) noexcept {
    constexpr double kScale = static_cast<double>(1ULL << (ValidBits - 1));
    constexpr std::int64_t kMin = -static_cast<std::int64_t>(1ULL << (ValidBits - 1));
    constexpr std::int64_t kMax = static_cast<std::int64_t>((1ULL << (ValidBits - 1)) - 1ULL);
    auto* dst = static_cast<unsigned char*>(destination);

    auto storeSample = [](unsigned char* outPtr, std::int64_t q) noexcept {
        if constexpr (Bytes == 2) {
            const auto v = static_cast<std::int16_t>(q);
            std::memcpy(outPtr, &v, sizeof(v));
        } else if constexpr (Bytes == 3) {
            const auto bits = static_cast<std::uint32_t>(static_cast<std::int32_t>(q));
            outPtr[0] = static_cast<unsigned char>(bits);
            outPtr[1] = static_cast<unsigned char>(bits >> 8);
            outPtr[2] = static_cast<unsigned char>(bits >> 16);
        } else {
            const auto v = static_cast<std::int32_t>(q);
            std::memcpy(outPtr, &v, sizeof(v));
        }
    };

    if constexpr (ValidBits == 16) {
        if (ditherState != nullptr) {
            if (frames == 0) return;
            constexpr std::uint64_t kMul = 0x2545F4914F6CDD1DULL;
            constexpr double kInv2Pow32 = 1.0 / 4294967296.0;
            std::uint64_t state = *ditherState ? *ditherState : kMul;
            for (std::size_t f = 0; f < frames; ++f) {
                state ^= state >> 12;
                state ^= state << 25;
                state ^= state >> 27;
                const std::uint64_t r1 = (state * kMul) >> 32;
                state ^= state >> 12;
                state ^= state << 25;
                state ^= state >> 27;
                const std::uint64_t r2 = (state * kMul) >> 32;
                const double dither = static_cast<double>(
                    static_cast<std::int64_t>(r1) - static_cast<std::int64_t>(r2)) * kInv2Pow32;
                double v = static_cast<double>(source[f * sourceStride]);
                if (!std::isfinite(v)) v = 0.0;
                v = std::clamp(v, -2.0, 2.0);
                const double scaled = v * kScale + dither;
                const std::int64_t q = std::clamp(RoundAwayFromZero(scaled), kMin, kMax);
                storeSample(dst + f * static_cast<std::size_t>(Bytes), q);
            }
            *ditherState = state;
            return;
        }
    }

    for (std::size_t f = 0; f < frames; ++f) {
        double v = static_cast<double>(source[f * sourceStride]);
        if (!std::isfinite(v)) v = 0.0;
        v = std::clamp(v, -2.0, 2.0);
        const double scaled = v * kScale;
        const std::int64_t q = std::clamp(RoundAwayFromZero(scaled), kMin, kMax);
        storeSample(dst + f * static_cast<std::size_t>(Bytes), q);
    }
}
}  // namespace

AsioChannelWriter ResolveAsioChannelWriter(long type) noexcept {
    if constexpr (std::endian::native == std::endian::little) {
        switch (type) {
        case 16: return &WriteIntLsbChannel<16, 2>;
        case 17: return &WriteIntLsbChannel<24, 3>;
        case 18: return &WriteIntLsbChannel<32, 4>;
        case 19: return &WriteFloat32LsbChannel;
        case 20: return &WriteFloat64LsbChannel;
        case 24: return &WriteIntLsbChannel<16, 4>;
        case 25: return &WriteIntLsbChannel<18, 4>;
        case 26: return &WriteIntLsbChannel<20, 4>;
        case 27: return &WriteIntLsbChannel<24, 4>;
        default: break;
        }
    } else {
        switch (type) {
        case 16: return &WriteFallbackChannel<16, 2>;
        case 17: return &WriteFallbackChannel<17, 3>;
        case 18: return &WriteFallbackChannel<18, 4>;
        case 19: return &WriteFallbackChannel<19, 4>;
        case 20: return &WriteFallbackChannel<20, 8>;
        case 24: return &WriteFallbackChannel<24, 4>;
        case 25: return &WriteFallbackChannel<25, 4>;
        case 26: return &WriteFallbackChannel<26, 4>;
        case 27: return &WriteFallbackChannel<27, 4>;
        default: break;
        }
    }
    switch (type) {
    case 0: return &WriteFallbackChannel<0, 2>;
    case 1: return &WriteFallbackChannel<1, 3>;
    case 2: return &WriteFallbackChannel<2, 4>;
    case 3: return &WriteFallbackChannel<3, 4>;
    case 4: return &WriteFallbackChannel<4, 8>;
    case 8: return &WriteFallbackChannel<8, 4>;
    case 9: return &WriteFallbackChannel<9, 4>;
    case 10: return &WriteFallbackChannel<10, 4>;
    case 11: return &WriteFallbackChannel<11, 4>;
    default: return &WriteNoopChannel;
    }
}
long SelectAsioBuffer(long minimum, long maximum, long preferred, long granularity,
                      long requested) {
    if (minimum <= 0 || maximum < minimum || maximum > 262144 || granularity < -1)
        throw std::runtime_error("ASIO：驱动返回的缓冲区范围无效。");
    auto valid = [&](long n) {
        return n >= minimum && n <= maximum &&
            (granularity == -1 ? (n & (n - 1)) == 0 :
             granularity > 0 ? (n - minimum) % granularity == 0 : n == preferred);
    };
    if (requested > 0) {
        if (!valid(requested)) throw std::runtime_error("ASIO：驱动不支持所选缓冲区大小。");
        return requested;
    }
    if (valid(preferred)) return preferred;
    for (long n = minimum; n <= maximum; ++n) if (valid(n)) return n;
    throw std::runtime_error("ASIO：没有有效的缓冲区大小。");
}
AsioPcmRing::AsioPcmRing(std::size_t frames, std::size_t channels)
    : capacity_(frames), channels_(channels), samples_(frames * channels), positions_(frames) {
    if (!frames || !channels || channels > 256) throw std::invalid_argument("Invalid ASIO ring size");
}
std::uint64_t AsioPcmRing::Available() const noexcept {
    const auto read = read_.load(std::memory_order_acquire);
    return write_.load(std::memory_order_acquire) - read;
}
std::uint64_t AsioPcmRing::Free() const noexcept { return capacity_ - Available(); }
bool AsioPcmRing::Push(const float* frame, double position) noexcept {
    const auto w = write_.load(std::memory_order_relaxed);
    if (w - read_.load(std::memory_order_acquire) == capacity_) return false;
    std::memcpy(samples_.data() + (w % capacity_) * channels_, frame, channels_ * sizeof(float));
    positions_[w % capacity_] = position;
    write_.store(w + 1, std::memory_order_release);
    return true;
}
std::size_t AsioPcmRing::PushBatch(const float* frames, const double* positions, std::size_t count) noexcept {
    if (!frames || !positions || count == 0) return 0;
    const auto w = write_.load(std::memory_order_relaxed);
    const auto r = read_.load(std::memory_order_acquire);
    const auto used = w - r;
    if (used >= capacity_) return 0;
    const std::size_t freeFrames = static_cast<std::size_t>(capacity_ - used);
    const std::size_t toWrite = std::min(count, freeFrames);
    const std::size_t start = static_cast<std::size_t>(w % capacity_);
    const std::size_t first = std::min(toWrite, capacity_ - start);
    std::memcpy(samples_.data() + start * channels_, frames, first * channels_ * sizeof(float));
    std::memcpy(positions_.data() + start, positions, first * sizeof(double));
    if (first < toWrite) {
        const std::size_t second = toWrite - first;
        std::memcpy(samples_.data(), frames + first * channels_, second * channels_ * sizeof(float));
        std::memcpy(positions_.data(), positions + first, second * sizeof(double));
    }
    write_.store(w + toWrite, std::memory_order_release);
    return toWrite;
}
bool AsioPcmRing::Pop(float* frame, double& position) noexcept {
    const auto r = read_.load(std::memory_order_relaxed);
    if (r == write_.load(std::memory_order_acquire)) return false;
    std::memcpy(frame, samples_.data() + (r % capacity_) * channels_, channels_ * sizeof(float));
    position = positions_[r % capacity_];
    read_.store(r + 1, std::memory_order_release);
    return true;
}
std::size_t AsioPcmRing::PopBatch(float* frames, double* positions, std::size_t maxFrames) noexcept {
    if (maxFrames == 0) return 0;
    const auto r = read_.load(std::memory_order_relaxed);
    const auto w = write_.load(std::memory_order_acquire);
    const auto available = w - r;
    if (available == 0) return 0;
    const std::size_t count = static_cast<std::size_t>(std::min<std::uint64_t>(available, maxFrames));
    const std::size_t start = static_cast<std::size_t>(r % capacity_);
    const std::size_t first = std::min(count, capacity_ - start);
    std::memcpy(frames, samples_.data() + start * channels_, first * channels_ * sizeof(float));
    if (positions) std::memcpy(positions, positions_.data() + start, first * sizeof(double));
    if (first < count) {
        const std::size_t second = count - first;
        std::memcpy(frames + first * channels_, samples_.data(), second * channels_ * sizeof(float));
        if (positions) std::memcpy(positions + first, positions_.data(), second * sizeof(double));
    }
    read_.store(r + count, std::memory_order_release);
    return count;
}
}
