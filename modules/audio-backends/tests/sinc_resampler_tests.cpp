// SPDX-License-Identifier: Apache-2.0
// Unit, spectral fidelity, and performance regression tests for polyphase SIMD HighQualitySinc.

#include "sinc_resampler.h"

#include <algorithm>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <iomanip>
#include <iostream>
#include <limits>
#include <span>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

constexpr double kPi = 3.14159265358979323846;
constexpr double kTwoPi = 2.0 * kPi;

void Expect(bool cond, const std::string& msg) {
    if (!cond) {
        std::cerr << "FAIL: " << msg << "\n";
        std::exit(1);
    }
}

// Reference implementation matching the original scalar double-precision HighQualitySinc::Sample.
template <class GetFrame>
void ReferenceSincSample(double position, double step, std::size_t channels, GetFrame get, std::span<float> out) {
    const double scale = std::min(1.0, 1.0 / step);
    const auto first = static_cast<std::int64_t>(std::ceil(position - 143.0 / scale));
    const auto last = static_cast<std::int64_t>(std::floor(position + 143.0 / scale));
    std::array<double, 32> sums{};
    double dc = 0.0;
    for (auto f = first; f <= last; ++f) {
        const double weight = spatial::HighQualitySinc::Coefficient((static_cast<double>(f) - position) * scale) * scale;
        dc += weight;
        if (const float* frame = get(f)) {
            for (std::size_t c = 0; c < channels; ++c) {
                sums[c] += static_cast<double>(frame[c]) * weight;
            }
        }
    }
    for (std::size_t c = 0; c < channels; ++c) {
        out[c] = static_cast<float>(sums[c] / dc);
    }
}

double ToneAmplitude(const std::vector<float>& samples, double sampleRate, double freqHz, std::size_t margin) {
    if (samples.size() <= margin * 2 + 512) return 0.0;
    const std::size_t n = samples.size() - margin * 2;
    double re = 0.0;
    double im = 0.0;
    double wsum = 0.0;
    for (std::size_t k = 0; k < n; ++k) {
        const double phase = kTwoPi * static_cast<double>(k) / static_cast<double>(n - 1);
        const double w = 0.35875 - 0.48829 * std::cos(phase)
            + 0.14128 * std::cos(2.0 * phase) - 0.01168 * std::cos(3.0 * phase);
        const double angle = kTwoPi * freqHz * static_cast<double>(k) / sampleRate;
        const double s = static_cast<double>(samples[margin + k]) * w;
        re += s * std::cos(angle);
        im -= s * std::sin(angle);
        wsum += w;
    }
    return 2.0 * std::hypot(re, im) / wsum;
}

double ToDb(double ratio) {
    return 20.0 * std::log10(std::max(ratio, 1e-12));
}

void TestRadiusAndValidation() {
    for (double step : {0.25, 0.5, 1.0, 1.0001, 1.002, 48000.0 / 44100.0, 2.0, 4.0, 32.0}) {
        const unsigned expected = static_cast<unsigned>(std::ceil(143.0 * std::max(1.0, step)));
        Expect(spatial::HighQualitySinc::Radius(step) == expected,
               "HighQualitySinc::Radius mismatch for step=" + std::to_string(step));
    }

    std::array<float, 4> dummy{};
    auto expectThrows = [](auto&& fn, const std::string& label) {
        bool threw = false;
        try {
            fn();
        } catch (const std::runtime_error&) {
            threw = true;
        }
        Expect(threw, "Expected std::runtime_error for " + label);
    };

    expectThrows([&] {
        spatial::HighQualitySinc::SampleContiguous(std::numeric_limits<double>::quiet_NaN(), 1.0, 2, dummy.data(), 0, 2, dummy);
    }, "NaN position");
    expectThrows([&] {
        spatial::HighQualitySinc::SampleContiguous(0.0, 0.0, 2, dummy.data(), 0, 2, dummy);
    }, "zero step");
    expectThrows([&] {
        spatial::HighQualitySinc::SampleContiguous(0.0, 33.0, 2, dummy.data(), 0, 2, dummy);
    }, "step > 32");
    expectThrows([&] {
        spatial::HighQualitySinc::SampleContiguous(0.0, 1.0, 33, dummy.data(), 0, 2, dummy);
    }, "channels > 32");
    expectThrows([&] {
        spatial::HighQualitySinc::SampleRing(0.0, 1.0, 2, dummy.data(), 100, 0, 2, dummy);
    }, "non-power-of-two ring capacity");

    std::cout << "[Radius & Validation] PASS\n";
}

