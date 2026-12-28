// SPDX-License-Identifier: GPL-3.0-only
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once
#include <cstddef>
#include <cstdint>
#include <atomic>
#include <vector>

namespace spatial {
// ASIO PCM formats, including endian and 32-bit containers with fewer valid bits.
int AsioSampleBytes(long type);
void WriteAsioSample(void* destination, long type, double sample,
                     std::uint64_t* ditherState=nullptr) noexcept;
using AsioChannelWriter = void (*)(void* destination, const float* source,
                                   std::size_t sourceStride, std::size_t frames,
                                   std::uint64_t* ditherState) noexcept;
AsioChannelWriter ResolveAsioChannelWriter(long type) noexcept;
long SelectAsioBuffer(long minimum, long maximum, long preferred, long granularity,
                      long requested);

// One producer (decode thread), one consumer (driver callback). No callback locks
// or allocations. The release/acquire pair publishes complete multichannel frames.
class AsioPcmRing {
public:
    AsioPcmRing(std::size_t frames, std::size_t channels);
    std::uint64_t Available() const noexcept;
    std::uint64_t Free() const noexcept;
    bool Push(const float* frame, double sourcePosition) noexcept;
    std::size_t PushBatch(const float* frames, const double* positions, std::size_t count) noexcept;
    bool Pop(float* frame, double& sourcePosition) noexcept;
    std::size_t PopBatch(float* frames, double* positions, std::size_t maxFrames) noexcept;
private:
    std::size_t capacity_, channels_;
    std::vector<float> samples_;
    std::vector<double> positions_;
    alignas(64) std::atomic<std::uint64_t> write_{0};
    alignas(64) std::atomic<std::uint64_t> read_{0};
};
}
