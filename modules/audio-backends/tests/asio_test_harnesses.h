// SPDX-License-Identifier: Apache-2.0
#pragma once
#include "asio_test_driver.h"
#include "sinc_resampler.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <exception>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

namespace asio_test {

inline constexpr double kTwoPi = 6.283185307179586476925286766559;

inline float SineAt48k(std::uint64_t frame) {
    return static_cast<float>(std::sin(kTwoPi * 1000.0 * static_cast<double>(frame) / 48000.0));
}

inline float ExpectedSine(std::uint64_t outFrame, double rate) {
    if (std::abs(rate - 48000.0) <= 0.1) return SineAt48k(outFrame);
    const double step = 48000.0 / rate;
    const double pos = static_cast<double>(outFrame) * step;
    float out[1]{};
    float frame[1]{};
    spatial::HighQualitySinc::Sample(pos, step, 1, [&](std::int64_t f) -> const float* {
        if (f < 0) return nullptr;
        frame[0] = SineAt48k(static_cast<std::uint64_t>(f));
        return frame;
    }, out);
    return out[0];
}

inline double StarvationSignalValue(int signalKind, double framePos) {
    return signalKind == 0
        ? 0.5 * std::sin(kTwoPi * 1000.0 * framePos / 48000.0)
        : framePos / 400000.0;
}

inline long StereoReservePeriods(double rate, long bufFrames) {
    return rate > 48000.0
        ? std::max(3L, static_cast<long>(std::ceil(rate * 0.008 / static_cast<double>(bufFrames))))
        : 3L;
}

struct WindowPpmTracker {
    unsigned windowTicks = 1;
    double expectedDelta = 0.0;
    double windowStartSource = 0.0;
    bool armed = false;
    unsigned count = 0;
    double maxWindowPpm = 0.0;
    double endWindowPpm = 0.0;

    void Reset(double rate, long bufFrames, double nominalStep) {
        windowTicks = std::max(1u, static_cast<unsigned>(std::lround(0.25 * rate / static_cast<double>(bufFrames))));
        expectedDelta = static_cast<double>(windowTicks) * static_cast<double>(bufFrames) * nominalStep;
        windowStartSource = 0.0;
        armed = false;
        count = 0;
        maxWindowPpm = 0.0;
        endWindowPpm = 0.0;
    }