void TestReferenceAccuracyAndWrap() {
    struct Case {
        const char* name;
        double step;
        std::size_t channels;
    };
    const Case cases[] = {
        {"unity 2ch", 1.0, 2},
        {"clock-servo up 12ch", 0.9998, 12},
        {"clock-servo down 12ch", 1.0002, 12},
        {"48->44.1kHz 2ch", 48000.0 / 44100.0, 2},
        {"48->96kHz 12ch", 0.5, 12},
        {"96->48kHz 8ch", 2.0, 8},
        {"192->48kHz 8ch", 4.0, 8},
        {"16ch ASIO 9.1.6", 0.5, 16},
        {"1ch mono", 1.0, 1},
        {"3ch odd", 0.75, 3},
        {"24ch generic", 1.0, 24},
        {"32ch max", 1.0, 32},
    };

    constexpr std::size_t kRingCap = 2048;
    constexpr std::size_t kRingMask = kRingCap - 1;

    for (const auto& tc : cases) {
        const std::size_t totalFrames = 2048;
        const std::int64_t baseFrame = 1800; // Deliberately crosses ring wrap boundary 2048!
        std::vector<float> linear(totalFrames * tc.channels);
        std::vector<float> ring(kRingCap * tc.channels, 0.0f);

        for (std::size_t f = 0; f < totalFrames; ++f) {
            for (std::size_t c = 0; c < tc.channels; ++c) {
                const double freq = 1000.0 + 370.0 * static_cast<double>(c);
                const float v = static_cast<float>(
                    0.4 * std::sin(kTwoPi * freq * static_cast<double>(f) / 48000.0) +
                    0.2 * std::cos(kTwoPi * 7300.0 * static_cast<double>(f) / 48000.0 + 0.1 * static_cast<double>(c)));
                linear[f * tc.channels + c] = v;
                const std::size_t ringSlot = static_cast<std::size_t>(baseFrame + static_cast<std::int64_t>(f)) & kRingMask;
                ring[ringSlot * tc.channels + c] = v;
            }
        }

        double maxErrContig = 0.0;
        double maxErrRing = 0.0;
        double maxErrCb = 0.0;
        std::array<float, 32> refOut{}, contigOut{}, ringOut{}, cbOut{};

        // Test positions spanning interior, exact phases, fractional phases, boundary edges, and ring wraparound.
        const double testPositions[] = {
            static_cast<double>(baseFrame) + 0.0,
            static_cast<double>(baseFrame) + 12.37,
            static_cast<double>(baseFrame) + 247.0,
            static_cast<double>(baseFrame) + 247.5,
            static_cast<double>(baseFrame) + 248.123456, // right across ring wrap at frame 2048!
            static_cast<double>(baseFrame) + 700.0,
            static_cast<double>(baseFrame) + 700.25,
            static_cast<double>(baseFrame) + 700.7891,
            static_cast<double>(baseFrame) + 1024.0,
            static_cast<double>(baseFrame) + 2040.5, // near end boundary (partial overlap)
        };

        for (double pos : testPositions) {
            ReferenceSincSample(
                pos, tc.step, tc.channels,
                [&](std::int64_t f) -> const float* {
                    if (f < baseFrame || f >= baseFrame + static_cast<std::int64_t>(totalFrames)) return nullptr;
                    return linear.data() + static_cast<std::size_t>(f - baseFrame) * tc.channels;
                },
                std::span<float>(refOut.data(), tc.channels));

            spatial::HighQualitySinc::SampleContiguous(
                pos, tc.step, tc.channels, linear.data(), baseFrame, totalFrames,
                std::span<float>(contigOut.data(), tc.channels));

            spatial::HighQualitySinc::SampleRing(
                pos, tc.step, tc.channels, ring.data(), kRingCap, baseFrame,
                baseFrame + static_cast<std::int64_t>(totalFrames),
                std::span<float>(ringOut.data(), tc.channels));

            spatial::HighQualitySinc::Sample(
                pos, tc.step, tc.channels,
                [&](std::int64_t f) -> const float* {
                    if (f < baseFrame || f >= baseFrame + static_cast<std::int64_t>(totalFrames)) return nullptr;
                    return linear.data() + static_cast<std::size_t>(f - baseFrame) * tc.channels;
                },
                std::span<float>(cbOut.data(), tc.channels));

            for (std::size_t c = 0; c < tc.channels; ++c) {
                maxErrContig = std::max(maxErrContig, std::abs(static_cast<double>(contigOut[c]) - refOut[c]));
                maxErrRing = std::max(maxErrRing, std::abs(static_cast<double>(ringOut[c]) - refOut[c]));
                maxErrCb = std::max(maxErrCb, std::abs(static_cast<double>(cbOut[c]) - refOut[c]));
                // Ring and contiguous must match within float accumulation noise (< 1e-6).
                Expect(std::abs(ringOut[c] - contigOut[c]) < 1e-5f,
                       std::string("SampleRing vs SampleContiguous mismatch in ") + tc.name);
            }
        }

        std::cout << "[Accuracy " << std::left << std::setw(22) << tc.name << "] "
                  << "maxErr(contig)=" << std::scientific << std::setprecision(2) << maxErrContig
                  << " maxErr(ring)=" << maxErrRing << " maxErr(cb)=" << maxErrCb << std::defaultfloat << "\n";
        Expect(maxErrContig < 5e-5, std::string("Contiguous accuracy exceeded tolerance in ") + tc.name);
        Expect(maxErrRing < 5e-5, std::string("Ring accuracy exceeded tolerance in ") + tc.name);
        Expect(maxErrCb < 5e-5, std::string("Callback accuracy exceeded tolerance in ") + tc.name);
    }
}

void TestSpectralFidelity() {
    // 1. 48 kHz -> 44.1 kHz: passband 19 kHz (< 0.1 dB), alias 23 kHz -> 21.1 kHz (> 80 dB)
    {
        constexpr std::size_t totalIn = 8192;
        std::vector<float> in(totalIn * 2);
        for (std::size_t f = 0; f < totalIn; ++f) {
            in[f * 2] = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * static_cast<double>(f) / 48000.0));
            in[f * 2 + 1] = static_cast<float>(0.5 * std::cos(kTwoPi * 23000.0 * static_cast<double>(f) / 48000.0));
        }
        const double step = 48000.0 / 44100.0;
        const std::size_t totalOut = static_cast<std::size_t>(std::floor(totalIn / step));
        std::vector<float> out0(totalOut), out1(totalOut);
        std::array<float, 2> tmp{};
        for (std::size_t n = 0; n < totalOut; ++n) {
            spatial::HighQualitySinc::SampleContiguous(static_cast<double>(n) * step, step, 2, in.data(), 0, totalIn, tmp);
            out0[n] = tmp[0];
            out1[n] = tmp[1];
        }
        const double passDb = ToDb(ToneAmplitude(out0, 44100.0, 19000.0, 400) / 0.5);
        const double aliasRejDb = -ToDb(ToneAmplitude(out1, 44100.0, 21100.0, 400) / 0.5);
        std::cout << "[Spectral 48->44.1kHz] passband=" << std::fixed << std::setprecision(4) << passDb
                  << " dB, aliasRej=" << std::setprecision(2) << aliasRejDb << " dB\n";
        Expect(std::abs(passDb) < 0.1, "48->44.1 kHz passband droop >= 0.1 dB");
        Expect(aliasRejDb > 80.0, "48->44.1 kHz alias rejection <= 80 dB");
    }

    // 2. 48 kHz -> 96 kHz: passband 19 kHz (< 0.1 dB), image 29 kHz (> 80 dB)
    {
        constexpr std::size_t totalIn = 4096;
        std::vector<float> in(totalIn * 2);
        for (std::size_t f = 0; f < totalIn; ++f) {
            const float s = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * static_cast<double>(f) / 48000.0));
            in[f * 2] = s;
            in[f * 2 + 1] = -s;
        }
        const double step = 0.5;
        const std::size_t totalOut = totalIn * 2;
        std::vector<float> out0(totalOut);
        std::array<float, 2> tmp{};
        for (std::size_t n = 0; n < totalOut; ++n) {
            spatial::HighQualitySinc::SampleContiguous(static_cast<double>(n) * step, step, 2, in.data(), 0, totalIn, tmp);
            out0[n] = tmp[0];
        }
        const double passAmp = ToneAmplitude(out0, 96000.0, 19000.0, 600);
        const double imgAmp = ToneAmplitude(out0, 96000.0, 29000.0, 600);
        const double passDb = ToDb(passAmp / 0.5);
        const double imgRejDb = ToDb(passAmp / std::max(imgAmp, 1e-12));
        std::cout << "[Spectral 48->96kHz]   passband=" << std::fixed << std::setprecision(4) << passDb
                  << " dB, imageRej=" << std::setprecision(2) << imgRejDb << " dB\n";
        Expect(std::abs(passDb) < 0.1, "48->96 kHz passband droop >= 0.1 dB");
        Expect(imgRejDb > 80.0, "48->96 kHz image rejection <= 80 dB");
    }

    // 3. 192 kHz -> 48 kHz (4:1 decimation): passband 19 kHz (< 0.1 dB), stopband 40 kHz -> 8 kHz alias (> 80 dB)
    {
        constexpr std::size_t totalIn = 16384;
        std::vector<float> in(totalIn * 2);
        for (std::size_t f = 0; f < totalIn; ++f) {
            in[f * 2] = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * static_cast<double>(f) / 192000.0));
            in[f * 2 + 1] = static_cast<float>(0.5 * std::cos(kTwoPi * 40000.0 * static_cast<double>(f) / 192000.0));
        }
        const double step = 4.0;
        const std::size_t totalOut = totalIn / 4;
        std::vector<float> out0(totalOut), out1(totalOut);
        std::array<float, 2> tmp{};
        for (std::size_t n = 0; n < totalOut; ++n) {
            spatial::HighQualitySinc::SampleContiguous(static_cast<double>(n) * step, step, 2, in.data(), 0, totalIn, tmp);
            out0[n] = tmp[0];
            out1[n] = tmp[1];
        }
        const double passDb = ToDb(ToneAmplitude(out0, 48000.0, 19000.0, 400) / 0.5);
        const double aliasRejDb = -ToDb(ToneAmplitude(out1, 48000.0, 8000.0, 400) / 0.5);
        std::cout << "[Spectral 192->48kHz]  passband=" << std::fixed << std::setprecision(4) << passDb
                  << " dB, aliasRej=" << std::setprecision(2) << aliasRejDb << " dB\n";
        Expect(std::abs(passDb) < 0.1, "192->48 kHz passband droop >= 0.1 dB");
        Expect(aliasRejDb > 80.0, "192->48 kHz alias rejection <= 80 dB");
    }
}

