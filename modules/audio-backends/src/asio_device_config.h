// SPDX-License-Identifier: GPL-3.0-only
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once
#include <cstddef>
#include <string>
#include <vector>

namespace spatial {
inline constexpr bool IsBinauralAsioRate(double rate) noexcept {
    return rate == 44100 || rate == 48000 || rate == 88200 || rate == 96000 ||
           rate == 176400 || rate == 192000;
}

// Device configuration only. Input is interleaved 48 kHz PCM; source indices
// refer to PCM channels, never to a speaker geometry or object identity.
struct AsioDeviceConfig {
    std::wstring name, endpointFilter;
    std::size_t sourceChannels{};
    std::vector<std::size_t> sourceChannelIndices;
    std::vector<long> physicalChannels;
    long asioBufferFrames{};
    double asioSampleRate{48000};
    bool reopenOnReset{true}; // C callers opt in explicitly.
    bool binauralRate{false}; // Require exact stereo rates on open and supported rates on reset.
    bool lowLatencyJit{false}; // Explicit opt-in to 120/128-frame pacing.
};
}
