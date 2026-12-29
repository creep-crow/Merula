// SPDX-License-Identifier: Apache-2.0
// Silent G7 probe. Input is the native pool's interleaved 48 kHz f32 stereo.
// Only the rate conversion uses production code. Neither meter reads limiter,
// renderer or telemetry state. No audio device is opened.
#include "sinc_resampler.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <numbers>
#include <span>
#include <stdexcept>
#include <utility>
#include <vector>

namespace {
using Stereo = std::array<double, 2>;
constexpr double pi = std::numbers::pi;
constexpr std::size_t sourceRate = 48000;

// Use the analogue prototypes and a direct-form I recurrence, independently
// of the renderer's 48 kHz transposed sections. The second section retains
// BS.1770's unnormalised [1, -2, 1] numerator at every sample rate.
struct Biquad {
    double b0, b1, b2, a1, a2;
    double x1 = 0, x2 = 0, y1 = 0, y2 = 0;

    double apply(double x) {
        const double result = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = result;
        return result;
    }
};

Biquad weighting(double rate, bool shelf) {
    const double f = shelf ? 1681.974450955533 : 38.13547087602444;
    const double q = shelf ? 0.7071752369554196 : 0.5003270373238773;
    const double k = std::tan(pi * f / rate);
    const double d = 1 + k / q + k * k;
    const double a1 = 2 * (k * k - 1) / d;
    const double a2 = (1 - k / q + k * k) / d;
    if (!shelf) return {1, -2, 1, a1, a2};
    const double vh = std::pow(10., 3.999843853973347 / 20.);
    const double vb = std::pow(vh, 0.499666774154);
    return {(vh + vb * k / q + k * k) / d, 2 * (k * k - vh) / d, (vh - vb * k / q + k * k) / d, a1,
            a2};
}

void printLoudness(std::span<const float> pcm, std::size_t rate) {
    const auto shelf = weighting(rate, true);
    const auto highPass = weighting(rate, false);
    Biquad stage1[] = {shelf, shelf}, stage2[] = {highPass, highPass};
    const std::size_t hop = rate / 10;
    std::vector<double> energies;
    std::array<double, 4> history{};
    for (std::size_t start = 0; start + hop <= pcm.size() / 2; start += hop) {
        double energy = 0;
        for (std::size_t i = start; i < start + hop; ++i) {
            for (int ear = 0; ear < 2; ++ear) {
                const double x = stage2[ear].apply(stage1[ear].apply(pcm[2 * i + ear]));
                energy += x * x;
            }
        }
        history[(start / hop) % 4] = energy;
        if (start >= 3 * hop) {
            double sum = 0;
            for (double x : history)
                sum += x;
            energies.push_back(sum / (4 * hop));
        }
    }
    const auto meanAbove = [&](double threshold) {
        double sum = 0;
        std::size_t count = 0;
        for (double x : energies) {
            if (x > threshold) {
                sum += x;
                ++count;
            }
        }
        return std::pair{count ? sum / count : 0., count};
    };
    constexpr double offset = -0.691;
    const double absolute = std::pow(10., (-70 - offset) / 10.);
    const auto [preliminary, eligible] = meanAbove(absolute);
    const double gate = std::max(absolute, preliminary / 10.);
    const auto [integrated, accepted] = meanAbove(gate);
    std::cout << ",\"absolute_windows\":" << eligible << ",\"accepted_windows\":" << accepted
              << ",\"gate_lufs\":" << offset + 10 * std::log10(gate) << ",\"integrated_lufs\":";
    if (accepted)
        std::cout << offset + 10 * std::log10(integrated);
    else
        std::cout << "null";
    std::cout << ",\"window_powers\":[";
    for (std::size_t i = 0; i < energies.size(); ++i) {
        if (i) std::cout << ',';
        std::cout << energies[i];
    }
    std::cout << ']';
}

// Symmetric Blackman-windowed sinc. Normalise each fractional phase to
// preserve DC, and retain the integer grid exactly. Zero extension on both
// ends includes the reconstruction filter's pre-ring and post-ring.
void printPeak(std::span<const float> pcm, int factor) {
    constexpr int radius = 48;
    std::vector<float> padded(pcm.size() + 8 * radius);
    std::copy(pcm.begin(), pcm.end(), padded.begin() + 4 * radius);
    Stereo peaks{}, samples{};
    std::array<std::int64_t, 2> position{};
    for (std::size_t i = 0; i < pcm.size(); ++i) {
        if (!std::isfinite(pcm[i])) throw std::runtime_error("Non-finite PCM");
        const int ear = i % 2;
        const double x = std::abs(pcm[i]);
        if (x > samples[ear]) {
            samples[ear] = peaks[ear] = x;
            position[ear] = static_cast<std::int64_t>(i / 2) * factor;
        }
    }
    const auto frames = static_cast<std::int64_t>(pcm.size() / 2);
    for (int phase = 1; phase < factor; ++phase) {
        std::array<double, radius * 2> taps{};
        double sum = 0;
        for (int k = 0; k < radius * 2; ++k) {
            const double x = (k + 1 - radius) - double(phase) / factor;
            const double angle = pi * x / radius;
            const double window = 0.42 + 0.5 * std::cos(angle) + 0.08 * std::cos(2 * angle);
            taps[k] = window * std::sin(pi * x) / (pi * x);
            sum += taps[k];
        }
        for (auto& tap : taps)
            tap /= sum;
        for (std::int64_t i = -radius; i < frames + radius; ++i) {
            const float* s = padded.data() + 2 * (i + radius + 1);
            Stereo v{};
            for (int k = 0; k < radius * 2; ++k) {
                v[0] += taps[k] * s[k * 2];
                v[1] += taps[k] * s[k * 2 + 1];
            }
            for (int ear = 0; ear < 2; ++ear) {
                if (std::abs(v[ear]) > peaks[ear]) {
                    peaks[ear] = std::abs(v[ear]);
                    position[ear] = i * factor + phase;
                }
            }
        }
    }
    std::cout << ",\"sample_peak\":[" << samples[0] << ',' << samples[1] << ']'
              << ",\"true_peak\":[" << peaks[0] << ',' << peaks[1] << ']' << ",\"peak_index\":["
              << position[0] << ',' << position[1] << ']';
}

void report(std::span<const float> pcm, std::size_t rate, int factor) {
    std::cout << '"' << rate << "\":{\"frames\":" << pcm.size() / 2
              << ",\"reconstruction_hz\":" << rate * factor;
    printPeak(pcm, factor);
    printLoudness(pcm, rate);
    std::cout << '}';
}
} // namespace