void TestSessionValidationAndSixChannelParity() {
    for (double step : {0.25, 0.5, 1.0, 1.0005, 1.002, 48000.0 / 44100.0, 88200.0 / 48000.0, 2.0, 176400.0 / 48000.0, 4.0, 32.0}) {
        Expect(spatial::HighQualitySincSession::Lookahead(step) <= spatial::HighQualitySinc::Radius(step),
               "HighQualitySincSession::Lookahead exceeded Radius for step=" + std::to_string(step));
    }

    spatial::HighQualitySincSession session;
    std::array<float, 8> dummy{};
    auto expectThrows = [](auto&& fn, const std::string& label) {
        bool threw = false;
        try {
            fn();
        } catch (const std::runtime_error&) {
            threw = true;
        }
        Expect(threw, "Expected std::runtime_error for session " + label);
    };
    expectThrows([&] {
        session.SampleContiguous(std::numeric_limits<double>::quiet_NaN(), 1.0, 2, dummy.data(), 0, 2, dummy);
    }, "NaN position");
    expectThrows([&] {
        session.SampleContiguous(0.0, 0.0, 2, dummy.data(), 0, 2, dummy);
    }, "zero step");
    expectThrows([&] {
        session.SampleContiguous(0.0, 33.0, 2, dummy.data(), 0, 2, dummy);
    }, "step > 32");
    expectThrows([&] {
        session.SampleContiguous(0.0, 1.0, 33, dummy.data(), 0, 2, dummy);
    }, "channels > 32");
    expectThrows([&] {
        session.SampleRing(0.0, 1.0, 2, dummy.data(), 100, 0, 2, dummy);
    }, "non-power-of-two ring capacity");

    // 6-channel (5.1) parity: static HighQualitySinc vs ReferenceSincSample across exact & interpolated phases.
    constexpr std::size_t kCh = 6;
    constexpr std::size_t kRingCap = 2048;
    constexpr std::size_t kRingMask = kRingCap - 1;
    constexpr std::size_t kTotalFrames = 2048;
    constexpr std::int64_t kBaseFrame = 1800;
    std::vector<float> linear(kTotalFrames * kCh);
    std::vector<float> ring(kRingCap * kCh, 0.0f);
    for (std::size_t f = 0; f < kTotalFrames; ++f) {
        for (std::size_t c = 0; c < kCh; ++c) {
            const double freq = 900.0 + 430.0 * static_cast<double>(c);
            const float v = static_cast<float>(
                0.45 * std::sin(kTwoPi * freq * static_cast<double>(f) / 48000.0) +
                0.2 * std::cos(kTwoPi * 6100.0 * static_cast<double>(f) / 48000.0 + 0.25 * static_cast<double>(c)));
            linear[f * kCh + c] = v;
            const std::size_t slot = static_cast<std::size_t>(kBaseFrame + static_cast<std::int64_t>(f)) & kRingMask;
            ring[slot * kCh + c] = v;
        }
    }

    const double testPositions[] = {
        static_cast<double>(kBaseFrame) + 247.0,
        static_cast<double>(kBaseFrame) + 248.3125, // crosses ring wrap at 2048
        static_cast<double>(kBaseFrame) + 700.0,
        static_cast<double>(kBaseFrame) + 700.6234,
        static_cast<double>(kBaseFrame) + 1024.5,
    };

    double maxStaticErr = 0.0;
    for (double step : {1.0, 0.9995, 1.0005, 1.002, 48000.0 / 44100.0, 2.0, 4.0}) {
        std::array<float, kCh> refOut{}, contigOut{}, ringOut{};
        for (double pos : testPositions) {
            ReferenceSincSample(
                pos, step, kCh,
                [&](std::int64_t f) -> const float* {
                    if (f < kBaseFrame || f >= kBaseFrame + static_cast<std::int64_t>(kTotalFrames)) return nullptr;
                    return linear.data() + static_cast<std::size_t>(f - kBaseFrame) * kCh;
                },
                refOut);
            spatial::HighQualitySinc::SampleContiguous(pos, step, kCh, linear.data(), kBaseFrame, kTotalFrames, contigOut);
            spatial::HighQualitySinc::SampleRing(
                pos, step, kCh, ring.data(), kRingCap, kBaseFrame,
                kBaseFrame + static_cast<std::int64_t>(kTotalFrames), ringOut);
            for (std::size_t c = 0; c < kCh; ++c) {
                maxStaticErr = std::max(maxStaticErr, std::abs(static_cast<double>(contigOut[c]) - refOut[c]));
                maxStaticErr = std::max(maxStaticErr, std::abs(static_cast<double>(ringOut[c]) - refOut[c]));
                Expect(std::abs(contigOut[c] - ringOut[c]) < 1e-5f, "6ch static ring vs contig mismatch");
            }
        }
    }
    Expect(maxStaticErr < 5e-5, "6ch static accuracy exceeded 5e-5");

    // 6-channel stateful session parity: contiguous vs ring across two-stage and single-stage ratios.
    double maxSessionDiff = 0.0;
    for (double step : {1.0005, 48000.0 / 44100.0, 176400.0 / 48000.0, 4.0}) {
        spatial::HighQualitySincSession sContig, sRing;
        std::array<float, kCh> outC{}, outR{};
        for (int i = 0; i < 120; ++i) {
            const double pos = static_cast<double>(kBaseFrame) + 600.0 + static_cast<double>(i) * step;
            if (pos + 600.0 >= static_cast<double>(kBaseFrame + static_cast<std::int64_t>(kTotalFrames))) break;
            sContig.SampleContiguous(pos, step, kCh, linear.data(), kBaseFrame, kTotalFrames, outC);
            sRing.SampleRing(
                pos, step, kCh, ring.data(), kRingCap, kBaseFrame,
                kBaseFrame + static_cast<std::int64_t>(kTotalFrames), outR);
            for (std::size_t c = 0; c < kCh; ++c) {
                maxSessionDiff = std::max(maxSessionDiff, std::abs(static_cast<double>(outC[c]) - outR[c]));
            }
        }
    }
    Expect(maxSessionDiff < 1e-5, "6ch session ring vs contiguous mismatch");
    std::cout << "[Session Validation & 6ch Parity] maxStaticErr=" << std::scientific << std::setprecision(2)
              << maxStaticErr << " maxSessionRingContigDiff=" << maxSessionDiff << std::defaultfloat << " PASS\n";
}

