// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once
#include <windows.h>
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <stdexcept>
#include <string>
#include <vector>
namespace spatial {
struct EndpointRenderStats {
    std::wstring routeName,endpointName;
    bool isMaster{},lowLatencyApi{},mmcssEnabled{};
    std::uint64_t starvationFrames{};
    std::uint64_t callbacks{}, callbackMaxGapNs{}, callbackMaxWorkNs{}, resets{}, resyncs{}, rateChanges{}, latencyChanges{};
    std::uint32_t asioRingFrames{};
    double sourceFrame{}, sampleRate{};
    double clockSeconds{},clockDeltaMilliseconds{},relativeRatePpm{},resampleAdjustmentPpm{},phaseErrorMilliseconds{},maximumPhaseErrorMilliseconds{},bufferMilliseconds{},streamLatencyMilliseconds{};
    double resamplerLookaheadMilliseconds{},driverLatencyMilliseconds{};
    std::uint64_t clockDiscontinuities{};
    std::uint32_t bufferFrames{},defaultPeriodFrames{},minimumPeriodFrames{},selectedPeriodFrames{};
};
// Decode-worker queue only. Hardware callbacks use AsioPcmRing instead.
class InterleavedPcmQueue {
    static constexpr std::size_t kMaxBufferedFrames = 192000;
    static constexpr std::size_t kRingCapacity = 262144;
    static constexpr std::size_t kRingMask = kRingCapacity - 1;
    std::size_t channels_;
    std::uint64_t base_{0};
    std::uint64_t end_{0};
    std::vector<float> data_;
public:
    explicit InterleavedPcmQueue(std::size_t channels):channels_(channels) {
        if(!channels || channels>32) throw std::invalid_argument("Channel count");
        data_.resize(kRingCapacity * channels_);
    }
    std::size_t Channels() const noexcept { return channels_; }
    std::uint64_t BaseFrame() const noexcept { return base_; }
    std::size_t FrameCount() const noexcept { return static_cast<std::size_t>(end_ - base_); }
    const float* RingData() const noexcept { return data_.data(); }
    std::size_t RingCapacity() const noexcept { return kRingCapacity; }
    std::uint64_t EndFrame() const noexcept { return end_; }
    std::uint64_t FramesAvailable(double from) const { return from>=static_cast<double>(end_) ? 0 : static_cast<std::uint64_t>(static_cast<double>(end_)-std::max(0.,std::floor(from))); }
    double Sample(std::uint64_t f,std::size_t c) const { return f<base_ || f>=end_ || c>=channels_ ? 0 : data_[static_cast<std::size_t>(f & kRingMask)*channels_+c]; }
    const float* Frame(std::int64_t f) const { return f>=0&&std::uint64_t(f)>=base_&&std::uint64_t(f)<end_?data_.data()+static_cast<std::size_t>(std::uint64_t(f)&kRingMask)*channels_:nullptr; }
    void AppendFloat(const float* samples, std::size_t frames, bool validated = false) {
        if (frames == 0) return;
        const std::size_t buffered = static_cast<std::size_t>(end_ - base_);
        if (!samples || frames > kMaxBufferedFrames || buffered > kMaxBufferedFrames - frames)
            throw std::runtime_error("Invalid or stalled PCM queue");
        if (!validated) {
            const std::size_t count = frames * channels_;
            for (std::size_t i = 0; i < count; ++i) {
                if (!std::isfinite(samples[i])) throw std::runtime_error("Nonfinite output sample");
            }
        }
        const std::size_t startIdx = static_cast<std::size_t>(end_ & kRingMask);
        const std::size_t first = std::min(frames, kRingCapacity - startIdx);
        std::memcpy(data_.data() + startIdx * channels_, samples, first * channels_ * sizeof(float));
        if (first < frames) {
            const std::size_t second = frames - first;
            std::memcpy(data_.data(), samples + first * channels_, second * channels_ * sizeof(float));
        }
        end_ += frames;
    }
    void AppendFloat(std::vector<float>&& block) {
        if (block.size() % channels_) throw std::runtime_error("Invalid or stalled PCM queue");
        AppendFloat(block.data(), block.size() / channels_, false);
    }
    void Append(std::vector<std::int16_t>&& block) { std::vector<float> v;v.reserve(block.size());for(auto x:block)v.push_back(x/32768.f);AppendFloat(std::move(v)); }
    void DiscardBefore(double frame) {
        if (!(frame > static_cast<double>(base_))) return;
        const auto clamped = std::min(frame, static_cast<double>(end_));
        const auto target = static_cast<std::uint64_t>(clamped);
        if (target > base_) base_ = std::min(target, end_);
    }
};
}
