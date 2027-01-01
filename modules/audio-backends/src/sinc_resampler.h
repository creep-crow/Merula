// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once
#include <array>
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <memory>
#include <span>
#include <stdexcept>

namespace spatial {
// Band-limited variable-ratio interpolation. All channels use exactly the
// same source position and coefficients. Call only on the worker, never ASIO.
// The coefficients are libsamplerate 0.2.2's best-quality filter (BSD-2-Clause).
// Its documented quality is not a substitute for testing this adapter.
class HighQualitySinc {
public:
    static double Coefficient(double distance);
    static unsigned Radius(double step) {return static_cast<unsigned>(std::ceil(143.*std::max(1.,step)));}

    static void SampleContiguous(
        double position,
        double step,
        std::size_t channels,
        const float* frames,
        std::int64_t baseFrame,
        std::size_t frameCount,
        std::span<float> out);

    static void SampleRing(
        double position,
        double step,
        std::size_t channels,
        const float* ringData,
        std::size_t ringCapacity,
        std::int64_t validBegin,
        std::int64_t validEnd,
        std::span<float> out);

    template<class GetFrame>
    static void Sample(double position,double step,std::size_t channels,GetFrame get,std::span<float> out) {
        SampleCallback(
            position,
            step,
            channels,
            [](void* ctx, std::int64_t f) -> const float* {
                return (*static_cast<GetFrame*>(ctx))(f);
            },
            &get,
            out);
    }

private:
    static void SampleCallback(
        double position,
        double step,
        std::size_t channels,
        const float* (*getFrame)(void*, std::int64_t),
        void* ctx,
        std::span<float> out);
};

// Stateful multistage + cached-polyphase resampler session for worker threads.
// Allocates its internal history and custom polyphase cache once on construction;
// steady-state SampleContiguous/SampleRing/Reset perform zero heap allocations
// and acquire no locks. Call only on worker threads, never from ASIO callbacks.
class HighQualitySincSession {
public:
    HighQualitySincSession();
    ~HighQualitySincSession();
    HighQualitySincSession(const HighQualitySincSession&) = delete;
    HighQualitySincSession& operator=(const HighQualitySincSession&) = delete;
    HighQualitySincSession(HighQualitySincSession&&) noexcept;
    HighQualitySincSession& operator=(HighQualitySincSession&&) noexcept;

    // Drops cached decimation history on stream changes or discontinuities.
    void Reset() noexcept;

    // Maximum input lookahead frames required by this session for a given step.
    // Always <= HighQualitySinc::Radius(step).
    // Return the source-frame holdback needed by the FIR path. Exact 48 kHz
    // unity bypass can opt out because it copies samples directly, while
    // callers that do not know the active path retain the historical bound.
    static unsigned Lookahead(double step, bool unityBypass) noexcept;
    static unsigned Lookahead(double step) noexcept { return Lookahead(step, false); }

    void SampleContiguous(
        double position,
        double step,
        std::size_t channels,
        const float* frames,
        std::int64_t baseFrame,
        std::size_t frameCount,
        std::span<float> out);

    void SampleRing(
        double position,
        double step,
        std::size_t channels,
        const float* ringData,
        std::size_t ringCapacity,
        std::int64_t validBegin,
        std::int64_t validEnd,
        std::span<float> out);

    // Evaluates FIR taps only for the routed sourceChannelIndices (length ==
    // output channels) from an interleaved sourceChannels ring buffer.
    // Performs zero heap allocations and preserves numerical parity with full-
    // channel SampleRing() on the selected channels.
    void SampleRing(
        double position,
        double step,
        std::size_t sourceChannels,
        const float* ringData,
        std::size_t ringCapacity,
        std::int64_t validBegin,
        std::int64_t validEnd,
        std::span<const std::size_t> sourceChannelIndices,
        std::span<float> out);

private:
    struct State;
    std::unique_ptr<State> state_;
};
}