void TestSessionPositiveServoAccuracy() {
    constexpr std::size_t kTotalIn = 8192;
    constexpr std::size_t kRingCap = 8192;
    for (double step : {1.0005, 1.002}) {
        // 1. Accuracy against ReferenceSincSample on audible multi-tone content (2ch ring and 12ch contig).
        for (std::size_t ch : {std::size_t{2}, std::size_t{12}}) {
            std::vector<float> pcm(kTotalIn * ch);
            for (std::size_t f = 0; f < kTotalIn; ++f) {
                for (std::size_t c = 0; c < ch; ++c) {
                    const double f1 = 1000.0 + 310.0 * static_cast<double>(c);
                    pcm[f * ch + c] = static_cast<float>(
                        0.35 * std::sin(kTwoPi * f1 * static_cast<double>(f) / 48000.0) +
                        0.25 * std::cos(kTwoPi * 7300.0 * static_cast<double>(f) / 48000.0 + 0.1 * static_cast<double>(c)) +
                        0.15 * std::sin(kTwoPi * 15000.0 * static_cast<double>(f) / 48000.0));
                }
            }
            spatial::HighQualitySincSession session;
            std::array<float, 12> refOut{}, sessOut{};
            double maxErr = 0.0;
            for (int n = 0; n < 200; ++n) {
                const double pos = 500.0 + static_cast<double>(n) * step;
                ReferenceSincSample(
                    pos, step, ch,
                    [&](std::int64_t f) -> const float* {
                        if (f < 0 || f >= static_cast<std::int64_t>(kTotalIn)) return nullptr;
                        return pcm.data() + static_cast<std::size_t>(f) * ch;
                    },
                    std::span<float>(refOut.data(), ch));
                if (ch == 2) {
                    session.SampleRing(pos, step, ch, pcm.data(), kRingCap, 0, static_cast<std::int64_t>(kTotalIn),
                                       std::span<float>(sessOut.data(), ch));
                } else {
                    session.SampleContiguous(pos, step, ch, pcm.data(), 0, kTotalIn,
                                             std::span<float>(sessOut.data(), ch));
                }
                for (std::size_t c = 0; c < ch; ++c) {
                    maxErr = std::max(maxErr, std::abs(static_cast<double>(sessOut[c]) - refOut[c]));
                }
            }
            std::cout << "[Positive Servo step=" << std::fixed << std::setprecision(4) << step << " " << ch
                      << "ch] maxErr=" << std::scientific << std::setprecision(2) << maxErr << std::defaultfloat << "\n";
            Expect(maxErr < 5e-5, "Positive servo accuracy exceeded 5e-5");
        }

        // 2. Passband droop at 19 kHz (< 0.1 dB).
        std::vector<float> in(kTotalIn * 2);
        for (std::size_t f = 0; f < kTotalIn; ++f) {
            const float s = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * static_cast<double>(f) / 48000.0));
            in[f * 2] = s;
            in[f * 2 + 1] = -s;
        }
        const std::size_t totalOut = static_cast<std::size_t>(std::floor((kTotalIn - 400) / step));
        std::vector<float> out0(totalOut);
        spatial::HighQualitySincSession session;
        std::array<float, 2> tmp{};
        for (std::size_t n = 0; n < totalOut; ++n) {
            session.SampleContiguous(static_cast<double>(n) * step, step, 2, in.data(), 0, kTotalIn, tmp);
            out0[n] = tmp[0];
        }
        const double outRate = 48000.0 / step;
        const double passDb = ToDb(ToneAmplitude(out0, outRate, 19000.0, 400) / 0.5);
        Expect(std::abs(passDb) < 0.1, "Positive servo passband droop >= 0.1 dB");
    }
}

