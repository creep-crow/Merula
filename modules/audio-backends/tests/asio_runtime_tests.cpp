// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-31. See MODIFICATIONS.md.
#include "asio_test_driver.h"
#include "asio_test_harnesses.h"
#include "asio_backend.h"
#include "diagnostics.h"
#include "output_deadline.h"
#include "audio_gap_ramp.h"
#include "clock_sync.h"
#include "sinc_resampler.h"
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstring>
#include <exception>
#include <iomanip>
#include <iostream>
#include <limits>
#include <sstream>
#include <stdexcept>
#include <string>
#include <fstream>
#include <thread>

namespace {
void TestCallbackLifetime(const spatial::AsioDeviceConfig& config) {
    bool touchedDuringDisposal = true;
    {
        spatial::AsioRenderer driver(config);
        spatial::InterleavedPcmQueue pcm(2);
        pcm.AppendFloat(std::vector<float>(2 * 256, .25f));
        driver.SetInputComplete();
        driver.Prime(pcm);
        driver.Start();
        current->Tick(0);
        current->Tick(1);
        Expect(driver.IsDrained(pcm) && current->memory[0][0] == .25f && current->memory[1][0] == .25f,
               "Late callback fixture did not populate both halves");
        const auto before = driver.Stats()[0];
        current->switchDuringStop = true;
        current->touchedDuringDisposal = &touchedDuringDisposal;
        driver.Stop();
        for (int c : {0, 2}) {
            for (float x : current->memory[c]) Expect(x == 0, "Callback during ASIO stop replayed PCM");
            for (float x : current->memory[c + 1]) Expect(x == .25f, "Stop cleared the wrong ASIO half");
        }
        ASIOTime time{};
        current->callbacks.bufferSwitchTimeInfo(&time, 1, ASIOTrue);
        for (int c : {1, 3})
            for (float x : current->memory[c]) Expect(x == 0, "Stopped ASIO time callback replayed PCM");
        double seconds{};
        Expect(driver.Stats()[0].callbacks == before.callbacks && driver.DeviceFrames(seconds) == 256 &&
               driver.Stats()[0].clockSeconds == before.clockSeconds, "Stopped ASIO callback advanced clocks");
    }
    Expect(!touchedDuringDisposal, "ASIO callback accessed buffers during disposal");
}

void TestSincHistoryOnReopen() {
    using namespace spatial;
    constexpr unsigned eraseBatch = 4096;
    constexpr unsigned period = 128;
    std::vector<float> original(2 * 3 * eraseBatch);
    for (unsigned f = 0; f < original.size() / 2; ++f) {
        original[2 * f] = .5f * std::cos(.852f * f);
        original[2 * f + 1] = .25f * std::sin(.123f * f);
    }
    const auto reopen = [&](double initial, double rate, bool sync, bool compact) {
        AsioDeviceConfig cfg;
        cfg.endpointFilter = L"asio:test";
        cfg.sourceChannels = 2;
        cfg.sourceChannelIndices = {0, 1};
        cfg.asioSampleRate = initial;
        cfg.binauralRate = rate != 8000.;
        cfg.reopenOnReset = true;
        preferred = period;
        AsioRenderer driver(cfg);
        driver.EnableClockSync(sync);
        InterleavedPcmQueue pcm(2);
        pcm.AppendFloat(std::vector<float>(original));
        driver.Prime(pcm);
        driver.Start();
        // First reproduce the original 4096-frame bypass boundary. Then
        // ensure that a real erase, including at a fractional cursor, keeps
        // useful history without retaining the entire session.
        unsigned erased = 0;
        unsigned played = 0;
        while (compact ? erased < 2 : played < eraseBatch) {
            testClockNs = 1'000'000'000ULL + std::llround(played * 1e9 / initial);
            current->Tick();
            played += period;
            driver.Service(pcm, true, 0);
            const auto base = pcm.BaseFrame();
            driver.DiscardConsumed(pcm);
            if (pcm.BaseFrame() != base) ++erased;
            Expect(played * 48000. / initial < 10000., "ASIO retained unbounded input history");
        }
        const double boundary = played * 48000. / initial;
        if (compact) {
            const double minRate = cfg.binauralRate ? 44100. : 8000.;
            const double past = boundary - pcm.BaseFrame();
            const double required = HighQualitySinc::Radius(48000. / minRate);
            Expect(past >= required && past < required + 6,
                   "Queue erase retained the wrong sinc history");
        }
        const unsigned lookahead = initial == 48000. ? 0 : HighQualitySinc::Radius(48000. / initial);
        Expect(driver.ResamplerLookaheadSourceFrames() == lookahead, "Retained history changed playback delay");
        Expect(driver.BufferedFrames(pcm) == original.size() / 2 - static_cast<unsigned>(boundary),
               "Consumed history counted as buffered PCM");
        current->callbacks.sampleRateDidChange(rate);
        driver.Service(pcm, true, 0);
        current->Tick();
        const double step = 48000. / rate;
        for (unsigned i = 0; i < period; ++i) {
            std::array<float, 2> expected{};
            HighQualitySinc::SampleContiguous(boundary + i * step, step, 2,
                                             original.data(), 0, original.size() / 2, expected);
            const double t = std::min(1., double(i + 1) / std::lround(rate * .002));
            for (unsigned ear = 0; ear < 2; ++ear)
                Expect(std::abs(current->memory[ear * 2][i] - expected[ear] * (t * t * (3 - 2 * t))) < 1e-6,
                       "Rate reset used a truncated sinc history");
        }
        driver.Pause();
    };
    for (double rate : {44100., 96000., 8000.}) {
        reopen(48000., rate, false, false);
        for (bool sync : {false, true}) {
            reopen(48000., rate, sync, true);
            reopen(rate == 96000. ? 44100. : 96000., rate, sync, true);
        }
    }
    driverRate = 48000;
    testClockNs = 0;
}

void TestStereoReserve() {
    for (double rate : {44100., 48000., 88200., 96000., 192000., 384000.}) {
        for (long size : {64L, 128L, 256L}) {
            for (bool sync : {false, true}) {
                spatial::AsioDeviceConfig cfg;
                cfg.endpointFilter = L"asio:test";
                cfg.sourceChannels = 2;
                cfg.sourceChannelIndices = {0, 1};
                cfg.asioSampleRate = rate;
                cfg.asioBufferFrames = size;
                spatial::AsioRenderer driver(cfg);
                driver.EnableClockSync(sync);
                spatial::InterleavedPcmQueue pcm(2);
                pcm.AppendFloat(std::vector<float>(2 * 4096, .25f));
                driver.Prime(pcm);
                driver.Start();
                driver.Service(pcm, true, 0);
                const auto expectedPeriods = rate > 48000.
                    ? std::max(sync ? 3L : 2L, static_cast<long>(std::ceil(rate * .008 / size)))
                    : sync ? 3L : 2L;
                const auto expectedFrames = static_cast<std::uint32_t>(expectedPeriods * size);
                const auto initial = driver.Stats()[0];
                Expect(initial.asioRingFrames == expectedFrames &&
                       std::abs(initial.streamLatencyMilliseconds - expectedFrames * 1000. / rate) < 1e-9,
                       "ASIO stereo reserve depth or latency mismatch");
                // The full advertised reserve must actually be available to
                // the driver, even when it exceeds the old four-period ring.
                for (long i = 0; i < expectedPeriods; ++i) current->Tick(i & 1);
                const auto drained = driver.Stats()[0];
                double seconds{};
                Expect(!drained.starvationFrames && !drained.asioRingFrames &&
                       driver.DeviceFrames(seconds) == expectedFrames, "ASIO clustered callbacks exhausted reserve");
                driver.Pause();
            }
        }
    }
    preferred = 128;
    driverRate = 48000;
}

void TestLowLatencyJitUnityBypassAndHighRateReserve() {
    using namespace spatial;
    // 1. At 48 kHz / 128f with lowLatencyJit + clockSync, a small nonzero servo
    //    correction (> 0.001 ppm, < 0.5 ppm) must keep zero-lookahead unity
    //    bypass active, while larger crystal drift (>= 0.5 ppm) seamlessly
    //    engages Sinc resampling using retained history.
    {
        AsioDeviceConfig cfg;
        cfg.endpointFilter = L"asio:test";
        cfg.sourceChannels = 2;
        cfg.sourceChannelIndices = {0, 1};
        cfg.asioSampleRate = 48000.;
        cfg.asioBufferFrames = 128;
        cfg.lowLatencyJit = true;
        preferred = 128;
        driverRate = 48000;
        AsioRenderer driver(cfg);
        driver.EnableClockSync(true);
        InterleavedPcmQueue pcm(2);
        std::vector<float> audio(2 * 32768);
        for (std::size_t f = 0; f < 32768; ++f) {
            audio[2 * f] = 0.25f;
            audio[2 * f + 1] = -0.25f;
        }
        pcm.AppendFloat(std::move(audio));
        driver.Prime(pcm);
        driver.Start();
        driver.Service(pcm, true, 0);
        Expect(driver.ResamplerLookaheadSourceFrames() == 0,
               "48 kHz lowLatencyJit initial lookahead was nonzero");
        Expect(driver.MaximumBufferFrames() == 256,
               "48 kHz lowLatencyJit initial reserve was not 2 periods (256f)");
        Expect(driver.Stats()[0].asioRingFrames == 256,
               "48 kHz lowLatencyJit initial ring fill was not 256f");

        // Feed a tiny +10 ppm clock offset until servo Ppm() is in (0.01, 0.5).
        double elapsedNs = 1'000'000'000.0;
        bool observedSmallServo = false;
        for (unsigned tick = 0; tick < 120; ++tick) {
            elapsedNs += (128.0 / 48000.0) * (1.0 + 10e-6) * 1e9;
            testClockNs = static_cast<std::uint64_t>(std::llround(elapsedNs));
            current->Tick(tick & 1);
            driver.Service(pcm, true, 0);
            driver.DiscardConsumed(pcm);
            const auto stats = driver.Stats()[0];
            if (std::abs(stats.resampleAdjustmentPpm) > 0.01) {
                Expect(std::abs(stats.resampleAdjustmentPpm) < 0.5,
                       "Small servo test overshot 0.5 ppm deadband");
                Expect(driver.ResamplerLookaheadSourceFrames() == 0,
                       "48 kHz lowLatencyJit dropped unity bypass under small nonzero servo correction");
                Expect(driver.MaximumBufferFrames() == 256,
                       "48 kHz lowLatencyJit expanded reserve under small nonzero servo correction");
                Expect(stats.asioRingFrames == 256,
                       "48 kHz lowLatencyJit ring depth changed under small nonzero servo correction");
                const std::size_t half = tick & 1;
                Expect(current->memory[half][0] == 0.25f && current->memory[2 + half][0] == -0.25f,
                       "48 kHz lowLatencyJit unity bypass output was not bit-exact");
                observedSmallServo = true;
                break;
            }
        }
        Expect(observedSmallServo, "ClockRateServo never exceeded 0.01 ppm during small-drift test");

        // Now inject +500 ppm drift so servo exceeds the 0.5 ppm deadband and
        // transitions smoothly into Sinc resampling using retained history.
        bool engagedSinc = false;
        for (unsigned tick = 0; tick < 200; ++tick) {
            elapsedNs += (128.0 / 48000.0) * (1.0 + 500e-6) * 1e9;
            testClockNs = static_cast<std::uint64_t>(std::llround(elapsedNs));
            current->Tick(tick & 1);
            driver.Service(pcm, true, 0);
            driver.DiscardConsumed(pcm);
            const auto stats = driver.Stats()[0];
            Expect(stats.starvationFrames == 0,
                   "48 kHz lowLatencyJit starved during unity->Sinc transition");
            if (std::abs(stats.resampleAdjustmentPpm) >= 0.5 &&
                driver.ResamplerLookaheadSourceFrames() > 0) {
                engagedSinc = true;
                break;
            }
        }
        Expect(engagedSinc, "48 kHz lowLatencyJit did not engage Sinc above 0.5 ppm drift");
        driver.Pause();
        testClockNs = 0;
    }

    // 2. At 96 kHz / 128f, lowLatencyJit must NOT cut the reserve to 2 periods:
    //    Sinc resampling still runs and the 8 ms (6-period = 768f) floor must hold.
    {
        AsioDeviceConfig cfg;
        cfg.endpointFilter = L"asio:test";
        cfg.sourceChannels = 2;
        cfg.sourceChannelIndices = {0, 1};
        cfg.asioSampleRate = 96000.;
        cfg.asioBufferFrames = 128;
        cfg.lowLatencyJit = true;
        preferred = 128;
        driverRate = 96000;
        AsioRenderer driver(cfg);
        driver.EnableClockSync(true);
        InterleavedPcmQueue pcm(2);
        pcm.AppendFloat(std::vector<float>(2 * 4096, 0.25f));
        driver.Prime(pcm);
        driver.Start();
        driver.Service(pcm, true, 0);
        const auto initial = driver.Stats()[0];
        Expect(initial.asioRingFrames == 6U * 128U,
               "96 kHz lowLatencyJit cut ASIO reserve below 6 periods (768f)");
        Expect(driver.ResamplerLookaheadSourceFrames() > 0,
               "96 kHz lowLatencyJit disabled Sinc lookahead");
        for (long i = 0; i < 6; ++i) current->Tick(i & 1);
        const auto drained = driver.Stats()[0];
        double seconds{};
        Expect(drained.starvationFrames == 0 && drained.asioRingFrames == 0 &&
               driver.DeviceFrames(seconds) == 6U * 128U,
               "96 kHz lowLatencyJit 6-period clustered callbacks starved");
        driver.Pause();
    }
    preferred = 128;
    driverRate = 48000;
    testClockNs = 0;
}

void TestMultichannelUnityBypassAndPartialRouting() {
    using namespace spatial;
    // 1. Default 48 kHz 7.1.4 (12ch) and 9.1.6 (16ch) ASIO sessions with
    //    clockSync=true and lowLatencyJit=false must stay on zero-lookahead
    //    bit-exact unity bypass under sub-0.5 ppm servo noise while keeping
    //    3 software periods (384f), then engage HighQualitySincSession with
    //    zero starvation frames once drift reaches >= 0.5 ppm.
    for (std::size_t chCount : {std::size_t{12}, std::size_t{16}}) {
        AsioDeviceConfig cfg;
        cfg.endpointFilter = L"asio:test";
        cfg.sourceChannels = chCount;
        cfg.sourceChannelIndices.resize(chCount);
        for (std::size_t c = 0; c < chCount; ++c) cfg.sourceChannelIndices[c] = c;
        cfg.asioSampleRate = 48000.;
        cfg.asioBufferFrames = 128;
        cfg.lowLatencyJit = false;
        preferred = 128;
        driverRate = 48000;
        testClockNs = 0;

        AsioRenderer driver(cfg);
        driver.EnableClockSync(true);
        InterleavedPcmQueue pcm(chCount);
        constexpr std::size_t kFrames = 32768;
        std::vector<float> audio(chCount * kFrames);
        for (std::size_t f = 0; f < kFrames; ++f) {
            for (std::size_t c = 0; c < chCount; ++c) {
                audio[f * chCount + c] = static_cast<float>((static_cast<int>(c) + 1) * 0.03125f);
            }
        }
        pcm.AppendFloat(std::move(audio));
        driver.Prime(pcm);
        driver.Start();
        driver.Service(pcm, true, 0);

        Expect(driver.ResamplerLookaheadSourceFrames() == 0,
               "48 kHz multichannel non-JIT initial lookahead was nonzero");
        Expect(driver.MaximumBufferFrames() == 384,
               "48 kHz multichannel non-JIT initial reserve was not 3 periods (384f)");
        Expect(driver.Stats()[0].asioRingFrames == 384,
               "48 kHz multichannel non-JIT initial ring fill was not 384f");

        // Feed +10 ppm clock offset until servo Ppm() is in (0.01, 0.5).
        double elapsedNs = 1'000'000'000.0;
        bool observedSmallServo = false;
        for (unsigned tick = 0; tick < 120; ++tick) {
            elapsedNs += (128.0 / 48000.0) * (1.0 + 10e-6) * 1e9;
            testClockNs = static_cast<std::uint64_t>(std::llround(elapsedNs));
            current->Tick(tick & 1);
            driver.Service(pcm, true, 0);
            driver.DiscardConsumed(pcm);
            const auto stats = driver.Stats()[0];
            Expect(stats.starvationFrames == 0,
                   "48 kHz multichannel non-JIT starved under sub-0.5 ppm noise");
            if (std::abs(stats.resampleAdjustmentPpm) > 0.01) {
                Expect(std::abs(stats.resampleAdjustmentPpm) < 0.5,
                       "Multichannel small servo test overshot 0.5 ppm deadband");
                Expect(driver.ResamplerLookaheadSourceFrames() == 0,
                       "48 kHz multichannel non-JIT dropped unity bypass under sub-0.5 ppm drift");
                Expect(driver.MaximumBufferFrames() == 384,
                       "48 kHz multichannel non-JIT changed 3-period reserve under sub-0.5 ppm drift");
                Expect(stats.asioRingFrames == 384,
                       "48 kHz multichannel non-JIT ring depth changed under sub-0.5 ppm drift");
                const std::size_t half = tick & 1;
                for (std::size_t c = 0; c < chCount; ++c) {
                    const float expected = static_cast<float>((static_cast<int>(c) + 1) * 0.03125f);
                    Expect(current->memory[c * 2 + half][0] == expected,
                           "48 kHz multichannel non-JIT unity bypass output was not bit-exact");
                }
                observedSmallServo = true;
                break;
            }
        }
        Expect(observedSmallServo, "Multichannel ClockRateServo never exceeded 0.01 ppm during small-drift test");

        // Inject +500 ppm drift so servo exceeds the 0.5 ppm deadband and engages
        // HighQualitySincSession using retained history with zero starvation frames.
        bool engagedSinc = false;
        for (unsigned tick = 0; tick < 200; ++tick) {
            elapsedNs += (128.0 / 48000.0) * (1.0 + 500e-6) * 1e9;
            testClockNs = static_cast<std::uint64_t>(std::llround(elapsedNs));
            current->Tick(tick & 1);
            driver.Service(pcm, true, 0);
            driver.DiscardConsumed(pcm);
            const auto stats = driver.Stats()[0];
            Expect(stats.starvationFrames == 0,
                   "48 kHz multichannel non-JIT starved during unity->Sinc transition");
            const std::size_t half = tick & 1;
            for (std::size_t c = 0; c < chCount; ++c) {
                Expect(std::isfinite(current->memory[c * 2 + half][0]),
                       "48 kHz multichannel non-JIT emitted non-finite sample during unity->Sinc transition");
            }
            if (std::abs(stats.resampleAdjustmentPpm) >= 0.5 &&
                driver.ResamplerLookaheadSourceFrames() > 0) {
                engagedSinc = true;
                break;
            }
        }
        Expect(engagedSinc, "48 kHz multichannel non-JIT did not engage Sinc above 0.5 ppm drift");
        driver.Pause();
        testClockNs = 0;
    }

    // 2. Partial channel routing (12 source channels routed to 2 output channels
    //    {3, 10} at 96 kHz) must match full 12->12 resampling on the routed
    //    channels within 1e-6f while skipping FIR work on unrouted channels.
    {
        constexpr std::size_t kSrcCh = 12;
        constexpr std::size_t kFrames = 4096;
        constexpr double kTwoPi = 6.283185307179586476925286766559;
        std::vector<float> signal(kSrcCh * kFrames);
        for (std::size_t f = 0; f < kFrames; ++f) {
            for (std::size_t c = 0; c < kSrcCh; ++c) {
                const double freq = 700.0 + 290.0 * static_cast<double>(c);
                signal[f * kSrcCh + c] = static_cast<float>(
                    0.4 * std::sin(kTwoPi * freq * static_cast<double>(f) / 48000.0));
            }
        }

        auto run96k = [&](const std::vector<std::size_t>& route) {
            preferred = 128;
            driverRate = 96000;
            testClockNs = 0;
            AsioDeviceConfig cfg;
            cfg.endpointFilter = L"asio:test";
            cfg.sourceChannels = kSrcCh;
            cfg.sourceChannelIndices = route;
            cfg.asioSampleRate = 96000.;
            cfg.asioBufferFrames = 128;
            cfg.lowLatencyJit = false;
            AsioRenderer driver(cfg);
            driver.EnableClockSync(true);
            InterleavedPcmQueue pcm(kSrcCh);
            pcm.AppendFloat(std::vector<float>(signal));
            driver.Prime(pcm);
            driver.Start();
            driver.Service(pcm, true, 0);
            Expect(driver.ResamplerLookaheadSourceFrames() > 0,
                   "96 kHz partial-routing ASIO disabled Sinc lookahead");
            std::vector<std::vector<float>> captured(route.size());
            double elapsedNs = 1'000'000'000.0;
            for (unsigned tick = 0; tick < 20; ++tick) {
                elapsedNs += (128.0 / 96000.0) * 1e9;
                testClockNs = static_cast<std::uint64_t>(std::llround(elapsedNs));
                current->Tick(tick & 1);
                const std::size_t half = tick & 1;
                for (std::size_t c = 0; c < route.size(); ++c) {
                    captured[c].insert(
                        captured[c].end(),
                        current->memory[c * 2 + half].begin(),
                        current->memory[c * 2 + half].end());
                }
                driver.Service(pcm, true, 0);
                driver.DiscardConsumed(pcm);
                Expect(driver.Stats()[0].starvationFrames == 0,
                       "96 kHz partial-routing ASIO starved");
            }
            driver.Pause();
            testClockNs = 0;
            return captured;
        };

        std::vector<std::size_t> fullRoute(kSrcCh);
        for (std::size_t c = 0; c < kSrcCh; ++c) fullRoute[c] = c;
        const std::vector<std::size_t> partialRoute{3, 10};

        const auto fullOut = run96k(fullRoute);
        const auto partialOut = run96k(partialRoute);
        Expect(partialOut[0].size() == fullOut[3].size() && partialOut[1].size() == fullOut[10].size(),
               "96 kHz partial-routing frame count mismatch");
        for (std::size_t i = 0; i < partialOut[0].size(); ++i) {
            Expect(std::abs(partialOut[0][i] - fullOut[3][i]) <= 1e-6f &&
                   std::abs(partialOut[1][i] - fullOut[10][i]) <= 1e-6f,
                   "96 kHz partial-routing output diverged from full-channel reference");
        }
    }
    preferred = 128;
    driverRate = 48000;
    testClockNs = 0;
}
}