int main(int argc, char** argv) try {
    if (argc != 2) throw std::runtime_error("Expected a stereo f32 file at 48 kHz");
    std::ifstream stream(argv[1], std::ios::binary | std::ios::ate);
    const std::streamoff size = stream.tellg();
    if (size <= 0 || size > 128 * 1024 * 1024 || size % (2 * sizeof(float))) {
        throw std::runtime_error("Invalid stereo f32 file size");
    }
    std::vector<float> source(size / sizeof(float));
    stream.seekg(0);
    if (!stream.read(reinterpret_cast<char*>(source.data()), size)) {
        throw std::runtime_error("Truncated stereo PCM");
    }
    std::cout << std::setprecision(17) << '{';
    report(source, sourceRate, 4);
    for (const std::size_t rate : {44100, 96000}) {
        // Simulate a drained backend at zero drift with the production
        // converter. Reconstruct true peaks from the resulting device frames.
        const auto frames = (source.size() / 2 * rate + sourceRate - 1) / sourceRate;
        std::vector<float> converted(2 * frames);
        for (std::size_t i = 0; i < frames; ++i) {
            spatial::HighQualitySinc::SampleContiguous(
                double(i * sourceRate) / rate, double(sourceRate) / rate, 2, source.data(), 0,
                source.size() / 2, {converted.data() + 2 * i, 2});
        }
        std::cout << ',';
        report(converted, rate, rate == 44100 ? 8 : 2);
    }
    std::cout << "}\n";
    return 0;
} catch (const std::exception& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