void TestSessionTwoStageSpectralFidelity() {
    auto verifyDecimation = [](const char* label, double inRate, double outRate,
                               double stopFreq1, double aliasFreq1,
                               double stopFreq2, double aliasFreq2,
                               std::size_t channels, bool useRing) {
        constexpr std::size_t kTotalIn = 16384;
        std::vector<float> in(kTotalIn * channels, 0.0f);
        for (std::size_t f = 0; f < kTotalIn; ++f) {
            in[f * channels + 0] = static_cast<float>(0.5 * std::cos(kTwoPi * 19000.0 * static_cast<double>(f) / inRate));
            in[f * channels + 1] = static_cast<float>(0.5 * std::cos(kTwoPi * stopFreq1 * static_cast<double>(f) / inRate));
            if (channels > 2) {
                in[f * channels + 2] = static_cast<float>(0.5 * std::cos(kTwoPi * stopFreq2 * static_cast<double>(f) / inRate));
            }
        }
        const double step = inRate / outRate;
        const std::size_t totalOut = static_cast<std::size_t>(std::floor(static_cast<double>(kTotalIn) / step));
        std::vector<float> out0(totalOut), out1(totalOut), out2(totalOut);
        spatial::HighQualitySincSession session;
        std::array<float, 32> tmp{};
        for (std::size_t n = 0; n < totalOut; ++n) {
            const double pos = static_cast<double>(n) * step;
            if (useRing) {
                session.SampleRing(pos, step, channels, in.data(), kTotalIn, 0, static_cast<std::int64_t>(kTotalIn),
                                   std::span<float>(tmp.data(), channels));
            } else {
                session.SampleContiguous(pos, step, channels, in.data(), 0, kTotalIn,
                                         std::span<float>(tmp.data(), channels));
            }
            out0[n] = tmp[0];
            out1[n] = tmp[1];
            if (channels > 2) out2[n] = tmp[2];
        }
        const double passDb = ToDb(ToneAmplitude(out0, outRate, 19000.0, 400) / 0.5);
        const double alias1Db = -ToDb(ToneAmplitude(out1, outRate, aliasFreq1, 400) / 0.5);
        const double alias2Db = (channels > 2) ? -ToDb(ToneAmplitude(out2, outRate, aliasFreq2, 400) / 0.5) : 999.0;
        std::cout << "[Session Spectral " << std::left << std::setw(20) << label << "] "
                  << "passband=" << std::fixed << std::setprecision(4) << passDb
                  << " dB, alias1Rej=" << std::setprecision(2) << alias1Db << " dB";
        if (channels > 2) std::cout << ", alias2Rej=" << alias2Db << " dB";
        std::cout << "\n";
        Expect(std::abs(passDb) < 0.1, std::string(label) + " passband droop >= 0.1 dB");
        Expect(alias1Db > 80.0, std::string(label) + " alias1 rejection <= 80 dB");
        if (channels > 2) {
            Expect(alias2Db > 80.0, std::string(label) + " alias2 (half-band) rejection <= 80 dB");
        }
    };

    verifyDecimation("192->48kHz 6ch ring", 192000.0, 48000.0, 40000.0, 8000.0, 80000.0, 16000.0, 6, true);
    verifyDecimation("192->48kHz 8ch cfg", 192000.0, 48000.0, 40000.0, 8000.0, 80000.0, 16000.0, 8, false);
    verifyDecimation("176.4->48kHz 6ch rng", 176400.0, 48000.0, 40000.0, 8000.0, 72000.0, 16200.0, 6, true);
    verifyDecimation("176.4->48kHz 8ch cfg", 176400.0, 48000.0, 40000.0, 8000.0, 72000.0, 16200.0, 8, false);
    verifyDecimation("88.2->48kHz 8ch ring", 88200.0, 48000.0, 40000.0, 8000.0, 32000.0, 16000.0, 8, true);
    verifyDecimation("48->44.1+servo 2ch", 48000.0, 44100.0 / 1.001, 23000.0, 21055.944, 0.0, 0.0, 2, true);
}