int main() {
    using namespace spatial;
    try {
        LogStage("asio-runtime", "stage 1/10: AudioGapRamp and InterleavedPcmQueue precision");
        for(double rate:{44100.,48000.,96000.,192000.}) {
            AudioGapRamp ramp;ramp.Reset(rate);
            std::array<float,3> preAudio{.25f,-.125f,0.f};
            Expect(!ramp.Process(preAudio,false)&&preAudio[0]==0&&preAudio[1]==0&&preAudio[2]==0,"Pre-audio silence reported active or non-zero");
            std::array<float,3> frame{.25f,-.125f,0.f};
            for(unsigned n=0;n<400;++n){Expect(ramp.Process(frame,true),"Healthy PCM reported inactive");Expect(frame[0]==.25f&&frame[1]==-.125f&&frame[2]==0,"Healthy PCM changed by the gap ramp");}
            const auto length=unsigned(std::lround(rate*.002));float previous=.25f;
            for(unsigned n=0;n<length+5;++n){
                const bool active=ramp.Process(frame,false);
                Expect(active==(n+1<length),"Gap fade-out active state mismatch");
                Expect(frame[0]>=0&&frame[0]<=previous&&previous-frame[0]<.4f/length,"Gap fade-out has a hard edge");
                Expect(frame[1]==-frame[0]/2&&frame[2]==0,"Gap fade-out changed relative channel gain");previous=frame[0];
            }
            Expect(frame[0]==0,"Gap ramp repeated a held sample indefinitely");
            for(unsigned n=0;n<length+5;++n){
                frame={.25f,-.125f,0.f};Expect(ramp.Process(frame,true),"Gap fade-in reported inactive");
                Expect(frame[0]>=previous&&frame[0]<=.25f&&frame[0]-previous<.4f/length,"Gap fade-in has a hard edge");
                Expect(frame[1]==-frame[0]/2&&frame[2]==0,"Gap fade-in split channels");previous=frame[0];
            }
            Expect(frame[0]==.25f,"Gap ramp did not return to exact healthy PCM");
            // ResetPrimedSilent primes the 2 ms smoothstep fade-in from zero immediately
            // on resume, and stays silent across post-reopen underruns until PCM arrives.
            ramp.ResetPrimedSilent(rate);
            Expect(ramp.InGap(),"ResetPrimedSilent did not enter primed silent gap state");
            previous=0.f;
            for(unsigned n=0;n<length+5;++n){
                frame={.25f,-.125f,0.f};
                Expect(ramp.Process(frame,true),"ResetPrimedSilent fade-in reported inactive");
                if(n==0){
                    const double x=1.0/double(length);
                    const double w=x*x*(3.0-2.0*x);
                    Expect(std::abs(frame[0]-float(.25*w))<1e-6f,"ResetPrimedSilent frame 0 did not match smoothstep weight");
                }
                Expect(frame[0]>=previous&&frame[0]<=.25f&&frame[0]-previous<.4f/length,"ResetPrimedSilent fade-in has a hard edge");
                Expect(frame[1]==-frame[0]/2&&frame[2]==0,"ResetPrimedSilent fade-in split channels");
                previous=frame[0];
            }
            Expect(frame[0]==.25f,"ResetPrimedSilent did not return to exact healthy PCM");
            ramp.ResetPrimedSilent(rate);
            for(unsigned n=0;n<8;++n){
                frame={.25f,-.125f,0.f};
                Expect(!ramp.Process(frame,false)&&frame[0]==0&&frame[1]==0&&frame[2]==0,"ResetPrimedSilent post-reopen underrun was not silent");
            }
            previous=0.f;
            for(unsigned n=0;n<length+5;++n){
                frame={.25f,-.125f,0.f};
                Expect(ramp.Process(frame,true),"ResetPrimedSilent underrun-then-resume reported inactive");
                Expect(frame[0]>=previous&&frame[0]<=.25f&&frame[0]-previous<.4f/length,"ResetPrimedSilent underrun-then-resume has a hard edge");
                Expect(frame[1]==-frame[0]/2&&frame[2]==0,"ResetPrimedSilent underrun-then-resume split channels");
                previous=frame[0];
            }
            Expect(frame[0]==.25f,"ResetPrimedSilent underrun-then-resume did not return to exact healthy PCM");
        }
        InterleavedPcmQueue precision(2);
        precision.AppendFloat({1e-8F, -1e-8F});
        Expect(precision.Sample(0,0)==1e-8F && precision.Sample(0,1)==-1e-8F,"float PCM quantized before ASIO");
        // Verify InterleavedPcmQueue fixed ring wrap-around past 262,144 frames,
        // 192,000-frame capacity limit without mutating EndFrame(), non-finite rejection,
        // and HighQualitySinc::SampleRing parity with SampleContiguous across wrap boundaries.
        {
            constexpr std::size_t kCh = 4;
            constexpr std::size_t kBlock = 4096;
            InterleavedPcmQueue straddleQ(kCh);
            Expect(straddleQ.RingCapacity() == 262144, "InterleavedPcmQueue ring capacity mismatch");
            std::vector<float> block(kBlock * kCh);
            auto sampleAt = [](std::uint64_t absF, std::size_t c) -> float {
                const double t = static_cast<double>(absF) / 48000.0;
                return static_cast<float>(
                    0.5 * std::sin(6.28318530717958647692 * (300.0 + 170.0 * static_cast<double>(c)) * t));
            };
            auto fillBlock = [&](std::uint64_t startFrame, std::size_t frames) {
                for (std::size_t f = 0; f < frames; ++f) {
                    for (std::size_t c = 0; c < kCh; ++c) {
                        block[f * kCh + c] = sampleAt(startFrame + f, c);
                    }
                }
            };
            // Advance past 262,144 frames while keeping an 8,192-frame window straddling the wrap boundary.
            std::uint64_t posFrame = 0;
            for (int i = 0; i < 65; ++i) {
                fillBlock(posFrame, kBlock);
                straddleQ.AppendFloat(block.data(), kBlock, (i % 2) == 0);
                posFrame += kBlock;
                if (straddleQ.EndFrame() > 8192) {
                    straddleQ.DiscardBefore(static_cast<double>(straddleQ.EndFrame() - 8192));
                }
            }
            Expect(straddleQ.BaseFrame() < 262144 && straddleQ.EndFrame() > 262144,
                   "Straddle queue did not span 262,144-frame ring boundary");
            // Build contiguous reference of [BaseFrame, EndFrame) and verify Sample(), Frame(), and SampleRing().
            const std::uint64_t refBase = straddleQ.BaseFrame();
            const std::size_t refFrames = straddleQ.FrameCount();
            std::vector<float> contiguous(refFrames * kCh);
            for (std::size_t f = 0; f < refFrames; ++f) {
                const std::uint64_t absF = refBase + f;
                const float* fp = straddleQ.Frame(static_cast<std::int64_t>(absF));
                Expect(fp != nullptr, "Wrapped InterleavedPcmQueue::Frame returned null");
                for (std::size_t c = 0; c < kCh; ++c) {
                    const float ef = sampleAt(absF, c);
                    contiguous[f * kCh + c] = ef;
                    Expect(fp[c] == ef && straddleQ.Sample(absF, c) == static_cast<double>(ef),
                           "Wrapped InterleavedPcmQueue sample mismatch");
                }
            }
            Expect(straddleQ.Frame(static_cast<std::int64_t>(refBase - 1)) == nullptr &&
                   straddleQ.Frame(static_cast<std::int64_t>(straddleQ.EndFrame())) == nullptr,
                   "Out-of-range InterleavedPcmQueue::Frame did not return null");
            for (double step : {0.5, 48000.0 / 44100.0}) {
                for (int offset = -32; offset <= 32; offset += 7) {
                    const double p = 262144.0 + static_cast<double>(offset) + 0.37;
                    std::array<float, kCh> outRing{}, outContig{};
                    HighQualitySinc::SampleRing(
                        p, step, kCh, straddleQ.RingData(), straddleQ.RingCapacity(),
                        static_cast<std::int64_t>(refBase), static_cast<std::int64_t>(straddleQ.EndFrame()),
                        outRing);
                    HighQualitySinc::SampleContiguous(
                        p, step, kCh, contiguous.data(),
                        static_cast<std::int64_t>(refBase), refFrames,
                        outContig);
                    for (std::size_t c = 0; c < kCh; ++c) {
                        Expect(std::abs(outRing[c] - outContig[c]) <= 1e-6f,
                               "SampleRing vs SampleContiguous parity mismatch across wrap boundary");
                    }
                }
            }
            // Verify 192,000-frame buffered capacity limit rejects overflow without mutating EndFrame().
            InterleavedPcmQueue capQ(2);
            std::vector<float> chunk(48000 * 2, 0.25f);
            for (int i = 0; i < 4; ++i) capQ.AppendFloat(chunk.data(), 48000, true);
            Expect(capQ.FrameCount() == 192000 && capQ.EndFrame() == 192000, "Queue did not reach 192,000-frame capacity");
            bool overflowThrew = false;
            try {
                float extra[2]{0.1f, 0.2f};
                capQ.AppendFloat(extra, 1, true);
            } catch (const std::runtime_error&) {
                overflowThrew = true;
            }
            Expect(overflowThrew && capQ.EndFrame() == 192000 && capQ.FrameCount() == 192000,
                   "192,000-frame overflow did not throw cleanly without mutating EndFrame");
            // Verify non-finite rejection when validated=false does not mutate EndFrame().
            capQ.DiscardBefore(1000.0);
            const auto endBeforeNan = capQ.EndFrame();
            bool nanThrew = false;
            try {
                float bad[2]{std::numeric_limits<float>::quiet_NaN(), 0.0f};
                capQ.AppendFloat(bad, 1, false);
            } catch (const std::runtime_error&) {
                nanThrew = true;
            }
            Expect(nanThrew && capQ.EndFrame() == endBeforeNan,
                   "Non-finite AppendFloat mutated EndFrame or failed to throw");
        }
        LogStage("asio-runtime", "stage 2/10: 16-channel mapping, pause, underrun, reset, diagnostics, failure cleanup");
        AsioDeviceConfig config;
        config.name=L"ASIO";
        config.endpointFilter=L"asio:test";
        config.sourceChannels=16;
        for(int i=0;i<16;++i) { config.sourceChannelIndices.push_back(i); config.physicalChannels.push_back(31-i); }
        const auto diagRoot=std::filesystem::temp_directory_path()/(L"SpatialASIO-AsioTest-"+std::to_wstring(GetCurrentProcessId()));std::filesystem::create_directories(diagRoot);
        const auto profile=diagRoot/L"profile.ini";std::ofstream(profile)<<"test";
        Diagnostics diagnostics(diagRoot,profile);
        {
            AsioRenderer renderer(config);
            renderer.SetDiagnostics(&diagnostics);
            for(int c=0;c<16;++c) {
                Expect(current->buffers[c].channelNum==31-c,"physical mapping lost");
                for(float x:current->memory[c*2]) Expect(x==0,"initial buffer not silent");
            }
            InterleavedPcmQueue queue(16);
            std::vector<std::int16_t> samples(512*16);
            for(int f=0;f<512;++f) for(int c=0;c<16;++c) samples[f*16+c]=static_cast<std::int16_t>(1024*(c+1));
            queue.Append(std::move(samples)); renderer.Prime(queue); renderer.Start();
            renderer.Service(queue,true,0); current->Tick();
            for(int c=0;c<16;++c) Expect(std::abs(current->memory[c*2][63]-(c+1)/32.f)<1e-6,"channel sample mismatch");
            const auto beforePause=renderer.Stats()[0].clockSeconds;
            renderer.Pause();
            Expect(!current->running && !renderer.IsStarted(),"pause did not stop callbacks");
            Expect(renderer.Stats()[0].clockSeconds==beforePause,"pause advanced the hardware clock");
            renderer.Start();
            // Producer pause drains two periods, then fades out over 2 ms (96 frames at 48 kHz)
            // before holding exact silence and counting exact missing frames.
            current->Tick(1); current->Tick();
            Expect(renderer.Stats()[0].starvationFrames==128,"underrun count mismatch");
            for(int c=0;c<16;++c){
                const double edge=double(c+1)/32.0;
                float prev=static_cast<float>(edge);
                for(int f=0;f<96;++f){
                    const double x=double(f+1)/96.0;
                    const double w=x*x*(3.0-2.0*x);
                    const float expected=static_cast<float>(edge*(1.0-w));
                    const float actual=current->memory[c*2][static_cast<std::size_t>(f)];
                    Expect(std::abs(actual-expected)<1e-6f,"underrun fade-out did not match 2 ms smoothstep");
                    Expect(actual>=0.0f&&actual<=prev,"underrun fade-out was not monotonic");
                    prev=actual;
                }
                for(int f=96;f<128;++f){
                    Expect(current->memory[c*2][static_cast<std::size_t>(f)]==0.0f,"underrun tail after 2 ms fade-out was not silent");
                }
            }
            // Buffer-size/reset requests rebuild on Service, preserving source at callback consumption.
            preferred=64;
            Expect(current->callbacks.asioMessage(kAsioBufferSizeChange,64,nullptr,nullptr)==1,"reset not acknowledged");
            renderer.Service(queue,true,0);
            Expect(opens==2 && disposes==1 && renderer.Stats()[0].bufferFrames==64,"reset lifecycle failed");
            current->Tick(); current->Tick(1);
            renderer.Stop();
        }
        Expect(opens==releases && disposes==2 && stops==3,"driver leaked after stop/pause");
        failCreate=1;
        bool failed=false; try { AsioRenderer bad(config); } catch(...) { failed=true; }
        Expect(failed && opens==releases,"createBuffers failure leaked driver");
        failCreate=0;
        { AsioRenderer next(config); }
        Expect(opens==releases,"driver could not reopen after failure");
        diagnostics.Finish(true);Expect(!diagnostics.Failed()&&diagnostics.Dropped()==0,"ASIO diagnostics failed");
        {
            std::ifstream manifestFile(diagnostics.Directory()/L"manifest.json");
            std::string manifestText((std::istreambuf_iterator<char>(manifestFile)),{});
            Expect(manifestText.find("\"schema\":\"SpatialASIO.Diagnostics.v1\"")!=std::string::npos,"diagnostics manifest schema missing");
            Expect(manifestText.find("\"retainedSessions\":3")!=std::string::npos&&manifestText.find("\"rawRollingMiB\":640")!=std::string::npos,"diagnostics manifest rolling fields missing");
            Expect(manifestText.find("\"maxIncidents\"")==std::string::npos&&manifestText.find("\"incidentPostSeconds\"")==std::string::npos&&manifestText.find("\"incidentAppendSegments\"")==std::string::npos,"diagnostics manifest still advertises removed incident capture fields");
        }
        std::ifstream recorded(diagnostics.Directory()/L"asio-0.sad",std::ios::binary);
        DiagnosticHeader header{};AsioDiagnostic info{};recorded.read(reinterpret_cast<char*>(&header),sizeof(header));recorded.read(reinterpret_cast<char*>(&info),sizeof(info));
        Expect(header.kind==3&&info.frames==128&&info.channels==16&&info.missing==0,"ASIO evidence header mismatch");
        std::array<float,128> channel{};for(int c=0;c<16;++c){recorded.read(reinterpret_cast<char*>(channel.data()),sizeof(channel));for(auto sample:channel)Expect(sample==(c+1)/32.f,"diagnostics differs from actual driver buffer");}
        recorded.close();Expect(std::filesystem::weakly_canonical(diagRoot).parent_path()==std::filesystem::weakly_canonical(std::filesystem::temp_directory_path()),"unsafe cleanup");std::filesystem::remove_all(diagRoot);
        LogStage("asio-runtime", "stage 3/10: silent start and clock-drift pacing");
        // Reproduce gradual depletion with a +500 ppm callback clock and a
        // QPC-paced worker. The corrected scheduling must retain every sample,
        // without changing the ASIO buffer size or interpolating at 48 kHz.
        preferred=128;
        AsioDeviceConfig clockConfig;
        clockConfig.name=L"ASIO";
        clockConfig.endpointFilter=L"asio:test";
        clockConfig.sourceChannels=2;
        clockConfig.sourceChannelIndices={0,1};
        clockConfig.physicalChannels={0,1};
        TestCallbackLifetime(clockConfig);
        TestStereoReserve();
        TestLowLatencyJitUnityBypassAndHighRateReserve();
        TestMultichannelUnityBypassAndPartialRouting();
        TestSincHistoryOnReopen();
        // DVS can block start() for 500 ms. Start before capture with silence,
        // keep source frame zero across a long idle, then arm the same running
        // driver. Waiting/partial prebuffer must not leak or consume audio.
        {
            slowStart=true;AsioRenderer driver(clockConfig);
            InterleavedPcmQueue pcm(2);driver.Start();slowStart=false;
            Expect(driver.IsStarted()&&driver.RequiredWriteFrame()==0,"silent start released PCM deadline");
            pcm.AppendFloat(std::vector<float>(64*2,.125f));
            for(unsigned n=0;n<400;++n){driver.Service(pcm,false,0);current->Tick();}
            Expect(driver.Stats()[0].sourceFrame==0&&driver.BufferedFrames(pcm)==64,"idle start consumed capture samples");
            Expect(driver.Stats()[0].starvationFrames==0,"waiting for capture counted as starvation");
            for(float x:current->memory[0])Expect(x==0,"partial prebuffer leaked to output");
            pcm.AppendFloat(std::vector<float>(192*2,.25f));driver.Prime(pcm);driver.Service(pcm,true,0);
            current->Tick();
            for(unsigned f=0;f<128;++f)Expect(current->memory[0][f]==(f<64?.125f:.25f),"silent-start handoff skipped or replayed PCM");
            current->Tick(1);Expect(driver.Stats()[0].starvationFrames==0,"primed handoff starved");
            Expect(driver.Stats()[0].sourceFrame==256,"silent start became permanent source offset");driver.Pause();
        }
        auto clockRun=[&](bool paced){
            AsioRenderer driver(clockConfig);InterleavedPcmQueue pcm(2);
            auto sample=[](std::uint64_t f,unsigned c){return static_cast<float>((f+17*c)%997)/2048.f;};
            auto append=[&](std::uint64_t until){const auto first=pcm.EndFrame();std::vector<float> block;block.reserve(static_cast<std::size_t>(until-first)*2);for(auto f=first;f<until;++f)for(unsigned c=0;c<2;++c)block.push_back(sample(f,c));pcm.AppendFloat(std::move(block));};
            append(256);driver.Prime(pcm);driver.Start();driver.Service(pcm,true,0);
            for(std::uint64_t n=0;n<10000;++n){
                current->Tick();
                if(paced)for(unsigned c=0;c<2;++c)for(unsigned f=0;f<128;++f)if(current->memory[c*2][f]!=sample(n*128+f,c))throw std::runtime_error("clock pacing sample mismatch: callback="+std::to_string(n)+" frame="+std::to_string(f)+" channel="+std::to_string(c)+" actual="+std::to_string(current->memory[c*2][f])+" expected="+std::to_string(sample(n*128+f,c))+" missing="+std::to_string(driver.Stats()[0].starvationFrames));
                const auto wall=256+static_cast<std::uint64_t>((n+1)*128/1.0005);
                // Input and output audio clocks are close to each other but
                // both differ from QPC (+490 vs +500 ppm in this stress case).
                const auto captured=512+static_cast<std::uint64_t>((n+1)*128*1.00049/1.0005);
                const auto until=paced?OutputDeadline(wall,pcm.EndFrame(),captured,driver.RequiredWriteFrame()):std::max(wall,pcm.EndFrame());
                append(until);driver.Service(pcm,true,0);driver.DiscardConsumed(pcm);
            }
            const auto missing=driver.Stats()[0].starvationFrames;driver.Pause();return missing;
        };
        Expect(clockRun(false)>100,"clock drift regression did not reproduce old starvation");
        Expect(clockRun(true)==0,"sample-clock pacing still starves");
        LogStage("asio-runtime", "stage 4/10: synchronized underrun and HQ ASIO 44.1/48/96/192 kHz EOF/reset");
        {
            // In synchronized live mode a real underrun preserves source frames
            // and recovers with a 2 ms ramp without a clock-rate jump.
            AsioRenderer driver(clockConfig);driver.EnableClockSync();
            InterleavedPcmQueue pcm(2);pcm.AppendFloat(std::vector<float>(2048*2,.125f));
            driver.Prime(pcm);driver.Start();driver.Service(pcm,true,0);
            current->Tick();current->Tick();current->Tick();
            Expect(driver.Stats()[0].starvationFrames==0,"Clustered callbacks exhausted HQ precomputed headroom");
            current->Tick();
            Expect(driver.Stats()[0].starvationFrames==128,"Synchronized underrun count mismatch");
            driver.Service(pcm,true,0);
            Expect(driver.Stats()[0].sourceFrame>767&&driver.Stats()[0].sourceFrame<769,"Underrun skipped or corrupted preserved source frames");
            // Live recovery ramps for 2 ms; healthy audio after the transition
            // is exact and both channels use the same envelope.
            current->Tick();
            for(unsigned f=0;f<128;++f){
                const auto v=current->memory[0][f];
                Expect(v>=0&&v<=.125f&&v==current->memory[2][f],"Underrun ramp overshot or split channel phase");
                if(f)Expect(v>=current->memory[0][f-1]&&v-current->memory[0][f-1]<.0021f,"Underrun recovery introduced a hard edge");
                if(f>=95)Expect(std::abs(v-.125f)<1e-7,"Underrun recovery changed steady PCM");
            }
            Expect(std::abs(driver.Stats()[0].resampleAdjustmentPpm)<10,"A short dropout became a clock-rate jump");driver.Pause();
        }
        for(double rate:{44100.,48000.,96000.,192000.}){
            // Exercise the actual producer/callback through a buffer rebuild,
            // including the last sinc lookahead at EOF, at each device rate.
            clockConfig.asioSampleRate=rate;preferred=128;
            AsioRenderer driver(clockConfig);driver.EnableClockSync();
            InterleavedPcmQueue pcm(2);std::vector<float> signal(4096*2);
            for(unsigned f=0;f<4096;++f){signal[f*2]=.125f;signal[f*2+1]=-.125f;}
            pcm.AppendFloat(std::move(signal));driver.SetInputComplete();driver.Prime(pcm);driver.Start();
            double elapsed=0;unsigned nonzero=0;
            for(unsigned tick=0;tick<300;++tick){
                if(tick==4){preferred=64;current->callbacks.asioMessage(kAsioBufferSizeChange,64,nullptr,nullptr);}
                driver.Service(pcm,false,0);const auto frames=driver.Stats()[0].bufferFrames;
                elapsed+=frames/rate;testClockNs=1'000'000'000+std::uint64_t(elapsed*1e9);current->Tick();
                for(unsigned f=0;f<frames;++f){const auto value=current->memory[0][f];
                    Expect(std::isfinite(value)&&value>=0&&value<.15f,"HQ EOF/reset introduced an invalid sample");
                    Expect(current->memory[2][f]==-value,"HQ EOF/reset split channel phase");
                    if(value!=0)++nonzero;
                }
                driver.DiscardConsumed(pcm);
            }
            Expect(nonzero==std::ceil(4096*rate/48000),"HQ EOF/reset skipped or replayed source frames");
            Expect(driver.Stats()[0].sourceFrame==4096,"HQ EOF/reset source cursor passed the final sample");
            Expect(!driver.Stats()[0].clockDiscontinuities,"EOF padding triggered a clock discontinuity");
            Expect(!driver.Stats()[0].starvationFrames&&driver.MinimumFramesAvailable(pcm)==0,"HQ EOF/reset failed to drain");
            driver.Pause();testClockNs=0;
            std::cout<<"HQ ASIO "<<rate<<" Hz: EOF frames="<<nonzero<<", buffer reset passed\n"<<std::flush;
        }
        {
            // Verify ASIO reopen on buffer-size reset primes AudioGapRamp into silence
            // so frame 0 fades in via the 2 ms smoothstep instead of jumping to 100% FS.
            preferred=128;driverRate=48000;testClockNs=0;
            AsioDeviceConfig resetCfg;
            resetCfg.name=L"ResetRampCheck";resetCfg.endpointFilter=L"asio:test";
            resetCfg.sourceChannels=2;resetCfg.sourceChannelIndices={0,1};resetCfg.physicalChannels={0,1};
            resetCfg.asioSampleRate=48000;resetCfg.asioBufferFrames=128;
            resetCfg.reopenOnReset=true;
            AsioRenderer driver(resetCfg);
            InterleavedPcmQueue pcm(2);
            std::vector<float> dc(4096*2);
            for(unsigned f=0;f<4096;++f){dc[f*2]=.25f;dc[f*2+1]=-.25f;}
            pcm.AppendFloat(std::move(dc));
            driver.Prime(pcm);driver.Start();
            driver.Service(pcm,true,0);current->Tick();
            Expect(current->memory[0][0]==.25f&&current->memory[2][0]==-.25f,"Initial ASIO playback was not bit-exact");
            preferred=64;
            Expect(current->callbacks.asioMessage(kAsioBufferSizeChange,64,nullptr,nullptr)==1,"Reset ramp buffer change rejected");
            driver.Service(pcm,true,0);
            const unsigned rampLength=96;
            float prev=0.f;
            for(unsigned tick=0;tick<2;++tick){
                if(tick>0)driver.Service(pcm,true,0);
                current->Tick();
                for(unsigned f=0;f<64;++f){
                    const unsigned idx=tick*64+f;
                    const float v=current->memory[0][f];
                    if(idx==0){
                        const double x=1.0/double(rampLength);
                        const double w=x*x*(3.0-2.0*x);
                        Expect(std::abs(v-float(.25*w))<1e-6f,"ASIO reset frame 0 jumped instead of fading in from zero");
                    }
                    Expect(v>=prev&&v<=.25f&&v-prev<.4f/rampLength,"ASIO reset fade-in had a hard edge");
                    Expect(current->memory[2][f]==-v,"ASIO reset fade-in split channel polarity");
                    if(idx>=rampLength-1)Expect(std::abs(v-.25f)<1e-6f,"ASIO reset fade-in did not reach steady PCM");
                    prev=v;
                }
            }
            driver.Pause();
            preferred=128;driverRate=48000;
        }
        Expect(opens==releases,"HQ reset/EOF leaked driver");
        LogStage("asio-runtime", "stage 5/10: direct ClockRateServo verification");
        // Direct ClockRateServo verification: steady drift tracking, stalled
        // frame-count detection, and MarkDiscontinuity idempotency.
        {
            ClockRateServo driftServo;
            std::uint64_t t=1'000'000'000ULL;
            double consumed=0;
            const double periodNs=128.0*1e9/48000.0;
            for(unsigned i=0;i<1500;++i){
                t+=static_cast<std::uint64_t>(std::llround(periodNs));
                consumed+=128.0*0.9995; // +500 ppm QPC vs consumed
                driftServo.Observe(t,consumed);
            }
            Expect(driftServo.Resets()==0,"Steady oscillator drift caused a false clock reset");
            Expect(driftServo.Ppm()>200.0&&driftServo.Ppm()<=2000.0,"Servo did not track steady oscillator drift");

            ClockRateServo stallServo;
            t=1'000'000'000ULL;
            consumed=0;
            for(unsigned i=0;i<200;++i){
                t+=static_cast<std::uint64_t>(std::llround(periodNs));
                consumed+=128.0;
                stallServo.Observe(t,consumed);
            }
            Expect(stallServo.Resets()==0,"Healthy warmup triggered a reset");
            for(unsigned i=0;i<19;++i){
                t+=static_cast<std::uint64_t>(std::llround(periodNs));
                stallServo.Observe(t,consumed); // Frozen consumed across 50.67 ms
            }
            Expect(stallServo.Resets()==1,"Consecutive stalled observations counted multiple resets");
            double maxAbsPpm=std::abs(stallServo.Ppm());
            const unsigned fiveSecCallbacks=static_cast<unsigned>(std::lround(5.0*48000.0/128.0));
            for(unsigned i=0;i<fiveSecCallbacks;++i){
                t+=static_cast<std::uint64_t>(std::llround(periodNs));
                consumed+=128.0;
                stallServo.Observe(t,consumed);
                if(i==0)Expect(std::abs(stallServo.Ppm())<=50.0,"First recovery observation after stall exceeded 50 ppm bound");
                maxAbsPpm=std::max(maxAbsPpm,std::abs(stallServo.Ppm()));
            }
            Expect(stallServo.Resets()==1,"Healthy playback after stall triggered extra resets");
            Expect(maxAbsPpm<=50.0,"Stall recovery exceeded 50 ppm bound");
            Expect(std::abs(stallServo.Ppm())<=10.0,"Stall recovery end ppm exceeded 10 ppm");
            Expect(std::abs(stallServo.PhaseMs())<=1.0,"Stall recovery end phase exceeded 1 ms");

            ClockRateServo gapServo;
            t=1'000'000'000ULL;
            consumed=0;
            for(unsigned i=0;i<200;++i){
                t+=static_cast<std::uint64_t>(std::llround(periodNs));
                consumed+=128.0;
                gapServo.Observe(t,consumed);
            }
            for(unsigned i=0;i<19;++i)gapServo.MarkDiscontinuity();
            Expect(gapServo.Resets()==1,"Repeated MarkDiscontinuity counted multiple resets");
            maxAbsPpm=std::abs(gapServo.Ppm());
            t+=static_cast<std::uint64_t>(std::llround(19.0*periodNs));
            for(unsigned i=0;i<fiveSecCallbacks;++i){
                t+=static_cast<std::uint64_t>(std::llround(periodNs));
                consumed+=128.0;
                gapServo.Observe(t,consumed);
                if(i==0)Expect(std::abs(gapServo.Ppm())<=50.0,"First recovery observation after MarkDiscontinuity exceeded 50 ppm bound");
                maxAbsPpm=std::max(maxAbsPpm,std::abs(gapServo.Ppm()));
            }
            Expect(gapServo.Resets()==1,"Healthy playback after MarkDiscontinuity triggered extra resets");
            Expect(maxAbsPpm<=50.0,"MarkDiscontinuity recovery exceeded 50 ppm bound");
            Expect(std::abs(gapServo.Ppm())<=10.0,"MarkDiscontinuity end ppm exceeded 10 ppm");
            Expect(std::abs(gapServo.PhaseMs())<=1.0,"MarkDiscontinuity end phase exceeded 1 ms");

            // Seqlock clockGapEpoch race rejection: if starvation increments clockGapEpoch
            // and a subsequent normal callback advances clockSequence between the initial
            // gapEpoch load and the post-seqlock recheck, Fill() must call MarkDiscontinuity()
            // and discard the raced sample with zero false ppm drift.
            {
                ClockRateServo raceServo;
                std::atomic<std::uint64_t> seq{0}, ns{0}, epoch{0};
                std::atomic<double> cons{0};
                std::uint64_t seenSeq = 0, seenEpoch = 0, cbIndex = 0;
                double simCons = 0.0;
                auto publishNormal = [&]() {
                    ++cbIndex;
                    const auto simNs = 1'000'000'000ULL + static_cast<std::uint64_t>(std::llround(double(cbIndex) * periodNs));
                    simCons += 128.0;
                    seq.fetch_add(1, std::memory_order_acq_rel);
                    ns.store(simNs, std::memory_order_relaxed);
                    cons.store(simCons, std::memory_order_relaxed);
                    seq.fetch_add(1, std::memory_order_release);
                };
                auto readSeqlock = [&](bool injectRaceAfterInitialLoad) {
                    const auto gapEpoch = epoch.load(std::memory_order_acquire);
                    if (gapEpoch != seenEpoch) {
                        raceServo.MarkDiscontinuity();
                        seenEpoch = gapEpoch;
                        seenSeq = seq.load(std::memory_order_acquire);
                    } else {
                        if (injectRaceAfterInitialLoad) {
                            // 90 starved periods (~240 ms) followed by 1 normal callback.
                            for (unsigned s = 0; s < 90; ++s) {
                                ++cbIndex;
                                epoch.fetch_add(1, std::memory_order_release);
                            }
                            publishNormal();
                        }
                        for (unsigned attempt = 0; attempt < 3; ++attempt) {
                            const auto sequence = seq.load(std::memory_order_acquire);
                            if (sequence & 1) continue;
                            const auto stamp = ns.load(std::memory_order_relaxed);
                            const auto frame = cons.load(std::memory_order_relaxed);
                            if (sequence != seq.load(std::memory_order_acquire)) continue;
                            const auto latestGapEpoch = epoch.load(std::memory_order_acquire);
                            if (latestGapEpoch != gapEpoch) {
                                raceServo.MarkDiscontinuity();
                                seenEpoch = latestGapEpoch;
                                seenSeq = seq.load(std::memory_order_acquire);
                                break;
                            }
                            if (sequence != seenSeq) {
                                raceServo.Observe(stamp, frame);
                                seenSeq = sequence;
                            }
                            break;
                        }
                    }
                };
                for (unsigned i = 0; i < 200; ++i) {
                    publishNormal();
                    readSeqlock(false);
                }
                const double ppmBeforeRace = raceServo.Ppm();
                Expect(raceServo.Resets() == 0 && std::abs(ppmBeforeRace) < 1e-3, "Seqlock race warmup drifted");
                readSeqlock(true);
                Expect(raceServo.Resets() == 1, "Seqlock race did not trigger MarkDiscontinuity");
                Expect(raceServo.Ppm() == ppmBeforeRace, "Seqlock race injected false ppm drift");
                for (unsigned i = 0; i < 200; ++i) {
                    publishNormal();
                    readSeqlock(false);
                }
                Expect(raceServo.Resets() == 1, "Post-race normal callbacks triggered extra resets");
                Expect(std::abs(raceServo.Ppm()) < 1e-3, "Post-race normal callbacks showed residual ppm drift");
            }
        }
        // Synthetic-signal AsioRenderer matrix: 1 kHz sine and linear ramp,
        // 48 kHz and 96 kHz, 64/128/256 buffer frames, full (50.67 ms) and
        // partial (half-buffer) underruns.
        LogStage("asio-runtime", "stage 6/10: starvation clock-servo matrix (24 cells)");
        {
            struct RuntimeCellAdapter {
                int signalKind = 0;
                long bufFrames = 128;
                AsioRenderer driver;
                InterleavedPcmQueue pcm{2};
                double maxAbsPpm = 0.0;

                static AsioDeviceConfig MakeConfig(double rate, long frames) {
                    AsioDeviceConfig cfg;
                    cfg.name = L"Starvation recovery";
                    cfg.endpointFilter = L"asio:test";
                    cfg.sourceChannels = 2;
                    cfg.sourceChannelIndices = {0, 1};
                    cfg.physicalChannels = {0, 1};
                    cfg.asioBufferFrames = frames;
                    cfg.asioSampleRate = rate;
                    cfg.reopenOnReset = false;
                    return cfg;
                }
                RuntimeCellAdapter(int kind, double rate, long frames)
                    : signalKind(kind), bufFrames(frames), driver(MakeConfig(rate, frames)) {
                    driver.EnableClockSync(true);
                }
                std::uint64_t sincRadius() const { return driver.ResamplerLookaheadSourceFrames(); }
                void submitTo(std::uint64_t targetEnd) {
                    const auto first = pcm.EndFrame();
                    if (targetEnd <= first) return;
                    std::vector<float> block;
                    block.reserve(static_cast<std::size_t>(targetEnd - first) * 2);
                    for (auto f = first; f < targetEnd; ++f) {
                        const float v = static_cast<float>(asio_test::StarvationSignalValue(signalKind, static_cast<double>(f)));
                        block.push_back(v);
                        block.push_back(-v);
                    }
                    pcm.AppendFloat(std::move(block));
                }
                void primeAndStart(std::uint64_t initialFrames) {
                    submitTo(initialFrames);
                    driver.Prime(pcm);
                    driver.Start();
                }
                void service(const char*) { driver.Service(pcm, true, 0); }
                void discardConsumed() { driver.DiscardConsumed(pcm); }
                EndpointRenderStats stats() const { return driver.Stats()[0]; }
                std::uint64_t requiredWriteFrame() const { return driver.RequiredWriteFrame(); }
                void drainBeforeFault(const asio_test::ClockTicker& tick) {
                    for (unsigned guard = 0; guard < 16 && driver.Stats()[0].asioRingFrames >= static_cast<std::uint32_t>(bufFrames); ++guard) {
                        driver.Service(pcm, true, 0);
                        tick();
                    }
                    Expect(driver.Stats()[0].clockDiscontinuities == 0,
                           "Warmup or clean drain triggered unexpected clock reset");
                }
                void injectPartialFault(double sourceBeforeFault, double nominalStep, const asio_test::ClockTicker& tick) {
                    const auto ringBefore = driver.Stats()[0].asioRingFrames;
                    const long half = bufFrames / 2;
                    if (ringBefore < static_cast<std::uint32_t>(half)) {
                        const auto partialEnd = static_cast<std::uint64_t>(
                            std::ceil(sourceBeforeFault + static_cast<double>(half - static_cast<long>(ringBefore)) * nominalStep +
                                      static_cast<double>(driver.ResamplerLookaheadSourceFrames())));
                        submitTo(partialEnd);
                        driver.Service(pcm, true, 0);
                    }
                    const auto queued = driver.Stats()[0].asioRingFrames;
                    const auto added = queued - ringBefore;
                    Expect(queued > 0 && queued < static_cast<std::uint32_t>(bufFrames),
                           "Partial underrun setup did not produce a half-filled ring");
                    tick();
                    const auto st = driver.Stats()[0];
                    Expect(st.starvationFrames > 0 && st.starvationFrames < static_cast<std::uint64_t>(bufFrames),
                           "Partial underrun did not record partial-buffer starvation");
                    Expect(std::abs(st.sourceFrame - (sourceBeforeFault + static_cast<double>(added) * nominalStep)) < 1.5,
                           "Partial underrun skipped source frames");
                }
                void onRecoveryStart(const EndpointRenderStats& faultStats, double) {
                    maxAbsPpm = std::abs(faultStats.resampleAdjustmentPpm);
                }
                void onRecoveryTick(unsigned i, const EndpointRenderStats& st, double, double) {
                    if (i == 0) {
                        Expect(std::abs(st.resampleAdjustmentPpm) <= 50.0,
                               "First recovery frame rate correction exceeded 50 ppm bound");
                    }
                    maxAbsPpm = std::max(maxAbsPpm, std::abs(st.resampleAdjustmentPpm));
                }
                void onRecoveryComplete(const EndpointRenderStats& endStats) const {
                    Expect(endStats.clockDiscontinuities == 1,
                           "Starvation recovery did not record exactly one reset per stall");
                    Expect(maxAbsPpm <= 50.0, "Starvation recovery max(|ppm|) exceeded 50 ppm");
                    Expect(std::abs(endStats.resampleAdjustmentPpm) <= 10.0,
                           "Starvation recovery |end_ppm| exceeded 10 ppm");
                    Expect(std::abs(endStats.phaseErrorMilliseconds) <= 1.0,
                           "Starvation recovery |end_phase_ms| exceeded 1.0 ms");
                }
                void close() { driver.Pause(); }
            };
            asio_test::RunStarvationMatrix("asio-runtime", "stage 6/10 progress",
                [](int signalKind, double rate, long bufFrames) {
                    return RuntimeCellAdapter(signalKind, rate, bufFrames);
                });
            std::cout<<"ASIO starvation clock-servo matrix (24 cells: sine/ramp x 48/96 kHz x 64/128/256 x full/partial) passed\n"<<std::flush;
        }
        // Recovery path when a device reset arrives during a starvation stall
        // (both serviced stall with format change 48 kHz/128 -> 96 kHz/256 and
        // unserviced stall before Fill observes clockGapEpoch).
        LogStage("asio-runtime", "stage 7/10: stall-during-reset recovery (serviced + unserviced)");
        {
            struct RuntimeResetAdapter {
                long initialBuf = 128;
                bool serviceDuringStall = true;
                std::uint64_t expectedDiscontinuities = 0;
                AsioRenderer driver;
                InterleavedPcmQueue pcm{2};
                double maxAbsPpm = 0.0;

                static AsioDeviceConfig MakeConfig(double rate, long frames) {
                    AsioDeviceConfig cfg;
                    cfg.name = L"Stall reset recovery";
                    cfg.endpointFilter = L"asio:test";
                    cfg.sourceChannels = 2;
                    cfg.sourceChannelIndices = {0, 1};
                    cfg.physicalChannels = {0, 1};
                    cfg.asioBufferFrames = frames;
                    cfg.asioSampleRate = rate;
                    cfg.reopenOnReset = true;
                    return cfg;
                }
                RuntimeResetAdapter(double rate, long frames, bool serviced)
                    : initialBuf(frames),
                      serviceDuringStall(serviced),
                      expectedDiscontinuities(serviced ? 1ULL : 0ULL),
                      driver(MakeConfig(rate, frames)) {
                    driver.EnableClockSync(true);
                }
                void submitTo(std::uint64_t targetEnd) {
                    const auto first = pcm.EndFrame();
                    if (targetEnd <= first) return;
                    std::vector<float> block;
                    block.reserve(static_cast<std::size_t>(targetEnd - first) * 2);
                    for (auto f = first; f < targetEnd; ++f) {
                        const float v = static_cast<float>(asio_test::StarvationSignalValue(0, static_cast<double>(f)));
                        block.push_back(v);
                        block.push_back(-v);
                    }
                    pcm.AppendFloat(std::move(block));
                }
                void primeAndStart(std::uint64_t initialFrames) {
                    submitTo(initialFrames);
                    driver.Prime(pcm);
                    driver.Start();
                }
                void service(const char*) { driver.Service(pcm, true, 0); }
                void discardConsumed() { driver.DiscardConsumed(pcm); }
                EndpointRenderStats stats() const { return driver.Stats()[0]; }
                std::uint64_t requiredWriteFrame() const { return driver.RequiredWriteFrame(); }
                void drainBeforeStall(const asio_test::ClockTicker& tick) {
                    for (unsigned guard = 0; guard < 16 && driver.Stats()[0].asioRingFrames >= static_cast<std::uint32_t>(initialBuf); ++guard) {
                        driver.Service(pcm, true, 0);
                        tick();
                    }
                    Expect(driver.Stats()[0].starvationFrames == 0 && driver.Stats()[0].clockDiscontinuities == 0,
                           "Stall-reset clean drain failed");
                }
                void induceStall(const asio_test::ClockTicker& tick) {
                    for (unsigned i = 0; i < 6; ++i) {
                        tick();
                        if (serviceDuringStall && i < 4) driver.Service(pcm, true, 0);
                    }
                    Expect(driver.Stats()[0].clockDiscontinuities == expectedDiscontinuities,
                           "Unexpected discontinuity count during stall before reset");
                }
                void onReopened(const EndpointRenderStats& reopened, double, double, long, double) {
                    Expect(std::abs(reopened.resampleAdjustmentPpm) < 1e-9,
                           "Stall-reset did not reset clockServo");
                    Expect(reopened.clockDiscontinuities == expectedDiscontinuities,
                           "Stall-reset triggered spurious discontinuity on reopen");
                    maxAbsPpm = 0.0;
                }
                void onRecoveryTick(unsigned i, const EndpointRenderStats& st, long, double) {
                    if (i == 0) {
                        Expect(std::abs(st.resampleAdjustmentPpm) <= 50.0,
                               "First post-reset callback rate correction exceeded 50 ppm");
                    }
                    maxAbsPpm = std::max(maxAbsPpm, std::abs(st.resampleAdjustmentPpm));
                    Expect(st.clockDiscontinuities == expectedDiscontinuities,
                           "Spurious discontinuity after stall-reset reopen");
                }
                void onRecoveryComplete(const EndpointRenderStats& endStats) const {
                    Expect(maxAbsPpm <= 50.0, "Stall-reset recovery max(|ppm|) exceeded 50 ppm");
                    Expect(std::abs(endStats.resampleAdjustmentPpm) <= 10.0,
                           "Stall-reset recovery |end_ppm| exceeded 10 ppm");
                    Expect(std::abs(endStats.phaseErrorMilliseconds) <= 1.0,
                           "Stall-reset recovery |end_phase_ms| exceeded 1.0 ms");
                }
                void close() { driver.Pause(); }
            };
            asio_test::RunStallDuringReset([](double rate, long frames) {
                return RuntimeResetAdapter(rate, frames, true);
            });
            asio_test::RunStallDuringReset([](double rate, long frames) {
                return RuntimeResetAdapter(rate, frames, false);
            });
            preferred=128;driverRate=48000;testClockNs=0;
            Expect(opens==releases,"Stall-reset recovery leaked driver");
            std::cout<<"ASIO stall-during-reset recovery (serviced + unserviced, 48k/128 -> 96k/256) passed\n"<<std::flush;
        }
        LogStage("asio-runtime", "stage 8/10: prime/hold concurrent BufferSwitch handoff and reset-during-prime");
        {
            auto makeSinePcm = [&](std::uint64_t sourceFrames) {
                InterleavedPcmQueue pcm(2);
                std::vector<float> block(static_cast<std::size_t>(sourceFrames) * 2);
                for (std::uint64_t f = 0; f < sourceFrames; ++f) {
                    const float s = asio_test::SineAt48k(f);
                    block[f * 2] = s;
                    block[f * 2 + 1] = -s;
                }
                pcm.AppendFloat(std::move(block));
                return pcm;
            };
            for (double rate : {48000., 96000.}) {
                const unsigned rampFrames = static_cast<unsigned>(std::lround(rate * 0.002));
                Expect(rampFrames == (rate == 48000. ? 96U : 192U), "Unexpected 2ms ramp length");
                for (long bufFrames : {64L, 128L, 256L}) {
                    preferred = bufFrames;
                    driverRate = rate;
                    AsioDeviceConfig cfg;
                    cfg.name = L"PrimeHoldTest";
                    cfg.endpointFilter = L"asio:test";
                    cfg.sourceChannels = 2;
                    cfg.sourceChannelIndices = {0, 1};
                    cfg.physicalChannels = {0, 1};
                    cfg.asioSampleRate = rate;
                    cfg.asioBufferFrames = bufFrames;
                    // 1. Prime-then-start with 1 kHz full-scale sine.
                    {
                        AsioRenderer dev(cfg);
                        auto pcm = makeSinePcm(8192);
                        dev.Prime(pcm);
                        dev.Start();
                        for (unsigned tick = 0; tick < 4; ++tick) {
                            dev.Service(pcm, true, 0);
                            current->Tick(tick & 1);
                            const auto& ch0 = current->memory[tick & 1];
                            const auto& ch1 = current->memory[2 + (tick & 1)];
                            for (long f = 0; f < bufFrames; ++f) {
                                const auto outIdx = static_cast<std::uint64_t>(tick) * bufFrames + f;
                                const float exp = asio_test::ExpectedSine(outIdx, rate);
                                Expect(std::abs(ch0[f] - exp) < 1e-5f && std::abs(ch1[f] + exp) < 1e-5f,
                                       "Prime-then-start sine mismatch");
                            }
                        }
                        Expect(dev.Stats()[0].starvationFrames == 0, "Prime-then-start starved");
                        dev.Pause();
                    }
                    // 2. Start-then-prime with concurrent BufferSwitch during Prime.
                    {
                        AsioRenderer dev(cfg);
                        auto pcm = makeSinePcm(8192);
                        dev.Start();
                        dev.Service(pcm, true, 0);
                        struct RuntimePrimeAdapter {
                            AsioRenderer& dev;
                            InterleavedPcmQueue& pcm;
                            void prime() const { dev.Prime(pcm); }
                            asio_test::ConcurrentPrimeStats stats() const {
                                const auto st = dev.Stats()[0];
                                return {true, st.callbacks, st.starvationFrames};
                            }
                        };
                        asio_test::RunConcurrentPrimeHandoff(rate, bufFrames, "", RuntimePrimeAdapter{dev, pcm}, [&] {
                            dev.Service(pcm, true, 0);
                            current->Tick(1);
                            for (long f = 0; f < bufFrames; ++f) {
                                const float exp = asio_test::ExpectedSine(static_cast<std::uint64_t>(bufFrames + f), rate);
                                Expect(std::abs(current->memory[1][f] - exp) < 1e-5f &&
                                       std::abs(current->memory[3][f] + exp) < 1e-5f,
                                       "Post-handoff sine continuity mismatch");
                            }
                            Expect(dev.Stats()[0].starvationFrames == 0, "Start-then-prime starved after handoff");
                        });
                        dev.Pause();
                    }
                    // 3. Mid-sine Hold(true) / Hold(false) ramp continuity and zero-drift resume.
                    {
                        AsioRenderer dev(cfg);
                        auto pcm = makeSinePcm(16384);
                        dev.Prime(pcm);
                        dev.Start();
                        struct RuntimeHoldAdapter {
                            AsioRenderer& dev;
                            InterleavedPcmQueue& pcm;
                            void service(const char*) const { dev.Service(pcm, true, 0); }
                            void hold(bool enabled) const { dev.Hold(enabled); }
                            std::uint64_t starvationFrames() const { return dev.Stats()[0].starvationFrames; }
                            std::uint64_t bufferedFrames() const { return dev.BufferedFrames(pcm); }
                            std::uint64_t submittedFrames() const { return pcm.EndFrame(); }
                        };
                        asio_test::RunMidSineHoldRamp(rate, bufFrames, rampFrames, RuntimeHoldAdapter{dev, pcm});
                        dev.Pause();
                    }
                }
            }
            // 4. Reset during priming must not advance source frames before first audio
            //    and must only restart the device if it was previously started.
            {
                const long bufFrames = 128;
                const double rate = 48000.;
                preferred = bufFrames;
                driverRate = rate;
                AsioDeviceConfig cfg;
                cfg.name = L"ResetDuringPrimeTest";
                cfg.endpointFilter = L"asio:test";
                cfg.sourceChannels = 2;
                cfg.sourceChannelIndices = {0, 1};
                cfg.physicalChannels = {0, 1};
                cfg.asioSampleRate = rate;
                cfg.asioBufferFrames = bufFrames;
                cfg.reopenOnReset = true;
                // 4a. Started device with clockSync: reset raised during Prime.
                {
                    AsioRenderer dev(cfg);
                    dev.EnableClockSync(true);
                    auto pcm = makeSinePcm(8192);
                    dev.Start();
                    dev.Service(pcm, true, 0);
                    std::atomic<bool> resetSent{false};
                    std::atomic<bool> primeDone{false};
                    std::atomic<bool> cbExited{false};
                    std::atomic<bool> nonZeroDuringReset{false};
                    std::atomic<std::uint64_t> cbTicks{0};
                    std::exception_ptr cbException;
                    std::thread cbThread([&] {
                        try {
                            current->callbacks.asioMessage(kAsioResetRequest, 0, nullptr, nullptr);
                            resetSent.store(true, std::memory_order_release);
                            while (!primeDone.load(std::memory_order_acquire)) {
                                current->Tick(0);
                                cbTicks.fetch_add(1, std::memory_order_relaxed);
                                for (long f = 0; f < bufFrames; ++f) {
                                    if (current->memory[0][f] != 0.f || current->memory[2][f] != 0.f) {
                                        nonZeroDuringReset.store(true, std::memory_order_relaxed);
                                    }
                                }
                                std::this_thread::yield();
                            }
                        } catch (...) {
                            cbException = std::current_exception();
                        }
                        cbExited.store(true, std::memory_order_release);
                    });
                    {
                        ThreadStopGuard guard{primeDone, cbThread};
                        constexpr auto kWaitBudget = std::chrono::milliseconds(5000);
                        if (!WaitUntil([&] {
                                return resetSent.load(std::memory_order_acquire) ||
                                       cbExited.load(std::memory_order_acquire);
                            }, kWaitBudget)) {
                            primeDone.store(true, std::memory_order_release);
                            throw std::runtime_error(
                                "Timed out waiting for resetSent during concurrent Prime reset test (cbTicks=" +
                                std::to_string(cbTicks.load(std::memory_order_relaxed)) + ")");
                        }
                        RethrowIfWorkerExited(cbExited, cbException);
                        dev.Prime(pcm);
                        primeDone.store(true, std::memory_order_release);
                        if (!WaitUntil([&] {
                                return cbExited.load(std::memory_order_acquire);
                            }, kWaitBudget)) {
                            const auto st = dev.Stats()[0];
                            throw std::runtime_error(
                                "Timed out waiting for concurrent reset worker to exit after primeDone (cbTicks=" +
                                std::to_string(cbTicks.load(std::memory_order_relaxed)) +
                                " resets=" + std::to_string(st.resets) +
                                " nonZeroDuringReset=" +
                                std::to_string(nonZeroDuringReset.load(std::memory_order_relaxed) ? 1 : 0) + ")");
                        }
                    }
                    if (cbException) std::rethrow_exception(cbException);
                    Expect(resetSent.load(std::memory_order_acquire),
                           "Concurrent reset worker exited before signaling resetSent");
                    Expect(!nonZeroDuringReset.load(std::memory_order_relaxed),
                           "Reset during prime emitted non-zero audio before recovery");
                    // Additional callbacks while primed && resetPending before Service handles reset.
                    for (unsigned tick = 0; tick < 3; ++tick) {
                        current->Tick(tick & 1);
                        for (long f = 0; f < bufFrames; ++f) {
                            Expect(current->memory[tick & 1][f] == 0.f && current->memory[2 + (tick & 1)][f] == 0.f,
                                   "Pending reset callback emitted non-zero audio");
                        }
                    }
                    Expect(dev.BufferedFrames(pcm) == pcm.EndFrame(),
                           "Source frame advanced before first audio during prime reset");
                    Expect(dev.Stats()[0].starvationFrames == 0,
                           "Reset during prime counted starvation before recovery");
                    dev.Service(pcm, true, 0);
                    Expect(dev.IsStarted(), "Reset recovery did not restart previously started device");
                    Expect(dev.Stats()[0].resets >= 1, "Reset counter did not increment");
                    Expect(dev.BufferedFrames(pcm) == pcm.EndFrame(),
                           "Source frame advanced during reset recovery before first audio");
                    current->Tick(0);
                    bool anyAudio = false;
                    for (long f = 0; f < bufFrames; ++f) {
                        if (std::abs(current->memory[0][f]) > 1e-3f) { anyAudio = true; break; }
                    }
                    Expect(anyAudio, "First callback after reset recovery did not emit audio");
                    Expect(dev.BufferedFrames(pcm) == pcm.EndFrame() - static_cast<std::uint64_t>(bufFrames),
                           "First audio after prime reset did not start from frame 0");
                    Expect(dev.Stats()[0].starvationFrames == 0,
                           "Starvation counted on first audio after prime reset");
                    dev.Pause();
                }
                // 4b. Unstarted pre-primed device: reset recovery must not auto-start device.
                {
                    AsioRenderer dev(cfg);
                    auto pcm = makeSinePcm(8192);
                    dev.Prime(pcm);
                    current->callbacks.asioMessage(kAsioResetRequest, 0, nullptr, nullptr);
                    dev.Service(pcm, true, 0);
                    Expect(!dev.IsStarted(), "Reset recovery auto-started an unstarted device");
                    Expect(dev.Stats()[0].resets >= 1, "Pre-start reset counter did not increment");
                    Expect(dev.BufferedFrames(pcm) == pcm.EndFrame(),
                           "Pre-start reset recovery advanced source frame before start");
                    dev.Start();
                    current->Tick(0);
                    for (long f = 0; f < bufFrames; ++f) {
                        const float exp = asio_test::ExpectedSine(static_cast<std::uint64_t>(f), rate);
                        Expect(std::abs(current->memory[0][f] - exp) < 1e-5f &&
                               std::abs(current->memory[2][f] + exp) < 1e-5f,
                               "Pre-start reset recovery did not begin cleanly at frame 0");
                    }
                    Expect(dev.BufferedFrames(pcm) == pcm.EndFrame() - static_cast<std::uint64_t>(bufFrames),
                           "Pre-start reset recovery drifted source frame");
                    dev.Pause();
                }
            }
            // 5. Simulated post-ready worker exception propagation and clean exit
            //    (verifies race-free early check and post-join rethrow).
            {
                constexpr auto kWaitBudget = std::chrono::milliseconds(5000);
                // 5a. Worker throws immediately after setting ready flag (exercises race window).
                for (int iter = 0; iter < 32; ++iter) {
                    std::atomic<bool> ready{false};
                    std::atomic<bool> stopCb{false};
                    std::atomic<bool> cbExited{false};
                    std::exception_ptr cbException;
                    std::thread cbThread([&] {
                        try {
                            ready.store(true, std::memory_order_release);
                            throw std::runtime_error("Simulated post-ready worker failure");
                        } catch (...) {
                            cbException = std::current_exception();
                        }
                        cbExited.store(true, std::memory_order_release);
                    });
                    bool caught = false;
                    std::string caughtMessage;
                    try {
                        {
                            ThreadStopGuard guard{stopCb, cbThread};
                            Expect(WaitUntil([&] {
                                       return ready.load(std::memory_order_acquire) ||
                                              cbExited.load(std::memory_order_acquire);
                                   }, kWaitBudget),
                                   "Timed out waiting for ready flag in immediate post-ready throw simulation");
                            RethrowIfWorkerExited(cbExited, cbException);
                            std::this_thread::yield();
                            Expect(WaitUntil([&] {
                                       return cbExited.load(std::memory_order_acquire);
                                   }, kWaitBudget),
                                   "Timed out waiting for worker exit in immediate post-ready throw simulation");
                        }
                        if (cbException) std::rethrow_exception(cbException);
                    } catch (const std::runtime_error& e) {
                        caught = true;
                        caughtMessage = e.what();
                    }
                    Expect(!cbThread.joinable(), "Immediate post-ready throw worker was not joined");
                    Expect(ready.load(std::memory_order_acquire), "Immediate post-ready throw did not set ready flag");
                    Expect(cbExited.load(std::memory_order_acquire), "Immediate post-ready throw worker did not mark exited");
                    Expect(caught && caughtMessage == "Simulated post-ready worker failure",
                           "Immediate post-ready worker exception was not reliably propagated");
                }
                // 5b. Worker throws after main thread has already passed the early post-ready check.
                {
                    std::atomic<bool> ready{false};
                    std::atomic<bool> mainProceeded{false};
                    std::atomic<bool> stopCb{false};
                    std::atomic<bool> cbExited{false};
                    std::exception_ptr cbException;
                    std::thread cbThread([&] {
                        try {
                            ready.store(true, std::memory_order_release);
                            while (!mainProceeded.load(std::memory_order_acquire) &&
                                   !stopCb.load(std::memory_order_acquire)) {
                                std::this_thread::yield();
                            }
                            throw std::runtime_error("Simulated delayed post-ready worker failure");
                        } catch (...) {
                            cbException = std::current_exception();
                        }
                        cbExited.store(true, std::memory_order_release);
                    });
                    bool caught = false;
                    std::string caughtMessage;
                    try {
                        {
                            ThreadStopGuard guard{stopCb, cbThread};
                            Expect(WaitUntil([&] {
                                       return ready.load(std::memory_order_acquire) ||
                                              cbExited.load(std::memory_order_acquire);
                                   }, kWaitBudget),
                                   "Timed out waiting for ready flag in delayed post-ready throw simulation");
                            RethrowIfWorkerExited(cbExited, cbException);
                            mainProceeded.store(true, std::memory_order_release);
                            Expect(WaitUntil([&] {
                                       return cbExited.load(std::memory_order_acquire);
                                   }, kWaitBudget),
                                   "Timed out waiting for worker exit in delayed post-ready throw simulation");
                        }
                        if (cbException) std::rethrow_exception(cbException);
                    } catch (const std::runtime_error& e) {
                        caught = true;
                        caughtMessage = e.what();
                    }
                    Expect(!cbThread.joinable(), "Delayed post-ready throw worker was not joined");
                    Expect(ready.load(std::memory_order_acquire), "Delayed post-ready throw did not set ready flag");
                    Expect(mainProceeded.load(std::memory_order_acquire), "Delayed post-ready throw did not pass early check");
                    Expect(cbExited.load(std::memory_order_acquire), "Delayed post-ready throw worker did not mark exited");
                    Expect(caught && caughtMessage == "Simulated delayed post-ready worker failure",
                           "Delayed post-ready worker exception was not reliably propagated");
                }
            }
            preferred = 128;
            driverRate = 48000;
            Expect(opens == releases, "Prime/hold signal tests leaked driver");
            LogStage("asio-runtime", "stage 8/10 passed: prime/hold handoff and reset-during-prime");
        }
        LogStage("asio-runtime", "stage 9/10: non-48 kHz and rate-change fractional spectral/reset tests");
        {
            // Verify HighQualitySinc is used for non-48 kHz rates and fractional
            // delays even with clockSync disabled, while integer-aligned 48 kHz
            // remains zero-lookahead.
            constexpr double kTwoPi = 6.283185307179586476925286766559;
            auto toneAmplitude = [&](const std::vector<float>& samples, double rate, double freq, std::size_t margin) {
                Expect(samples.size() > margin * 2 + 512, "Insufficient samples for spectral check");
                const std::size_t n = samples.size() - margin * 2;
                double re = 0, im = 0, wsum = 0;
                for (std::size_t k = 0; k < n; ++k) {
                    const double phase = kTwoPi * double(k) / double(n - 1);
                    const double w = 0.35875 - 0.48829 * std::cos(phase)
                        + 0.14128 * std::cos(2.0 * phase) - 0.01168 * std::cos(3.0 * phase);
                    const double angle = kTwoPi * freq * double(k) / rate;
                    const double s = samples[margin + k] * w;
                    re += s * std::cos(angle);
                    im -= s * std::sin(angle);
                    wsum += w;
                }
                return 2.0 * std::hypot(re, im) / wsum;
            };
            auto db = [](double value) { return 20.0 * std::log10(std::max(value, 1e-12)); };

            // Integer-aligned 48 kHz with clockSync disabled stays zero-lookahead.
            {
                preferred = 128; driverRate = 48000;
                AsioDeviceConfig aligned = clockConfig;
                aligned.asioSampleRate = 48000;
                AsioRenderer driver(aligned);
                Expect(driver.MaximumBufferFrames() == 256, "48 kHz integer-aligned MaximumBufferFrames changed");
                Expect(driver.Stats()[0].resamplerLookaheadMilliseconds == 0, "48 kHz integer-aligned reported sinc lookahead");
            }

            // 48 kHz -> 44.1 kHz without clockSync: passband flatness, alias rejection,
            // MaximumBufferFrames lookahead, DiscardConsumed retention, and EOF drain.
            {
                preferred = 128; driverRate = 48000;
                AsioDeviceConfig config441 = clockConfig;
                config441.asioSampleRate = 44100;
                AsioRenderer driver(config441);
                const double step = 48000.0 / 44100.0;
                const auto expectedMax = static_cast<std::uint32_t>(std::ceil(128.0 * 2.0 * step))
                    + HighQualitySinc::Radius(step) + 2;
                Expect(driver.MaximumBufferFrames() == expectedMax, "44.1 kHz MaximumBufferFrames missing sinc lookahead");
                const auto initStats = driver.Stats()[0];
                Expect(std::abs(initStats.resamplerLookaheadMilliseconds - HighQualitySinc::Radius(step) / 48.0) < 1e-9,
                    "44.1 kHz resamplerLookaheadMilliseconds mismatch");
                Expect(initStats.resampleAdjustmentPpm == 0 && initStats.clockDiscontinuities == 0,
                    "44.1 kHz without clockSync reported clock servo metrics");

                constexpr std::size_t totalIn = 8192;
                InterleavedPcmQueue pcm(2);
                std::vector<float> input(totalIn * 2);
                for (std::size_t f = 0; f < totalIn; ++f) {
                    input[f * 2] = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * double(f) / 48000.0));
                    input[f * 2 + 1] = static_cast<float>(0.5 * std::cos(kTwoPi * 23000.0 * double(f) / 48000.0));
                }
                pcm.AppendFloat(std::move(input));
                driver.Prime(pcm);
                driver.Start();
                driver.SetInputComplete();

                std::vector<float> outCh0, outCh1;
                bool drained = false;
                for (unsigned tick = 0; tick < 120; ++tick) {
                    driver.Service(pcm, false, 0);
                    current->Tick();
                    outCh0.insert(outCh0.end(), current->memory[0].begin(), current->memory[0].end());
                    outCh1.insert(outCh1.end(), current->memory[2].begin(), current->memory[2].end());
                    driver.DiscardConsumed(pcm);
                    if (driver.IsDrained(pcm)) { drained = true; break; }
                }
                Expect(drained && driver.MinimumFramesAvailable(pcm) == 0, "44.1 kHz without clockSync failed to drain at EOF");
                Expect(driver.Stats()[0].starvationFrames == 0, "44.1 kHz without clockSync starved");
                const std::size_t validOut = static_cast<std::size_t>(std::floor(totalIn * 44100.0 / 48000.0));
                outCh0.resize(std::min(outCh0.size(), validOut));
                outCh1.resize(std::min(outCh1.size(), validOut));
                const double passbandDb = db(toneAmplitude(outCh0, 44100.0, 19000.0, 400) / 0.5);
                const double aliasRejectionDb = -db(toneAmplitude(outCh1, 44100.0, 21100.0, 400) / 0.5);
                Expect(std::abs(passbandDb) < 0.1, "44.1 kHz without clockSync had passband droop");
                Expect(aliasRejectionDb > 80.0, "44.1 kHz without clockSync had poor alias rejection");
                driver.Pause();
                std::cout << "ASIO 44.1 kHz (clockSync=false): 19 kHz error=" << passbandDb
                    << " dB, alias rejection=" << aliasRejectionDb << " dB\n" << std::flush;
            }

            // 48 kHz -> 96 kHz without clockSync: passband flatness, image rejection,
            // MaximumBufferFrames lookahead, and EOF drain.
            {
                preferred = 128; driverRate = 48000;
                AsioDeviceConfig config96 = clockConfig;
                config96.asioSampleRate = 96000;
                AsioRenderer driver(config96);
                const double step = 48000.0 / 96000.0;
                // 96 kHz / 128 frames requires six whole callbacks for 8 ms.
                const auto expectedMax = static_cast<std::uint32_t>(std::ceil(128.0 * 6.0 * step))
                    + HighQualitySinc::Radius(step) + 2;
                Expect(driver.MaximumBufferFrames() == expectedMax, "96 kHz MaximumBufferFrames missing stereo reserve or sinc lookahead");
                Expect(std::abs(driver.Stats()[0].resamplerLookaheadMilliseconds - HighQualitySinc::Radius(step) / 48.0) < 1e-9,
                    "96 kHz resamplerLookaheadMilliseconds mismatch");

                constexpr std::size_t totalIn = 6144;
                InterleavedPcmQueue pcm(2);
                std::vector<float> input(totalIn * 2);
                for (std::size_t f = 0; f < totalIn; ++f) {
                    const float s = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * double(f) / 48000.0));
                    input[f * 2] = s;
                    input[f * 2 + 1] = -s;
                }
                pcm.AppendFloat(std::move(input));
                driver.Prime(pcm);
                driver.Start();
                driver.SetInputComplete();

                std::vector<float> outCh0;
                bool drained = false;
                for (unsigned tick = 0; tick < 160; ++tick) {
                    driver.Service(pcm, false, 0);
                    current->Tick();
                    outCh0.insert(outCh0.end(), current->memory[0].begin(), current->memory[0].end());
                    driver.DiscardConsumed(pcm);
                    if (driver.IsDrained(pcm)) { drained = true; break; }
                }
                Expect(drained && driver.MinimumFramesAvailable(pcm) == 0, "96 kHz without clockSync failed to drain at EOF");
                Expect(driver.Stats()[0].starvationFrames == 0, "96 kHz without clockSync starved");
                const std::size_t validOut = totalIn * 2;
                outCh0.resize(std::min(outCh0.size(), validOut));
                const double passbandAmp = toneAmplitude(outCh0, 96000.0, 19000.0, 600);
                const double imageAmp = toneAmplitude(outCh0, 96000.0, 29000.0, 600);
                const double passbandDb = db(passbandAmp / 0.5);
                const double imageRejectionDb = db(passbandAmp / std::max(imageAmp, 1e-12));
                Expect(std::abs(passbandDb) < 0.1, "96 kHz without clockSync had passband droop");
                Expect(imageRejectionDb > 80.0, "96 kHz without clockSync had poor image rejection");
                driver.Pause();
                std::cout << "ASIO 96 kHz (clockSync=false): 19 kHz error=" << passbandDb
                    << " dB, image rejection=" << imageRejectionDb << " dB\n" << std::flush;
            }

            // Mid-stream rate change from 44.1 kHz back to 48 kHz without clockSync
            // preserves fractional source position on HighQualitySinc.
            {
                preferred = 128; driverRate = 44100; allow48k = false;
                AsioDeviceConfig resetConfig = clockConfig;
                resetConfig.asioSampleRate = 0; // follow driver rate on open/reset
                AsioRenderer driver(resetConfig);
                Expect(std::abs(driver.Stats()[0].sampleRate - 44100.0) < 0.1, "Rate-change test did not open at 44.1 kHz");
                constexpr std::size_t totalIn = 8192;
                InterleavedPcmQueue pcm(2);
                std::vector<float> input(totalIn * 2);
                for (std::size_t f = 0; f < totalIn; ++f) {
                    const float s = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * double(f) / 48000.0));
                    input[f * 2] = s;
                    input[f * 2 + 1] = -s;
                }
                pcm.AppendFloat(std::move(input));
                driver.Prime(pcm);
                driver.Start();
                driver.SetInputComplete();
                driver.Service(pcm, false, 0);
                current->Tick();
                const double posAfter441 = driver.Stats()[0].sourceFrame;
                Expect(std::floor(posAfter441) != posAfter441, "Expected fractional source position after 44.1 kHz tick");

                // Switch driver to 48 kHz mid-stream and trigger ASIO rate change reset.
                allow48k = true; driverRate = 48000;
                current->callbacks.sampleRateDidChange(48000);
                driver.Service(pcm, false, 0);
                const auto resetStats = driver.Stats()[0];
                Expect(std::abs(resetStats.sampleRate - 48000.0) < 0.1, "Rate-change reset did not switch to 48 kHz");
                Expect(std::floor(resetStats.sourceFrame) != resetStats.sourceFrame, "Rate-change reset lost fractional source position");
                Expect(driver.MaximumBufferFrames() == static_cast<std::uint32_t>(256 + HighQualitySinc::Radius(1.0) + 2),
                    "Fractional 48 kHz after rate-change reset lost sinc MaximumBufferFrames");
                Expect(std::abs(resetStats.resamplerLookaheadMilliseconds - HighQualitySinc::Radius(1.0) / 48.0) < 1e-9,
                    "Fractional 48 kHz after rate-change reset lost sinc lookahead stat");

                std::vector<float> out48k;
                bool drained = false;
                for (unsigned tick = 0; tick < 80; ++tick) {
                    driver.Service(pcm, false, 0);
                    current->Tick();
                    out48k.insert(out48k.end(), current->memory[0].begin(), current->memory[0].end());
                    driver.DiscardConsumed(pcm);
                    if (driver.IsDrained(pcm)) { drained = true; break; }
                }
                Expect(drained && driver.MinimumFramesAvailable(pcm) == 0, "Post-reset fractional 48 kHz failed to drain");
                const double passbandDb = db(toneAmplitude(out48k, 48000.0, 19000.0, 400) / 0.5);
                Expect(std::abs(passbandDb) < 0.1, "Post-reset fractional 48 kHz fell back to linear interpolation");
                driver.Pause();
                std::cout << "ASIO 44.1->48 kHz reset (clockSync=false): 19 kHz error=" << passbandDb << " dB\n" << std::flush;
            }
        }
        LogStage("asio-runtime", "stage 10/10: unified armed/held/realStarvation clock-sync gating tests");
        {
            // Verify unified armed/held/resetPending/realStarvation gating under clockSync:
            // pre-prime silence and Hold(true) silence must not trigger clock re-anchoring
            // or distort servo rate, while real starvation without position advance must
            // re-anchor cleanly without treating silence duration as valid source clock time.
            constexpr double kTwoPi = 6.283185307179586476925286766559;
            const double rate = 48000.0;
            const long bufFrames = 128;
            const std::uint64_t stepNs = static_cast<std::uint64_t>(std::llround(double(bufFrames) * 1e9 / rate));
            preferred = bufFrames;
            driverRate = rate;
            allow48k = true;
            for (bool countStarvation : {true, false}) {
                std::uint64_t simClockNs = 1'000'000'000ULL;
                const auto tick = [&]() {
                    simClockNs += stepNs;
                    testClockNs = simClockNs;
                    current->Tick();
                };
                AsioDeviceConfig cfg;
                cfg.name = L"ClockGatingUnified";
                cfg.endpointFilter = L"asio:test";
                cfg.sourceChannels = 2;
                cfg.sourceChannelIndices = {0, 1};
                cfg.physicalChannels = {0, 1};
                cfg.asioSampleRate = rate;
                cfg.asioBufferFrames = bufFrames;
                cfg.reopenOnReset = false;
                AsioRenderer dev(cfg);
                dev.EnableClockSync(true);

                InterleavedPcmQueue pcm(2);
                std::uint64_t produced = 0;
                const auto appendTo = [&](std::uint64_t targetEnd) {
                    if (targetEnd <= produced) return;
                    const std::size_t n = static_cast<std::size_t>(targetEnd - produced);
                    std::vector<float> block(n * 2);
                    for (std::size_t i = 0; i < n; ++i) {
                        const float v = static_cast<float>(0.5 * std::sin(kTwoPi * 1000.0 * double(produced + i) / 48000.0));
                        block[i * 2] = v;
                        block[i * 2 + 1] = -v;
                    }
                    pcm.AppendFloat(std::move(block));
                    produced += n;
                };

                // 1. Pre-prime silence (!armed): 19 callbacks (50.67 ms) must not re-anchor or starve.
                dev.Start();
                for (unsigned i = 0; i < 19; ++i) {
                    dev.Service(pcm, true, 0);
                    tick();
                }
                {
                    const auto st = dev.Stats()[0];
                    Expect(st.starvationFrames == 0, "Pre-prime silence counted starvation under clockSync");
                    Expect(st.clockDiscontinuities == 0, "Pre-prime silence triggered clock re-anchor");
                }

                // Prime and run healthy playback: still 0 discontinuities and bounded servo.
                appendTo(static_cast<std::uint64_t>(bufFrames * 3) + 144);
                dev.Prime(pcm);
                const unsigned warmupTicks = static_cast<unsigned>(std::lround(0.25 * rate / double(bufFrames)));
                for (unsigned i = 0; i < warmupTicks; ++i) {
                    tick();
                    appendTo(static_cast<std::uint64_t>(std::ceil(dev.Stats()[0].sourceFrame + double(bufFrames))) + 144);
                    dev.Service(pcm, countStarvation, 0);
                    const auto st = dev.Stats()[0];
                    Expect(std::abs(st.resampleAdjustmentPpm) <= 50.0, "Post-pre-prime servo exceeded 50 ppm");
                }
                {
                    const auto st = dev.Stats()[0];
                    Expect(st.clockDiscontinuities == 0, "Healthy playback after pre-prime silence triggered discontinuity");
                    Expect(st.starvationFrames == 0, "Healthy playback after pre-prime silence starved");
                }

                // 2. Held silence (held): 19 callbacks (50.67 ms) must not re-anchor or starve.
                dev.Hold(true);
                for (unsigned i = 0; i < 19; ++i) {
                    dev.Service(pcm, countStarvation, 0);
                    tick();
                }
                {
                    const auto st = dev.Stats()[0];
                    Expect(st.clockDiscontinuities == 0, "Held silence triggered clock re-anchor");
                    Expect(st.starvationFrames == 0, "Held silence counted starvation");
                }
                dev.Hold(false);
                for (unsigned i = 0; i < warmupTicks; ++i) {
                    tick();
                    appendTo(static_cast<std::uint64_t>(std::ceil(dev.Stats()[0].sourceFrame + double(bufFrames))) + 144);
                    dev.Service(pcm, countStarvation, 0);
                    const auto st = dev.Stats()[0];
                    Expect(std::abs(st.resampleAdjustmentPpm) <= 50.0, "Post-hold servo exceeded 50 ppm");
                }
                Expect(dev.Stats()[0].clockDiscontinuities == 0, "Hold/resume triggered unexpected discontinuity");

                // 3. Real starvation without position advance (countStarvation=true and false):
                for (unsigned i = 0; i < 3; ++i) {
                    dev.Service(pcm, countStarvation, 0);
                    tick();
                }
                for (unsigned i = 0; i < 19; ++i) {
                    dev.Service(pcm, countStarvation, 0);
                    tick();
                }
                const auto starvedCount = dev.Stats()[0].starvationFrames;
                if (countStarvation) {
                    Expect(starvedCount > 0, "Real starvation with countStarvation=true did not record starvation");
                } else {
                    Expect(starvedCount == 0, "Real starvation with countStarvation=false recorded starvation");
                }

                // Recover for 1 second of healthy playback and verify clean single re-anchor.
                const unsigned recoverTicks = static_cast<unsigned>(std::lround(1.0 * rate / double(bufFrames)));
                double maxPpm = 0.0;
                for (unsigned i = 0; i < recoverTicks; ++i) {
                    appendTo(static_cast<std::uint64_t>(std::ceil(dev.Stats()[0].sourceFrame)) + static_cast<std::uint64_t>(bufFrames * 4) + 144);
                    dev.Service(pcm, countStarvation, 0);
                    tick();
                    const auto st = dev.Stats()[0];
                    maxPpm = std::max(maxPpm, std::abs(st.resampleAdjustmentPpm));
                    Expect(st.starvationFrames == starvedCount, "Additional starvation occurred during recovery");
                }
                const auto finalSt = dev.Stats()[0];
                Expect(finalSt.clockDiscontinuities == 1, "Real starvation did not trigger exactly one clock re-anchor");
                Expect(maxPpm <= 50.0, "Post-starvation recovery servo exceeded 50 ppm");
                Expect(std::abs(finalSt.resampleAdjustmentPpm) <= 10.0, "Post-starvation end servo exceeded 10 ppm");
                Expect(std::abs(finalSt.phaseErrorMilliseconds) <= 1.0, "Post-starvation phase error exceeded 1 ms");
                dev.Pause();
            }
            testClockNs = 0;
            std::cout << "ASIO unified armed/held/realStarvation clock-sync gating tests passed\n" << std::flush;
        }
        {
            // Fixed-clock (clockSync=false) live underrun regression tests:
            // 1) Live underrun -> Hold(1) -> Hold(0): smooth 2 ms fade-out, exact 0.0f during
            //    Hold(1) with no phantom spike from stale AudioGapRamp state, and smooth 2 ms
            //    fade-in on Hold(0) resume.
            // 2) Live underrun -> direct resume before Hold(1): smooth 2 ms fade-out during
            //    underrun and smooth 2 ms fade-in on direct resume with no hard step jump.
            preferred = 128; driverRate = 48000.0; testClockNs = 0;
            AsioDeviceConfig fixedCfg;
            fixedCfg.name = L"FixedClockUnderrunRamp";
            fixedCfg.endpointFilter = L"asio:test";
            fixedCfg.sourceChannels = 2;
            fixedCfg.sourceChannelIndices = {0, 1};
            fixedCfg.physicalChannels = {0, 1};
            fixedCfg.asioSampleRate = 48000.0;
            fixedCfg.asioBufferFrames = 128;
            fixedCfg.reopenOnReset = false;

            const unsigned rampLength = 96; // 2 ms at 48 kHz
            const float levelL = 0.5f;
            const float levelR = -0.25f;

            // Case 1: fixed-clock live underrun -> Hold(1) -> Hold(0).
            {
                AsioRenderer dev(fixedCfg);
                InterleavedPcmQueue pcm(2);
                auto appendConstant = [&](std::size_t frames) {
                    std::vector<float> block(frames * 2);
                    for (std::size_t i = 0; i < frames; ++i) {
                        block[i * 2] = levelL;
                        block[i * 2 + 1] = levelR;
                    }
                    pcm.AppendFloat(std::move(block));
                };
                appendConstant(256);
                dev.Prime(pcm);
                dev.Start();
                dev.Service(pcm, true, 0);
                // Drain the two primed periods cleanly.
                current->Tick(0);
                current->Tick(1);
                Expect(dev.Stats()[0].starvationFrames == 0, "Fixed-clock hold test starved during primed drain");
                Expect(current->memory[1][127] == levelL && current->memory[3][127] == levelR,
                       "Fixed-clock hold test healthy PCM mismatch");

                // Trigger live underrun (no Hold yet): expect 2 ms smoothstep fade-out then exact 0.0f.
                current->Tick(0);
                Expect(dev.Stats()[0].starvationFrames == 128, "Fixed-clock hold test underrun count mismatch");
                float prev = levelL;
                for (unsigned f = 0; f < 128; ++f) {
                    const float vL = current->memory[0][f];
                    const float vR = current->memory[2][f];
                    if (f < rampLength) {
                        const double x = double(f + 1) / double(rampLength);
                        const double w = x * x * (3.0 - 2.0 * x);
                        const float expL = static_cast<float>(double(levelL) * (1.0 - w));
                        const float expR = static_cast<float>(double(levelR) * (1.0 - w));
                        Expect(std::abs(vL - expL) < 1e-6f && std::abs(vR - expR) < 1e-6f,
                               "Fixed-clock underrun fade-out mismatch before Hold(1)");
                        Expect(vL >= 0.0f && vL <= prev && prev - vL < 0.8f / double(rampLength),
                               "Fixed-clock underrun fade-out had a hard edge");
                        prev = vL;
                    } else {
                        Expect(vL == 0.0f && vR == 0.0f,
                               "Fixed-clock underrun tail after 2 ms fade-out was not exact zero");
                    }
                }

                // Assert Hold(1) after starvation: must output exact 0.0f with no delayed phantom spike.
                dev.Hold(true);
                for (unsigned k = 0; k < 3; ++k) {
                    current->Tick(static_cast<int>(k & 1));
                    for (unsigned f = 0; f < 128; ++f) {
                        Expect(current->memory[k & 1][f] == 0.0f && current->memory[2 + (k & 1)][f] == 0.0f,
                               "Fixed-clock Hold(1) after underrun emitted phantom spike");
                    }
                }
                Expect(dev.Stats()[0].starvationFrames == 128, "Fixed-clock Hold(1) counted extra starvation");

                // Refill PCM and release Hold(0): expect smooth 2 ms fade-in to exact healthy PCM.
                appendConstant(512);
                dev.Service(pcm, true, 0);
                dev.Hold(false);
                current->Tick(0);
                prev = 0.0f;
                for (unsigned f = 0; f < 128; ++f) {
                    const float vL = current->memory[0][f];
                    const float vR = current->memory[2][f];
                    if (f < rampLength) {
                        const double x = double(f + 1) / double(rampLength);
                        const double w = x * x * (3.0 - 2.0 * x);
                        const float expL = static_cast<float>(double(levelL) * w);
                        const float expR = static_cast<float>(double(levelR) * w);
                        Expect(std::abs(vL - expL) < 1e-6f && std::abs(vR - expR) < 1e-6f,
                               "Fixed-clock Hold(0) resume fade-in mismatch");
                        Expect(vL >= prev && vL <= levelL && vL - prev < 0.8f / double(rampLength),
                               "Fixed-clock Hold(0) resume fade-in had a hard edge");
                        prev = vL;
                    } else {
                        Expect(vL == levelL && vR == levelR,
                               "Fixed-clock Hold(0) resume did not reach exact healthy PCM");
                    }
                }
                dev.Pause();
            }

            // Case 2: fixed-clock live underrun -> direct resume before Hold(1).
            {
                AsioRenderer dev(fixedCfg);
                InterleavedPcmQueue pcm(2);
                auto appendConstant = [&](std::size_t frames) {
                    std::vector<float> block(frames * 2);
                    for (std::size_t i = 0; i < frames; ++i) {
                        block[i * 2] = levelL;
                        block[i * 2 + 1] = levelR;
                    }
                    pcm.AppendFloat(std::move(block));
                };
                appendConstant(256);
                dev.Prime(pcm);
                dev.Start();
                dev.Service(pcm, true, 0);
                current->Tick(0);
                current->Tick(1);
                Expect(dev.Stats()[0].starvationFrames == 0, "Fixed-clock direct-resume test starved during primed drain");

                // Trigger live underrun without Hold(1).
                current->Tick(0);
                Expect(dev.Stats()[0].starvationFrames == 128, "Fixed-clock direct-resume underrun count mismatch");
                for (unsigned f = rampLength; f < 128; ++f) {
                    Expect(current->memory[0][f] == 0.0f && current->memory[2][f] == 0.0f,
                           "Fixed-clock direct-resume underrun tail was not exact zero");
                }

                // Resume audio directly before Hold(1): must fade in over 2 ms with no hard step jump.
                appendConstant(512);
                dev.Service(pcm, true, 0);
                current->Tick(1);
                float prev = 0.0f;
                for (unsigned f = 0; f < 128; ++f) {
                    const float vL = current->memory[1][f];
                    const float vR = current->memory[3][f];
                    if (f < rampLength) {
                        const double x = double(f + 1) / double(rampLength);
                        const double w = x * x * (3.0 - 2.0 * x);
                        const float expL = static_cast<float>(double(levelL) * w);
                        const float expR = static_cast<float>(double(levelR) * w);
                        Expect(std::abs(vL - expL) < 1e-6f && std::abs(vR - expR) < 1e-6f,
                               "Fixed-clock direct-resume fade-in mismatch");
                        Expect(vL >= prev && vL <= levelL && vL - prev < 0.8f / double(rampLength),
                               "Fixed-clock direct-resume fade-in had a hard step jump");
                        prev = vL;
                    } else {
                        Expect(vL == levelL && vR == levelR,
                               "Fixed-clock direct-resume did not reach exact healthy PCM");
                    }
                }
                dev.Pause();
            }

            // Case 3: fixed-clock live underrun with Hold(1) arriving mid-fade-out (64-frame buffer).
            {
                preferred = 64;
                AsioDeviceConfig shortCfg = fixedCfg;
                shortCfg.asioBufferFrames = 64;
                AsioRenderer dev(shortCfg);
                InterleavedPcmQueue pcm(2);
                std::vector<float> block(128 * 2);
                for (std::size_t i = 0; i < 128; ++i) {
                    block[i * 2] = levelL;
                    block[i * 2 + 1] = levelR;
                }
                pcm.AppendFloat(std::move(block));
                dev.Prime(pcm);
                dev.Start();
                dev.Service(pcm, true, 0);
                current->Tick(0);
                current->Tick(1);
                Expect(dev.Stats()[0].starvationFrames == 0, "Fixed-clock mid-fade test starved during primed drain");

                // First 64 starved frames execute frames 0..63 of the 96-frame smoothstep fade-out.
                current->Tick(0);
                Expect(dev.Stats()[0].starvationFrames == 64, "Fixed-clock mid-fade starvation count mismatch");
                float prev = levelL;
                for (unsigned f = 0; f < 64; ++f) {
                    const double x = double(f + 1) / double(rampLength);
                    const double w = x * x * (3.0 - 2.0 * x);
                    const float expL = static_cast<float>(double(levelL) * (1.0 - w));
                    const float vL = current->memory[0][f];
                    Expect(std::abs(vL - expL) < 1e-6f && vL <= prev,
                           "Fixed-clock mid-fade first callback mismatch");
                    prev = vL;
                }

                // Assert Hold(1) mid-fade-out: remaining 32 frames (64..95) continue cleanly to 0,
                // then frames 32..63 of this callback are exact 0.0f.
                dev.Hold(true);
                current->Tick(1);
                for (unsigned f = 0; f < 64; ++f) {
                    const float vL = current->memory[1][f];
                    const unsigned totalIdx = 64 + f;
                    if (totalIdx < rampLength) {
                        const double x = double(totalIdx + 1) / double(rampLength);
                        const double w = x * x * (3.0 - 2.0 * x);
                        const float expL = static_cast<float>(double(levelL) * (1.0 - w));
                        Expect(std::abs(vL - expL) < 1e-6f && vL <= prev && prev - vL < 0.8f / double(rampLength),
                               "Fixed-clock mid-fade Hold(1) jumped instead of continuing fade-out");
                        prev = vL;
                    } else {
                        Expect(vL == 0.0f && current->memory[3][f] == 0.0f,
                               "Fixed-clock mid-fade Hold(1) tail was not exact zero");
                    }
                }
                dev.Pause();
                preferred = 128;
            }
            std::cout << "ASIO fixed-clock underrun ramp (Hold(1)/Hold(0), direct resume, mid-fade Hold) passed\n" << std::flush;
        }
        Expect(opens==releases,"Non-48 kHz / fractional delay tests leaked driver");
        LogStage("asio-runtime", "all 10 stages completed");
        std::cout<<"ASIO 16-channel callback mapping, silence, underrun, reset, stop and failure cleanup passed\n"<<std::flush;
        return 0;
    } catch(const std::exception& e) { std::cerr<<e.what()<<'\n'<<std::flush;return 1; }
}