    void Observe(double sourceFrame) {
        if (!armed) {
            windowStartSource = sourceFrame;
            armed = true;
            count = 0;
        } else if (++count == windowTicks) {
            const double actualDelta = sourceFrame - windowStartSource;
            const double ppm = std::abs((actualDelta / expectedDelta - 1.0) * 1e6);
            maxWindowPpm = std::max(maxWindowPpm, ppm);
            endWindowPpm = ppm;
            windowStartSource = sourceFrame;
            count = 0;
        }
    }
};

struct ConcurrentPrimeStats {
    bool available = false;
    std::uint64_t callbacks = 0;
    std::uint64_t starvationFrames = 0;
};

struct ClockTicker {
    void (*fn)(void*) = nullptr;
    void* ctx = nullptr;
    void operator()() const { fn(ctx); }
};

struct NoOpHook {
    void operator()() const noexcept {}
};

template <class Adapter, class PostHandoff = NoOpHook>
inline void RunConcurrentPrimeHandoff(
    double rate,
    long bufFrames,
    const char* suiteLabel,
    Adapter&& adapter,
    PostHandoff&& postHandoff = {}) {
    const std::string prefix = (suiteLabel && suiteLabel[0] != '\0')
        ? (std::string(suiteLabel) + " ")
        : std::string();
    std::atomic<bool> cbStarted{false};
    std::atomic<bool> handedOff{false};
    std::atomic<bool> stopCb{false};
    std::atomic<bool> cbExited{false};
    std::atomic<std::uint64_t> cbTicks{0};
    std::exception_ptr cbException;
    std::thread cbThread([&] {
        try {
            while (!handedOff.load(std::memory_order_acquire) &&
                   !stopCb.load(std::memory_order_acquire)) {
                current->Tick(0);
                cbTicks.fetch_add(1, std::memory_order_relaxed);
                cbStarted.store(true, std::memory_order_release);
                bool anyNonZero = false;
                for (long f = 0; f < bufFrames; ++f) {
                    if (current->memory[0][static_cast<std::size_t>(f)] != 0.f) {
                        anyNonZero = true;
                        break;
                    }
                }
                if (anyNonZero) {
                    handedOff.store(true, std::memory_order_release);
                    break;
                }
                std::this_thread::yield();
            }
        } catch (...) {
            cbException = std::current_exception();
        }
        cbExited.store(true, std::memory_order_release);
    });
    {
        ThreadStopGuard guard{stopCb, cbThread};
        constexpr auto kWaitBudget = std::chrono::milliseconds(5000);
        if (!WaitUntil([&] {
                return cbStarted.load(std::memory_order_acquire) ||
                       cbExited.load(std::memory_order_acquire);
            }, kWaitBudget)) {
            stopCb.store(true, std::memory_order_release);
            throw std::runtime_error(
                "Timed out waiting for " + prefix + "cbStarted during concurrent prime handoff (rate=" +
                std::to_string(static_cast<int>(rate)) + " bufFrames=" +
                std::to_string(bufFrames) + " cbTicks=" +
                std::to_string(cbTicks.load(std::memory_order_relaxed)) + ")");
        }
        RethrowIfWorkerExited(cbExited, cbException);
        adapter.prime();
        if (!WaitUntil([&] {
                return handedOff.load(std::memory_order_acquire) ||
                       cbExited.load(std::memory_order_acquire);
            }, kWaitBudget)) {
            stopCb.store(true, std::memory_order_release);
            const ConcurrentPrimeStats timeoutStats = adapter.stats();
            throw std::runtime_error(
                "Timed out waiting for " + prefix + "handedOff after prime (rate=" +
                std::to_string(static_cast<int>(rate)) + " bufFrames=" +
                std::to_string(bufFrames) + " cbTicks=" +
                std::to_string(cbTicks.load(std::memory_order_relaxed)) +
                " callbacks=" + (timeoutStats.available ? std::to_string(timeoutStats.callbacks) : "unknown") +
                " starvationFrames=" + (timeoutStats.available ? std::to_string(timeoutStats.starvationFrames) : "unknown") + ")");
        }
    }
    if (cbException) std::rethrow_exception(cbException);
    Expect(handedOff.load(std::memory_order_acquire),
           "Concurrent BufferSwitch worker exited without observing audio handoff");
    const ConcurrentPrimeStats st = adapter.stats();
    Expect(st.available && st.starvationFrames == 0,
           "Concurrent BufferSwitch during prime caused starvation");
    for (long f = 0; f < bufFrames; ++f) {
        const float exp = ExpectedSine(static_cast<std::uint64_t>(f), rate);
        Expect(std::abs(current->memory[0][static_cast<std::size_t>(f)] - exp) < 1e-5f &&
               std::abs(current->memory[2][static_cast<std::size_t>(f)] + exp) < 1e-5f,
               "Start-then-prime handoff produced partial or shifted buffer");
    }
    postHandoff();
}

template <class Adapter>
inline void RunMidSineHoldRamp(
    double rate,
    long bufFrames,
    unsigned rampFrames,
    Adapter&& adapter) {
    const std::uint64_t preHoldFrames = static_cast<std::uint64_t>(bufFrames) * 2;
    float prev = 0.f;
    for (unsigned tick = 0; tick < 2; ++tick) {
        adapter.service("Pre-hold service failed");
        current->Tick(tick & 1);
        const auto& ch0 = current->memory[tick & 1];
        for (long f = 0; f < bufFrames; ++f) {
            const auto outIdx = static_cast<std::uint64_t>(tick) * static_cast<std::uint64_t>(bufFrames) + static_cast<std::uint64_t>(f);
            Expect(std::abs(ch0[static_cast<std::size_t>(f)] - ExpectedSine(outIdx, rate)) < 1e-5f,
                   "Pre-hold sine mismatch");
            prev = ch0[static_cast<std::size_t>(f)];
        }
    }
    Expect(std::abs(prev) > 0.5f, "Hold entry did not land mid-sine");
    const auto heldBuffered = adapter.bufferedFrames();
    adapter.hold(true);
    const unsigned holdTicks = (rampFrames + static_cast<unsigned>(bufFrames) - 1) / static_cast<unsigned>(bufFrames) + 2;
    for (unsigned tick = 0; tick < holdTicks; ++tick) {
        adapter.service("Hold service failed");
        current->Tick(tick & 1);
        const auto& ch0 = current->memory[tick & 1];
        const auto& ch1 = current->memory[2 + (tick & 1)];
        for (long f = 0; f < bufFrames; ++f) {
            const unsigned holdIdx = tick * static_cast<unsigned>(bufFrames) + static_cast<unsigned>(f);
            const float v = ch0[static_cast<std::size_t>(f)];
            Expect(std::abs(v - prev) <= 0.15f, "Hold entry/mute step exceeded 15% FS");
            Expect(std::abs(ch1[static_cast<std::size_t>(f)] + v) < 1e-6f, "Hold ramp split channel phase");
            if (holdIdx >= rampFrames) {
                Expect(v == 0.f && ch1[static_cast<std::size_t>(f)] == 0.f,
                       "Held callback did not reach exact zero after 2 ms");
            }
            prev = v;
        }
    }
    Expect(adapter.starvationFrames() == 0, "Hold counted starvation");
    Expect(adapter.bufferedFrames() == heldBuffered, "Hold advanced consumed source");
    adapter.hold(false);
    const unsigned resumeTicks = (rampFrames + static_cast<unsigned>(bufFrames) - 1) / static_cast<unsigned>(bufFrames) + 2;
    for (unsigned tick = 0; tick < resumeTicks; ++tick) {
        adapter.service("Resume service failed");
        current->Tick(tick & 1);
        const auto& ch0 = current->memory[tick & 1];
        const auto& ch1 = current->memory[2 + (tick & 1)];
        for (long f = 0; f < bufFrames; ++f) {
            const unsigned resIdx = tick * static_cast<unsigned>(bufFrames) + static_cast<unsigned>(f);
            const float v = ch0[static_cast<std::size_t>(f)];
            Expect(std::abs(v - prev) <= 0.15f, "Hold resume step exceeded 15% FS");
            Expect(std::abs(ch1[static_cast<std::size_t>(f)] + v) < 1e-6f, "Hold resume split channel phase");
            if (resIdx >= rampFrames) {
                const float exp = ExpectedSine(preHoldFrames + resIdx, rate);
                Expect(std::abs(v - exp) < 1e-5f, "Post-resume steady sine drifted from source");
            }
            prev = v;
        }
    }
    Expect(adapter.starvationFrames() == 0, "Resume counted starvation");
    const auto totalOut = preHoldFrames + static_cast<std::uint64_t>(resumeTicks) * static_cast<std::uint64_t>(bufFrames);
    const auto expectedConsumed = static_cast<std::uint64_t>(std::floor(static_cast<double>(totalOut) * (48000.0 / rate)));
    Expect(adapter.bufferedFrames() == adapter.submittedFrames() - expectedConsumed,
           "Post-resume source drift detected");
}

template <class MakeCellAdapter>
inline void RunStarvationMatrix(
    const char* logPrefix,
    const char* stageProgressPrefix,
    MakeCellAdapter&& makeAdapter) {
    unsigned matrixCell = 0;
    for (int signalKind : {0, 1}) {
        for (double rate : {48000., 96000.}) {
            for (long bufFrames : {64L, 128L, 256L}) {
                for (bool partialFault : {false, true}) {
                    {
                        preferred = bufFrames;
                        driverRate = rate;
                        testClockNs = 0;
                        const double nominalStep = 48000.0 / rate;
                        auto adapter = makeAdapter(signalKind, rate, bufFrames);
                        const std::uint64_t sincRadius = adapter.sincRadius();
                        std::uint64_t cbIndex = 0;
                        auto tickImpl = [&]() {
                            ++cbIndex;
                            testClockNs = 1'000'000'000ULL +
                                static_cast<std::uint64_t>(static_cast<double>(cbIndex) * static_cast<double>(bufFrames) * 1e9 / rate);
                            current->Tick();
                        };
                        const ClockTicker tick{
                            [](void* ctx) { (*static_cast<decltype(&tickImpl)>(ctx))(); },
                            &tickImpl
                        };
                        const long periods = StereoReservePeriods(rate, bufFrames);
                        const auto initialFrames = static_cast<std::uint64_t>(
                            std::ceil(static_cast<double>(bufFrames) * static_cast<double>(periods) * nominalStep)) + sincRadius;
                        adapter.primeAndStart(initialFrames);
                        const unsigned warmupTicks = static_cast<unsigned>(std::lround(0.25 * rate / static_cast<double>(bufFrames)));
                        for (unsigned i = 0; i < warmupTicks; ++i) {
                            tick();
                            const auto s = adapter.stats();
                            adapter.submitTo(
                                static_cast<std::uint64_t>(std::ceil(s.sourceFrame + static_cast<double>(bufFrames) * nominalStep)) + sincRadius);
                            adapter.service("Warmup service failed");
                            adapter.discardConsumed();
                        }
                        Expect(adapter.stats().starvationFrames == 0, "Warmup unexpectedly starved");
                        adapter.drainBeforeFault(tick);
                        const auto preFault = adapter.stats();
                        Expect(preFault.starvationFrames == 0, "Clean drain before fault starved");
                        const double sourceBeforeFault = preFault.sourceFrame;
                        if (partialFault) {
                            adapter.injectPartialFault(sourceBeforeFault, nominalStep, tick);
                        } else {
                            const unsigned faultTicks = static_cast<unsigned>(
                                std::max<long>(1, std::lround(0.0506666667 * rate / static_cast<double>(bufFrames))));
                            double frozenSource = 0;
                            for (unsigned i = 0; i < faultTicks; ++i) {
                                adapter.service("Fault service failed");
                                tick();
                                if (i == 0) frozenSource = adapter.stats().sourceFrame;
                            }
                            const auto st = adapter.stats();
                            const auto expectedFull = static_cast<std::uint64_t>(faultTicks) * static_cast<std::uint64_t>(bufFrames);
                            Expect(st.starvationFrames + static_cast<std::uint64_t>(bufFrames) >= expectedFull &&
                                   st.starvationFrames <= expectedFull,
                                   "Full underrun starvation count mismatch");
                            Expect(std::abs(st.sourceFrame - frozenSource) < 1e-6,
                                   "Full underrun advanced or skipped source frames");
                        }
                        const auto faultStats = adapter.stats();
                        const double sourceAtRecovery = faultStats.sourceFrame;
                        const std::uint64_t starvedAfterFault = faultStats.starvationFrames;
                        Expect(starvedAfterFault > 0, "Fault did not record starvation_frames > 0");
                        const unsigned healthyTicks = static_cast<unsigned>(std::lround(5.0 * rate / static_cast<double>(bufFrames)));
                        const std::uint64_t rampFrames = static_cast<std::uint64_t>(std::lround(rate * 0.003));
                        std::uint64_t recoveredOutFrames = 0;
                        bool verifiedWave = false;
                        adapter.onRecoveryStart(faultStats, nominalStep);
                        for (unsigned i = 0; i < healthyTicks; ++i) {
                            adapter.submitTo(adapter.requiredWriteFrame() + 1024);
                            adapter.service("Recovery service failed");
                            tick();
                            adapter.discardConsumed();
                            const auto st = adapter.stats();
                            Expect(st.starvationFrames == starvedAfterFault,
                                   "Starvation continued during healthy recovery");
                            adapter.onRecoveryTick(i, st, sourceAtRecovery, nominalStep);
                            if (!verifiedWave && recoveredOutFrames >= rampFrames) {
                                for (long f = 0; f < bufFrames; ++f) {
                                    const double expectedPos = sourceAtRecovery +
                                        static_cast<double>(recoveredOutFrames + static_cast<std::uint64_t>(f)) * nominalStep;
                                    const double expectedVal = StarvationSignalValue(signalKind, expectedPos);
                                    const double actualL = current->memory[0][static_cast<std::size_t>(f)];
                                    const double actualR = current->memory[2][static_cast<std::size_t>(f)];
                                    const double tol = signalKind == 0 ? 0.02 : 1e-3;
                                    Expect(std::abs(actualL - expectedVal) < tol && std::abs(actualR + expectedVal) < tol,
                                           "Recovered waveform skipped or shifted source frames");
                                }
                                verifiedWave = true;
                            }
                            recoveredOutFrames += static_cast<std::uint64_t>(bufFrames);
                        }
                        Expect(verifiedWave, "Did not verify post-recovery waveform");
                        adapter.onRecoveryComplete(adapter.stats());
                        adapter.close();
                        testClockNs = 0;
                    }
                    ++matrixCell;
                    if (matrixCell % 6 == 0 || matrixCell == 24) {
                        LogStage(logPrefix,
                            std::string(stageProgressPrefix) + ": completed " + std::to_string(matrixCell) +
                            "/24 cells (last signal=" + std::string(signalKind == 0 ? "sine" : "ramp") +
                            " rate=" + std::to_string(static_cast<int>(rate)) +
                            " buf=" + std::to_string(bufFrames) +
                            " partial=" + std::to_string(partialFault ? 1 : 0) + ")");
                    }
                }
            }
        }
    }
    preferred = 128;
    driverRate = 48000;
    testClockNs = 0;
    Expect(opens == releases, "Starvation recovery matrix leaked driver");
}

template <class MakeResetAdapter>
inline void RunStallDuringReset(MakeResetAdapter&& makeAdapter) {
    double curRate = 48000.0;
    long curBuf = 128;
    preferred = curBuf;
    driverRate = curRate;
    std::uint64_t simClockNs = 1'000'000'000ULL;
    testClockNs = 0;
    auto adapter = makeAdapter(curRate, curBuf);
    auto tickImpl = [&]() {
        simClockNs += static_cast<std::uint64_t>(std::llround(static_cast<double>(curBuf) * 1e9 / curRate));
        testClockNs = simClockNs;
        current->Tick();
    };
    const ClockTicker tick{
        [](void* ctx) { (*static_cast<decltype(&tickImpl)>(ctx))(); },
        &tickImpl
    };
    constexpr std::uint64_t sincRadius = 144;
    adapter.primeAndStart(static_cast<std::uint64_t>(curBuf * 3) + sincRadius);
    const unsigned warmupTicks = static_cast<unsigned>(std::lround(0.25 * curRate / static_cast<double>(curBuf)));
    for (unsigned i = 0; i < warmupTicks; ++i) {
        tick();
        const auto s = adapter.stats();
        adapter.submitTo(static_cast<std::uint64_t>(std::ceil(s.sourceFrame + static_cast<double>(curBuf))) + sincRadius);
        adapter.service("Stall-reset warmup service failed");
        adapter.discardConsumed();
    }
    Expect(adapter.stats().starvationFrames == 0, "Stall-reset warmup unexpectedly starved");
    adapter.drainBeforeStall(tick);
    adapter.induceStall(tick);
    const auto stalled = adapter.stats();
    Expect(stalled.starvationFrames > 0, "Stall-reset did not record starvation");
    const double sourceAtReset = stalled.sourceFrame;
    const std::uint64_t starvedBeforePendingReset = stalled.starvationFrames;
    const int opensBeforeReset = opens;
    // Trigger format-changing reset during stall (48 kHz/128 -> 96 kHz/256).
    preferred = 256;
    driverRate = 96000.0;
    Expect(current->callbacks.asioMessage(kAsioBufferSizeChange, 256, nullptr, nullptr) == 1,
           "Stall-reset buffer size change rejected");
    current->callbacks.sampleRateDidChange(96000.0);
    Expect(current->callbacks.asioMessage(kAsioResetRequest, 0, nullptr, nullptr) == 1,
           "Stall-reset request rejected");
    // Callback while pending reset is set must emit silence and must not count starvation.
    tick();
    for (unsigned c = 0; c < 2; ++c) {
        for (float v : current->memory[c * 2]) {
            Expect(v == 0.0f, "Callback during pending reset in stall was not silent");
        }
    }
    Expect(adapter.stats().starvationFrames == starvedBeforePendingReset,
           "Pending-reset silence callback counted starvation");
    // Refill PCM and service the reset.
    adapter.submitTo(static_cast<std::uint64_t>(std::ceil(sourceAtReset)) + 4096);
    adapter.service("Stall-reset reopen service failed");
    Expect(opens == opensBeforeReset + 1, "Stall-reset did not reopen driver");
    const auto reopened = adapter.stats();
    Expect(reopened.sampleRate == 96000.0 && reopened.bufferFrames == 256,
           "Stall-reset did not adopt new driver format");
    curRate = 96000.0;
    curBuf = 256;
    const double newStep = 48000.0 / curRate;
    adapter.onReopened(reopened, sourceAtReset, curRate, curBuf, newStep);
    const unsigned healthyTicks = static_cast<unsigned>(std::lround(5.0 * curRate / static_cast<double>(curBuf)));
    const std::uint64_t rampFrames = static_cast<std::uint64_t>(std::lround(curRate * 0.003));
    std::uint64_t recoveredOutFrames = 0;
    bool verifiedWave = false;
    for (unsigned i = 0; i < healthyTicks; ++i) {
        adapter.submitTo(adapter.requiredWriteFrame() + 1024);
        adapter.service("Stall-reset recovery service failed");
        tick();
        adapter.discardConsumed();
        const auto st = adapter.stats();
        Expect(st.starvationFrames == starvedBeforePendingReset,
               "Starvation continued after stall-reset recovery");
        adapter.onRecoveryTick(i, st, curBuf, newStep);
        if (!verifiedWave && recoveredOutFrames >= rampFrames) {
            for (long f = 0; f < curBuf; ++f) {
                const double expectedPos = sourceAtReset +
                    static_cast<double>(recoveredOutFrames + static_cast<std::uint64_t>(f)) * newStep;
                const double expectedVal = StarvationSignalValue(0, expectedPos);
                const double actualL = current->memory[0][static_cast<std::size_t>(f)];
                const double actualR = current->memory[2][static_cast<std::size_t>(f)];
                Expect(std::abs(actualL - expectedVal) < 0.02 && std::abs(actualR + expectedVal) < 0.02,
                       "Stall-reset recovered waveform skipped or shifted source frames");
            }
            verifiedWave = true;
        }
        recoveredOutFrames += static_cast<std::uint64_t>(curBuf);
    }
    Expect(verifiedWave, "Did not verify post-stall-reset waveform");
    adapter.onRecoveryComplete(adapter.stats());
    adapter.close();
    testClockNs = 0;
}

}  // namespace asio_test