void TestSessionDiscontinuityReset() {
    constexpr std::size_t kRingCap = 4096;
    constexpr std::size_t kCh = 6;
    std::vector<float> ring(kRingCap * kCh, 0.8f);
    spatial::HighQualitySincSession session;
    std::array<float, kCh> out{};

    // Prime Stage 1 intermediate cache with loud non-zero signal at 192->48 kHz.
    for (int n = 0; n < 200; ++n) {
        session.SampleRing(static_cast<double>(n) * 4.0, 4.0, kCh, ring.data(), kRingCap, 0,
                           static_cast<std::int64_t>(kRingCap), out);
    }
    Expect(out[0] > 0.7f, "Expected steady-state DC output near 0.8 before reset");

    // Simulate stream discontinuity: replace ring with silence and call Reset().
    std::fill(ring.begin(), ring.end(), 0.0f);
    session.Reset();
    for (int n = 0; n < 200; ++n) {
        session.SampleRing(static_cast<double>(n) * 4.0, 4.0, kCh, ring.data(), kRingCap, 0,
                           static_cast<std::int64_t>(kRingCap), out);
        for (std::size_t c = 0; c < kCh; ++c) {
            Expect(out[c] == 0.0f, "Pre-reset Stage 1 history bled into post-reset output");
        }
    }

    // Verify incremental streaming (growing validEnd) matches full-buffer output with no stale partial-end cache.
    std::vector<float> full(kRingCap * kCh);
    for (std::size_t f = 0; f < kRingCap; ++f) {
        for (std::size_t c = 0; c < kCh; ++c) {
            full[f * kCh + c] = static_cast<float>(0.5 * std::sin(kTwoPi * (1200.0 + 250.0 * c) * f / 192000.0));
        }
    }
    spatial::HighQualitySincSession batchSess, streamSess;
    const unsigned lookahead = spatial::HighQualitySincSession::Lookahead(4.0);
    std::int64_t validEnd = 0;
    std::size_t outIdx = 0;
    double maxStreamDiff = 0.0;
    for (std::int64_t chunk = 0; chunk < static_cast<std::int64_t>(kRingCap); chunk += 256) {
        validEnd = std::min<std::int64_t>(chunk + 256, static_cast<std::int64_t>(kRingCap));
        while (true) {
            const double pos = static_cast<double>(outIdx) * 4.0;
            if (static_cast<std::int64_t>(std::floor(pos)) + static_cast<std::int64_t>(lookahead) >= validEnd) break;
            std::array<float, kCh> outBatch{}, outStream{};
            batchSess.SampleRing(pos, 4.0, kCh, full.data(), kRingCap, 0, static_cast<std::int64_t>(kRingCap), outBatch);
            streamSess.SampleRing(pos, 4.0, kCh, full.data(), kRingCap, 0, validEnd, outStream);
            for (std::size_t c = 0; c < kCh; ++c) {
                maxStreamDiff = std::max(maxStreamDiff, std::abs(static_cast<double>(outBatch[c]) - outStream[c]));
            }
            ++outIdx;
        }
    }
    Expect(outIdx > 800, "Incremental streaming produced too few frames");
    Expect(maxStreamDiff < 1e-6, "Incremental streaming diverged from batch two-stage output");

    // Verify forward jump with stage1End < needBegin && needEnd <= stage1End + 512 invalidates Stage 1 cache
    // so stepping back into [oldStage1End, needBegin) never reads an uncomputed hole (contiguous and ring).
    {
        spatial::HighQualitySincSession jumpContig, jumpRing, freshSess;
        std::array<float, kCh> outA{}, outB{}, outFresh{};
        // 1. Prime Stage 1 around pos=500 (pos2=250 -> needBegin~154, needEnd~346).
        jumpContig.SampleContiguous(500.0, 4.0, kCh, full.data(), 0, kRingCap, outA);
        jumpRing.SampleRing(500.0, 4.0, kCh, full.data(), kRingCap, 0, static_cast<std::int64_t>(kRingCap), outB);
        // 2. Forward jump to pos=1000 (pos2=500 -> needBegin~404 > stage1End~346, needEnd~596 <= stage1End + 512).
        jumpContig.SampleContiguous(1000.0, 4.0, kCh, full.data(), 0, kRingCap, outA);
        jumpRing.SampleRing(1000.0, 4.0, kCh, full.data(), kRingCap, 0, static_cast<std::int64_t>(kRingCap), outB);
        // 3. Step back into the gap [346, 404) -> pos=750 (pos2=375).
        jumpContig.SampleContiguous(750.0, 4.0, kCh, full.data(), 0, kRingCap, outA);
        jumpRing.SampleRing(750.0, 4.0, kCh, full.data(), kRingCap, 0, static_cast<std::int64_t>(kRingCap), outB);
        freshSess.SampleContiguous(750.0, 4.0, kCh, full.data(), 0, kRingCap, outFresh);
        for (std::size_t c = 0; c < kCh; ++c) {
            Expect(std::abs(static_cast<double>(outA[c]) - outFresh[c]) < 1e-6,
                   "Forward-jump gap left uncomputed Stage 1 hole (contiguous)");
            Expect(std::abs(static_cast<double>(outB[c]) - outFresh[c]) < 1e-6,
                   "Forward-jump gap left uncomputed Stage 1 hole (ring)");
        }
    }

    // Verify switching out of two-stage mode (step <= 2.05 or step > 4.01) invalidates Stage 1 cache
    // even if the caller mutates the same buffer in-place without calling Reset() before switching back.
    for (double nonTwoStageStep : {1.0, 6.0}) {
        std::vector<float> mutableBuf = full;
        spatial::HighQualitySincSession modeContig, modeRing, freshSess;
        std::array<float, kCh> outC{}, outR{}, outFresh{};
        modeContig.SampleContiguous(800.0, 4.0, kCh, mutableBuf.data(), 0, kRingCap, outC);
        modeRing.SampleRing(800.0, 4.0, kCh, mutableBuf.data(), kRingCap, 0, static_cast<std::int64_t>(kRingCap), outR);

        // Leave two-stage mode.
        modeContig.SampleContiguous(800.0, nonTwoStageStep, kCh, mutableBuf.data(), 0, kRingCap, outC);
        modeRing.SampleRing(800.0, nonTwoStageStep, kCh, mutableBuf.data(), kRingCap, 0,
                            static_cast<std::int64_t>(kRingCap), outR);

        // Mutate the same buffer in-place (same pointer, no Reset()).
        std::fill(mutableBuf.begin(), mutableBuf.end(), -0.25f);

        // Return to two-stage mode at the same position.
        modeContig.SampleContiguous(800.0, 4.0, kCh, mutableBuf.data(), 0, kRingCap, outC);
        modeRing.SampleRing(800.0, 4.0, kCh, mutableBuf.data(), kRingCap, 0, static_cast<std::int64_t>(kRingCap), outR);
        freshSess.SampleContiguous(800.0, 4.0, kCh, mutableBuf.data(), 0, kRingCap, outFresh);
        for (std::size_t c = 0; c < kCh; ++c) {
            Expect(std::abs(static_cast<double>(outC[c]) - outFresh[c]) < 1e-6,
                   "Non-two-stage branch failed to invalidate Stage 1 cache (contiguous)");
            Expect(std::abs(static_cast<double>(outR[c]) - outFresh[c]) < 1e-6,
                   "Non-two-stage branch failed to invalidate Stage 1 cache (ring)");
        }
    }

    std::cout << "[Session Discontinuity Reset & Streaming] frames=" << outIdx << " maxDiff=" << std::scientific
              << std::setprecision(2) << maxStreamDiff << std::defaultfloat << " PASS\n";
}

void TestSessionRoutedChannelGating() {
    constexpr std::size_t kRingCap = 2048;
    constexpr std::size_t kRingMask = kRingCap - 1;
    constexpr std::size_t kTotalFrames = 1600;
    constexpr std::int64_t kBaseFrame = 1500; // Crosses ring wrap boundary 2048.

    // Validation checks for routed SampleRing overload.
    {
        spatial::HighQualitySincSession session;
        std::array<float, 16> dummy{};
        const std::array<std::size_t, 2> badIdx{0, 12};
        const std::array<std::size_t, 2> goodIdx{3, 10};
        auto expectThrows = [](auto&& fn, const std::string& label) {
            bool threw = false;
            try {
                fn();
            } catch (const std::runtime_error&) {
                threw = true;
            }
            Expect(threw, "Expected std::runtime_error for " + label);
        };
        expectThrows([&] {
            session.SampleRing(0.0, 0.5, 12, dummy.data(), 16, 0, 1, badIdx, dummy);
        }, "routed index >= sourceChannels");
        expectThrows([&] {
            session.SampleRing(0.0, 0.5, 12, dummy.data(), 16, 0, 1, goodIdx, std::span<float>(dummy.data(), 1));
        }, "routed output span too small");
        expectThrows([&] {
            session.SampleRing(0.0, 0.5, 33, dummy.data(), 16, 0, 1, goodIdx, dummy);
        }, "routed sourceChannels > 32");
        // Empty routed indices is a safe no-op.
        session.SampleRing(0.0, 0.5, 12, dummy.data(), 16, 0, 1, std::span<const std::size_t>{}, std::span<float>{});
    }

    struct RouteCase {
        const char* name;
        std::size_t srcCh;
        std::vector<std::size_t> route;
        double step;
    };
    const RouteCase cases[] = {
        {"12->2 96kHz (step=0.5)", 12, {3, 10}, 0.5},
        {"12->2 48kHz servo (step=1.0005)", 12, {3, 10}, 1.0005},
        {"12->2 44.1kHz (step=48/44.1)", 12, {11, 0}, 48000.0 / 44100.0},
        {"16->1 96kHz mono (step=0.5)", 16, {15}, 0.5},
        {"16->6 44.1kHz (step=48/44.1)", 16, {0, 5, 2, 11, 15, 7}, 48000.0 / 44100.0},
        {"12->2 two-stage (step=4.0)", 12, {3, 10}, 4.0},
        {"12->2 general 8kHz (step=6.0)", 12, {3, 10}, 6.0},
        {"12->12 identity (step=0.5)", 12, {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11}, 0.5},
    };

    double overallMaxErr = 0.0;
    for (const auto& tc : cases) {
        std::vector<float> cleanRing(kRingCap * tc.srcCh, 0.0f);
        std::vector<float> poisonedRing(kRingCap * tc.srcCh, std::numeric_limits<float>::quiet_NaN());

        std::vector<bool> isRouted(tc.srcCh, false);
        for (std::size_t idx : tc.route) isRouted[idx] = true;

        for (std::size_t f = 0; f < kTotalFrames; ++f) {
            const std::size_t slot = static_cast<std::size_t>(kBaseFrame + static_cast<std::int64_t>(f)) & kRingMask;
            for (std::size_t c = 0; c < tc.srcCh; ++c) {
                const double freq = 500.0 + 310.0 * static_cast<double>(c);
                const float v = static_cast<float>(
                    0.45 * std::sin(kTwoPi * freq * static_cast<double>(f) / 48000.0) +
                    0.15 * std::cos(kTwoPi * 6100.0 * static_cast<double>(f) / 48000.0 + 0.2 * static_cast<double>(c)));
                cleanRing[slot * tc.srcCh + c] = v;
                if (isRouted[c]) {
                    poisonedRing[slot * tc.srcCh + c] = v;
                }
            }
        }

        spatial::HighQualitySincSession fullSess;
        spatial::HighQualitySincSession routedSess;
        std::array<float, 32> fullOut{};
        std::array<float, 32> routedOut{};

        const std::int64_t validEnd = kBaseFrame + static_cast<std::int64_t>(kTotalFrames);
        const double startPos = static_cast<double>(kBaseFrame) + 520.37; // Straddles ring wrap at 2048.
        double caseMaxErr = 0.0;
        for (std::size_t i = 0; i < 64; ++i) {
            const double pos = startPos + static_cast<double>(i) * tc.step;
            fullSess.SampleRing(
                pos, tc.step, tc.srcCh, cleanRing.data(), kRingCap, kBaseFrame, validEnd,
                std::span<float>(fullOut.data(), tc.srcCh));
            routedSess.SampleRing(
                pos, tc.step, tc.srcCh, poisonedRing.data(), kRingCap, kBaseFrame, validEnd,
                tc.route, std::span<float>(routedOut.data(), tc.route.size()));

            for (std::size_t c = 0; c < tc.route.size(); ++c) {
                Expect(std::isfinite(routedOut[c]),
                       std::string("Routed SampleRing evaluated poisoned unrouted channel in ") + tc.name);
                const double err = std::abs(static_cast<double>(routedOut[c]) -
                                            static_cast<double>(fullOut[tc.route[c]]));
                caseMaxErr = std::max(caseMaxErr, err);
            }
        }
        overallMaxErr = std::max(overallMaxErr, caseMaxErr);
        Expect(caseMaxErr <= 1e-6,
               std::string("Routed SampleRing parity mismatch in ") + tc.name +
               " maxErr=" + std::to_string(caseMaxErr));
    }

    std::cout << "[Session Routed Channel Gating] maxErr=" << std::scientific << std::setprecision(2)
              << overallMaxErr << std::defaultfloat << " PASS\n";
}

void TestPerformanceRegression() {
    auto benchSession = [](double outRate, double step, std::size_t channels, std::size_t ringFrames, bool useContig,
                           double audioSeconds = 0.25) {
        std::vector<float> buf(ringFrames * channels);
        for (std::size_t i = 0; i < buf.size(); ++i) {
            buf[i] = std::sin(static_cast<float>(i) * 0.013f) * 0.5f;
        }
        const std::size_t outFrames = static_cast<std::size_t>(outRate * audioSeconds);
        std::array<float, 32> out{};
        double sink = 0.0;
        spatial::HighQualitySincSession session;

        // Warmup
        double pos = 1000.0;
        for (std::size_t n = 0; n < 256; ++n) {
            if (useContig) {
                session.SampleContiguous(pos, step, channels, buf.data(), 0, ringFrames,
                                         std::span<float>(out.data(), channels));
            } else {
                session.SampleRing(pos, step, channels, buf.data(), ringFrames, 0,
                                   static_cast<std::int64_t>(ringFrames),
                                   std::span<float>(out.data(), channels));
            }
            pos += step;
        }

        const double maxPos = static_cast<double>(ringFrames) - 1000.0;
        const double wrapSpan = std::floor((maxPos - 1000.0) / step) * step;
        pos = 1000.0;
        session.Reset();
        const auto t0 = std::chrono::steady_clock::now();
        for (std::size_t n = 0; n < outFrames; ++n) {
            if (useContig) {
                session.SampleContiguous(pos, step, channels, buf.data(), 0, ringFrames,
                                         std::span<float>(out.data(), channels));
            } else {
                session.SampleRing(pos, step, channels, buf.data(), ringFrames, 0,
                                   static_cast<std::int64_t>(ringFrames),
                                   std::span<float>(out.data(), channels));
            }
            sink += out[0];
            pos += step;
            if (pos > maxPos) pos -= wrapSpan;
        }
        const auto t1 = std::chrono::steady_clock::now();
        if (sink == 123456789.0) std::cout << sink;
        const double elapsedSec = std::chrono::duration<double>(t1 - t0).count();
        const double audioSec = static_cast<double>(outFrames) / outRate;
        return (elapsedSec / audioSec) * 100.0;
    };

    auto benchStridedReference = [](double outRate, double step, std::size_t channels, std::size_t ringFrames) {
        const std::size_t mask = ringFrames - 1;
        std::vector<float> buf(ringFrames * channels);
        for (std::size_t i = 0; i < buf.size(); ++i) {
            buf[i] = std::sin(static_cast<float>(i) * 0.013f) * 0.5f;
        }
        const std::size_t outFrames = static_cast<std::size_t>(outRate * 0.05);
        std::array<float, 32> out{};
        double sink = 0.0;
        double pos = 2000.0;
        const auto t0 = std::chrono::steady_clock::now();
        for (std::size_t n = 0; n < outFrames; ++n) {
            ReferenceSincSample(
                pos, step, channels,
                [&](std::int64_t f) noexcept -> const float* {
                    return buf.data() + (static_cast<std::size_t>(f) & mask) * channels;
                },
                std::span<float>(out.data(), channels));
            sink += out[0];
            pos += step;
            if (pos > 6000.0) pos -= 4000.0;
        }
        const auto t1 = std::chrono::steady_clock::now();
        if (sink == 123456789.0) std::cout << sink;
        const double elapsedSec = std::chrono::duration<double>(t1 - t0).count();
        const double audioSec = static_cast<double>(outFrames) / outRate;
        return (elapsedSec / audioSec) * 100.0;
    };

    const double pcm192New = benchSession(48000.0, 4.0, 8, 16384, false, 0.5);
    const double pcm192Old = benchStridedReference(48000.0, 4.0, 8, 8192);
    const double asio96New = benchSession(96000.0, 0.5, 12, 16384, true, 0.5);
    const double asio96Old = benchStridedReference(96000.0, 0.5, 12, 16384);

    // Extended microbenchmarks: clock-servo parity, fractional downsampling, and 6-channel 5.1.
    const double wasapiNeg = benchSession(48000.0, 0.999, 2, 16384, false, 1.5);
    const double wasapiPos1 = benchSession(48000.0, 1.0005, 2, 16384, false, 1.5);
    const double wasapiPos2 = benchSession(48000.0, 1.002, 2, 16384, false, 1.5);

    const double asioNeg = benchSession(48000.0, 0.999, 12, 16384, true, 0.75);
    const double asioPos1 = benchSession(48000.0, 1.0005, 12, 16384, true, 0.75);
    const double asioPos2 = benchSession(48000.0, 1.002, 12, 16384, true, 0.75);

    const double frac48to441 = benchSession(44100.0, 48000.0 / 44100.0, 2, 16384, false, 1.0);
    const double frac882to48 = benchSession(48000.0, 88200.0 / 48000.0, 8, 16384, false, 0.5);
    const double frac1764to48 = benchSession(48000.0, 176400.0 / 48000.0, 8, 16384, false, 0.5);
    const double pcm192_6ch = benchSession(48000.0, 4.0, 6, 16384, false, 0.5);

    std::cout << std::fixed << std::setprecision(2)
              << "[Perf 192kHz 8ch PCM]      session=" << pcm192New << "% core vs strided=" << pcm192Old
              << "% core (" << (pcm192Old / std::max(pcm192New, 0.001)) << "x speedup)\n"
              << "[Perf 96kHz 12ch ASIO]     session=" << asio96New << "% core vs strided=" << asio96Old
              << "% core (" << (asio96Old / std::max(asio96New, 0.001)) << "x speedup)\n"
              << "[Perf 48kHz 2ch WASAPI]    step=0.999:" << wasapiNeg << "%  step=1.0005:" << wasapiPos1
              << "% (" << (wasapiPos1 / std::max(wasapiNeg, 0.001)) << "x)  step=1.002:" << wasapiPos2
              << "% (" << (wasapiPos2 / std::max(wasapiNeg, 0.001)) << "x)\n"
              << "[Perf 48kHz 12ch ASIO]     step=0.999:" << asioNeg << "%  step=1.0005:" << asioPos1
              << "% (" << (asioPos1 / std::max(asioNeg, 0.001)) << "x)  step=1.002:" << asioPos2
              << "% (" << (asioPos2 / std::max(asioNeg, 0.001)) << "x)\n"
              << "[Perf 48->44.1kHz 2ch]     session=" << frac48to441 << "% core\n"
              << "[Perf 88.2->48kHz 8ch]     session=" << frac882to48 << "% core\n"
              << "[Perf 176.4->48kHz 8ch]    session=" << frac1764to48 << "% core\n"
              << "[Perf 192->48kHz 6ch 5.1]  session=" << pcm192_6ch << "% core\n";

    Expect(pcm192New < 5.0, "192 kHz 8ch PCM ingress exceeded 5.0% of 1 CPU core");
    Expect(asio96New < 5.0, "ASIO 7.1.4 96 kHz exceeded 5.0% of 1 CPU core");
    Expect(pcm192Old / std::max(pcm192New, 0.001) >= 5.0,
           "Expected >= 5x speedup over strided reference at 192 kHz 8ch");
    Expect(asio96Old / std::max(asio96New, 0.001) >= 5.0,
           "Expected >= 5x speedup over strided reference at 96 kHz 12ch");
    Expect(wasapiPos1 / std::max(wasapiNeg, 0.001) <= 1.15, "2ch WASAPI step=1.0005 exceeded 1.15x of step=0.999");
    Expect(wasapiPos2 / std::max(wasapiNeg, 0.001) <= 1.15, "2ch WASAPI step=1.002 exceeded 1.15x of step=0.999");
    Expect(asioPos1 / std::max(asioNeg, 0.001) <= 1.15, "12ch ASIO step=1.0005 exceeded 1.15x of step=0.999");
    Expect(asioPos2 / std::max(asioNeg, 0.001) <= 1.15, "12ch ASIO step=1.002 exceeded 1.15x of step=0.999");
    Expect(frac48to441 < 5.0, "48->44.1 kHz 2ch exceeded 5.0% of 1 CPU core");
    Expect(frac882to48 < 5.0, "88.2->48 kHz 8ch exceeded 5.0% of 1 CPU core");
    Expect(frac1764to48 < 5.0, "176.4->48 kHz 8ch exceeded 5.0% of 1 CPU core");
    Expect(pcm192_6ch < 5.0, "192->48 kHz 6ch (5.1) exceeded 5.0% of 1 CPU core");
}

}  // namespace

int main(int argc, char** argv) {
    bool runDeterministic = true;
    bool runBenchmark = false;

    for (int i = 1; i < argc; ++i) {
        const std::string arg(argv[i]);
        if (arg == "--deterministic") {
            runDeterministic = true;
            runBenchmark = false;
        } else if (arg == "--benchmark" || arg == "--bench") {
            runBenchmark = true;
        } else if (arg == "--benchmark-only") {
            runDeterministic = false;
            runBenchmark = true;
        } else if (arg == "--help" || arg == "-h") {
            std::cout << "Usage: sinc_resampler_tests [--deterministic | --benchmark | --benchmark-only]\n";
            return 0;
        } else {
            std::cerr << "Unknown argument: " << arg
                      << "\nUsage: sinc_resampler_tests [--deterministic | --benchmark | --benchmark-only]\n";
            return 2;
        }
    }

    if (runDeterministic) {
        TestRadiusAndValidation();
        TestReferenceAccuracyAndWrap();
        TestSpectralFidelity();
        TestSessionValidationAndSixChannelParity();
        TestSessionPositiveServoAccuracy();
        TestSessionTwoStageSpectralFidelity();
        TestSessionDiscontinuityReset();
        TestSessionRoutedChannelGating();
    }
    if (runBenchmark) {
        TestPerformanceRegression();
    }

    std::cout << (runBenchmark ? "ALL SINC RESAMPLER TESTS PASSED\n"
                               : "ALL SINC RESAMPLER DETERMINISTIC TESTS PASSED\n");
    return 0;
}
