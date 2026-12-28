// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include "sinc_resampler.h"

#include <cstring>

#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
#if defined(_MSC_VER)
#include <intrin.h>
#elif defined(__GNUC__) || defined(__clang__)
#include <cpuid.h>
#endif
#endif

#if (defined(__x86_64__) || defined(_M_X64)) && (defined(__GNUC__) || defined(__clang__))
#define NSP_SINC_AVX2_TARGET __attribute__((target("avx2,fma")))
#include "sinc_resampler_avx2_impl.h"
#elif defined(_MSC_VER) && !defined(__clang__) && defined(_M_X64)
namespace spatial::detail {
void AccumulateSpanExactAvx2(
    const float* pcm,
    const float* w,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept;
void AccumulateSpanInterpAvx2(
    const float* pcm,
    const float* w0,
    const float* w1,
    float alpha,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept;
void HalfBandDecimateFrameAvx2(
    const float* center,
    float centerWeight,
    const float* oddWeights,
    std::size_t numOddPairs,
    std::size_t channels,
    float* out) noexcept;
}  // namespace spatial::detail
#endif

namespace spatial {
namespace {
using coeff_t = double;
#include "../third_party/libsamplerate/high_qual_coeffs.h"

constexpr std::size_t kMaxChannels = 32;
constexpr double kPi = 3.14159265358979323846;

// Phase-major polyphase filter banks:
// - 1x bank (step <= 1.0):            512 phases x 286 taps (stride 288)
// - Servo bank (1.0 < step <= 1.002): 512 phases x 288 taps (stride 288)
// - 48->44.1 bank:                    256 phases x 312 taps (stride 320)
// - Compact 88.2->48 bank:            256 phases x 192 taps (stride 192, L1D-resident)
// - Compact 2x (96->48) bank:         256 phases x 192 taps (stride 192, L1D-resident)
// - Exact 2x / 4x banks & prototype:  retained for static HighQualitySinc reference parity
constexpr std::size_t kPhases1x = 512;
constexpr std::int64_t kFirstOffset1x = -142;
constexpr std::size_t kTaps1x = 286;
constexpr std::size_t kStride1x = 288;

constexpr std::size_t kPhasesServo = 512;
constexpr std::int64_t kFirstOffsetServo = -143;
constexpr std::size_t kTapsServo = 288;
constexpr std::size_t kStrideServo = 288;
constexpr double kServoMaxStep = 1.002;

constexpr std::size_t kPhases48to441 = 256;
constexpr std::int64_t kFirstOffset48to441 = -155;
constexpr std::size_t kTaps48to441 = 312;
constexpr std::size_t kStride48to441 = 320;
constexpr double kStep48to441 = 48000.0 / 44100.0;

constexpr std::size_t kPhasesCompact = 256;
constexpr std::int64_t kFirstOffsetCompact = -95;
constexpr std::size_t kTapsCompact = 192;
constexpr std::size_t kStrideCompact = 192;
constexpr double kCompactBeta = 10.5;

constexpr std::size_t kPhasesCustom = 128;

constexpr std::size_t kPhases2x = 128;
constexpr std::int64_t kFirstOffset2x = -285;
constexpr std::size_t kTaps2x = 572;
constexpr std::size_t kStride2x = 576;

constexpr std::size_t kPhases4x = 64;
constexpr std::int64_t kFirstOffset4x = -571;
constexpr std::size_t kTaps4x = 1144;
constexpr std::size_t kStride4x = 1152;

constexpr std::size_t kProtoIncrement = 512;
constexpr std::size_t kProtoMaxDist = 143;
constexpr std::size_t kProtoLen = kProtoMaxDist * kProtoIncrement + 2;

constexpr std::size_t kChunkTaps = 256;

// Stage 1 symmetric 2:1 half-band FIR (31 taps: center + 8 non-zero odd pairs).
constexpr std::int64_t kHalfBandRadius = 15;
constexpr std::size_t kHalfBandOddPairs = 8;
constexpr double kHalfBandBeta = 10.5;

// Per-session intermediate Stage 1 ring buffer (power of two).
constexpr std::size_t kStage1RingFrames = 512;
constexpr std::size_t kStage1RingMask = kStage1RingFrames - 1;

constexpr double kTwoStageMinStep = 2.05;
constexpr double kTwoStageMaxStep = 4.01;

double BesselI0(double x) noexcept {
    double sum = 1.0;
    double term = 1.0;
    const double y = (x * 0.5) * (x * 0.5);
    for (int k = 1; k < 32; ++k) {
        term *= y / static_cast<double>(k * k);
        sum += term;
        if (term < 1e-16 * sum) break;
    }
    return sum;
}

inline std::int64_t FloorDiv2(std::int64_t x) noexcept {
    return (x >= 0) ? (x / 2) : ((x - 1) / 2);
}

struct PolyphaseTables {
    alignas(32) float bank1x[kPhases1x + 1][kStride1x];
    alignas(32) float bankServo[kPhasesServo + 1][kStrideServo];
    alignas(32) float bank48to441[kPhases48to441 + 1][kStride48to441];
    alignas(32) float bankCompact882to48[kPhasesCompact + 1][kStrideCompact];
    alignas(32) float bankCompact2x[kPhasesCompact + 1][kStrideCompact];
    alignas(32) float bank2x[kPhases2x + 1][kStride2x];
    alignas(32) float bank4x[kPhases4x + 1][kStride4x];
    alignas(32) float proto[kProtoLen];
    float halfBandCenter;
    alignas(32) float halfBandOdd[kHalfBandOddPairs];
};

template <std::size_t Phases, std::size_t Taps, std::size_t Stride>
void FillPolyphaseBank(float (&bank)[Phases + 1][Stride], std::int64_t firstOffset, double scale) {
    double raw[Taps];
    for (std::size_t p = 0; p <= Phases; ++p) {
        const double frac = static_cast<double>(p) / static_cast<double>(Phases);
        double dc = 0.0;
        for (std::size_t t = 0; t < Taps; ++t) {
            const double d = (static_cast<double>(firstOffset + static_cast<std::int64_t>(t)) - frac) * scale;
            const double w = HighQualitySinc::Coefficient(d) * scale;
            raw[t] = w;
            dc += w;
        }
        const double invDc = (dc != 0.0) ? (1.0 / dc) : 1.0;
        for (std::size_t t = 0; t < Taps; ++t) {
            bank[p][t] = static_cast<float>(raw[t] * invDc);
        }
        for (std::size_t t = Taps; t < Stride; ++t) {
            bank[p][t] = 0.0f;
        }
    }
}

template <std::size_t Phases, std::size_t Taps, std::size_t Stride>
void FillKaiserPolyphaseBank(
    float (&bank)[Phases + 1][Stride],
    std::int64_t firstOffset,
    double cutoffNorm,
    double beta) noexcept {
    const double invI0 = 1.0 / BesselI0(beta);
    const double halfWidth = static_cast<double>(Taps) * 0.5;
    double raw[Taps];
    for (std::size_t p = 0; p <= Phases; ++p) {
        const double frac = static_cast<double>(p) / static_cast<double>(Phases);
        double dc = 0.0;
        for (std::size_t t = 0; t < Taps; ++t) {
            const double x = static_cast<double>(firstOffset + static_cast<std::int64_t>(t)) - frac;
            const double u = x / halfWidth;
            double w = 0.0;
            if (std::abs(u) < 1.0) {
                const double win = BesselI0(beta * std::sqrt(1.0 - u * u)) * invI0;
                const double sinc = (std::abs(x) < 1e-12)
                                        ? (2.0 * cutoffNorm)
                                        : (std::sin(2.0 * kPi * cutoffNorm * x) / (kPi * x));
                w = sinc * win;
            }
            raw[t] = w;
            dc += w;
        }
        const double invDc = (dc != 0.0) ? (1.0 / dc) : 1.0;
        for (std::size_t t = 0; t < Taps; ++t) {
            bank[p][t] = static_cast<float>(raw[t] * invDc);
        }
        for (std::size_t t = Taps; t < Stride; ++t) {
            bank[p][t] = 0.0f;
        }
    }
}

void FillHalfBandCoeffs(float& centerOut, float (&oddOut)[kHalfBandOddPairs]) noexcept {
    const double invI0 = 1.0 / BesselI0(kHalfBandBeta);
    double center = 0.5;
    double odd[kHalfBandOddPairs]{};
    double dc = center;
    for (std::size_t j = 0; j < kHalfBandOddPairs; ++j) {
        const double k = static_cast<double>(2 * j + 1);
        const double u = k / static_cast<double>(kHalfBandRadius);
        const double arg = std::max(0.0, 1.0 - u * u);
        const double win = BesselI0(kHalfBandBeta * std::sqrt(arg)) * invI0;
        const double sinc = std::sin(kPi * k * 0.5) / (kPi * k);
        odd[j] = sinc * win;
        dc += 2.0 * odd[j];
    }
    const double invDc = 1.0 / dc;
    centerOut = static_cast<float>(center * invDc);
    for (std::size_t j = 0; j < kHalfBandOddPairs; ++j) {
        oddOut[j] = static_cast<float>(odd[j] * invDc);
    }
}

void InitPolyphaseTables(PolyphaseTables& t) {
    FillPolyphaseBank<kPhases1x, kTaps1x, kStride1x>(t.bank1x, kFirstOffset1x, 1.0);
    FillPolyphaseBank<kPhasesServo, kTapsServo, kStrideServo>(t.bankServo, kFirstOffsetServo, 1.0 / kServoMaxStep);
    FillPolyphaseBank<kPhases48to441, kTaps48to441, kStride48to441>(
        t.bank48to441, kFirstOffset48to441, 44100.0 / 48000.0);
    FillKaiserPolyphaseBank<kPhasesCompact, kTapsCompact, kStrideCompact>(
        t.bankCompact882to48, kFirstOffsetCompact, 21800.0 / 88200.0, kCompactBeta);
    FillKaiserPolyphaseBank<kPhasesCompact, kTapsCompact, kStrideCompact>(
        t.bankCompact2x, kFirstOffsetCompact, 21800.0 / 96000.0, kCompactBeta);
    FillPolyphaseBank<kPhases2x, kTaps2x, kStride2x>(t.bank2x, kFirstOffset2x, 0.5);
    FillPolyphaseBank<kPhases4x, kTaps4x, kStride4x>(t.bank4x, kFirstOffset4x, 0.25);
    for (std::size_t i = 0; i < kProtoLen; ++i) {
        t.proto[i] = static_cast<float>(
            HighQualitySinc::Coefficient(static_cast<double>(i) / static_cast<double>(kProtoIncrement)));
    }
    FillHalfBandCoeffs(t.halfBandCenter, t.halfBandOdd);
}

// Static zero-heap-allocation storage initialized once on first use without large stack frames.
const PolyphaseTables& GetTables() {
    static const PolyphaseTables* const tablesPtr = []() -> const PolyphaseTables* {
        static PolyphaseTables tables{};
        InitPolyphaseTables(tables);
        return &tables;
    }();
    return *tablesPtr;
}

inline void ValidateRequest(double position, double step, std::size_t channels, std::span<float> out) {
    if (!std::isfinite(position) || !std::isfinite(step) || step <= 0.0 || step > 32.0 ||
        channels > kMaxChannels || out.size() < channels) {
        throw std::runtime_error("Invalid sinc interpolation request");
    }
}

inline void ValidateRingCapacity(std::size_t ringCapacity) {
    if (ringCapacity == 0 || (ringCapacity & (ringCapacity - 1)) != 0) {
        throw std::runtime_error("Invalid sinc ring buffer capacity");
    }
}

#if defined(__x86_64__) || defined(_M_X64)

bool DetectAvx2Fma() noexcept {
#if defined(_MSC_VER) && !defined(__clang__)
    int info[4]{};
    __cpuid(info, 0);
    if (info[0] < 7) return false;
    __cpuid(info, 1);
    const bool hasOsxsave = (info[2] & (1 << 27)) != 0;
    const bool hasAvx = (info[2] & (1 << 28)) != 0;
    const bool hasFma = (info[2] & (1 << 12)) != 0;
    if (!hasOsxsave || !hasAvx || !hasFma) return false;
    const unsigned long long xcr0 = _xgetbv(0);
    if ((xcr0 & 0x6ULL) != 0x6ULL) return false;
    __cpuidex(info, 7, 0);
    return (info[1] & (1 << 5)) != 0;
#elif defined(__GNUC__) || defined(__clang__)
    unsigned int eax = 0, ebx = 0, ecx = 0, edx = 0;
    if (!__get_cpuid(1, &eax, &ebx, &ecx, &edx)) return false;
    const bool hasOsxsave = (ecx & (1u << 27)) != 0;
    const bool hasAvx = (ecx & (1u << 28)) != 0;
    const bool hasFma = (ecx & (1u << 12)) != 0;
    if (!hasOsxsave || !hasAvx || !hasFma) return false;
    unsigned int xcr0Lo = 0, xcr0Hi = 0;
    __asm__ volatile("xgetbv" : "=a"(xcr0Lo), "=d"(xcr0Hi) : "c"(0));
    if ((xcr0Lo & 0x6u) != 0x6u) return false;
    if (!__get_cpuid_count(7, 0, &eax, &ebx, &ecx, &edx)) return false;
    return (ebx & (1u << 5)) != 0;
#else
    return false;
#endif
}

inline bool HasAvx2Fma() noexcept {
    static const bool supported = DetectAvx2Fma();
    return supported;
}

void AccumulateSpanExactSse2(
    const float* pcm,
    const float* w,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    if (channels == 2) {
        __m128 acc0 = _mm_setzero_ps();
        __m128 acc1 = _mm_setzero_ps();
        std::size_t k = 0;
        for (; k + 4 <= count; k += 4) {
            const __m128 w4 = _mm_loadu_ps(w + k);
            acc0 = _mm_add_ps(acc0, _mm_mul_ps(_mm_loadu_ps(pcm + k * 2), _mm_unpacklo_ps(w4, w4)));
            acc1 = _mm_add_ps(acc1, _mm_mul_ps(_mm_loadu_ps(pcm + (k + 2) * 2), _mm_unpackhi_ps(w4, w4)));
        }
        acc0 = _mm_add_ps(acc0, acc1);
        const __m128 pairs = _mm_add_ps(acc0, _mm_movehl_ps(acc0, acc0));
        alignas(16) float tmp[4];
        _mm_store_ps(tmp, pairs);
        float s0 = sums[0] + tmp[0];
        float s1 = sums[1] + tmp[1];
        for (; k < count; ++k) {
            const float wk = w[k];
            s0 += pcm[k * 2] * wk;
            s1 += pcm[k * 2 + 1] * wk;
        }
        sums[0] = s0;
        sums[1] = s1;
        return;
    }

    if (channels == 6) {
        __m128 acca = _mm_loadu_ps(sums);
        __m128 accb = _mm_castsi128_ps(_mm_loadu_si64(sums + 4));
        for (std::size_t k = 0; k < count; ++k) {
            const float* p = pcm + k * 6;
            const __m128 wk = _mm_set1_ps(w[k]);
            acca = _mm_add_ps(acca, _mm_mul_ps(_mm_loadu_ps(p), wk));
            accb = _mm_add_ps(accb, _mm_mul_ps(_mm_castsi128_ps(_mm_loadu_si64(p + 4)), wk));
        }
        _mm_storeu_ps(sums, acca);
        alignas(16) float tmp[4];
        _mm_store_ps(tmp, accb);
        sums[4] = tmp[0];
        sums[5] = tmp[1];
        return;
    }

    for (std::size_t k = 0; k < count; ++k) {
        const float wk = w[k];
        const __m128 vw = _mm_set1_ps(wk);
        const float* p = pcm + k * channels;
        std::size_t c = 0;
        for (; c + 4 <= channels; c += 4) {
            _mm_storeu_ps(sums + c, _mm_add_ps(_mm_loadu_ps(sums + c), _mm_mul_ps(_mm_loadu_ps(p + c), vw)));
        }
        for (; c < channels; ++c) {
            sums[c] += p[c] * wk;
        }
    }
}

void AccumulateSpanInterpSse2(
    const float* pcm,
    const float* w0,
    const float* w1,
    float alpha,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    if (channels == 2) {
        const __m128 vAlpha = _mm_set1_ps(alpha);
        __m128 acc0 = _mm_setzero_ps();
        __m128 acc1 = _mm_setzero_ps();
        std::size_t k = 0;
        for (; k + 4 <= count; k += 4) {
            const __m128 a0 = _mm_loadu_ps(w0 + k);
            const __m128 a1 = _mm_loadu_ps(w1 + k);
            const __m128 w4 = _mm_add_ps(a0, _mm_mul_ps(vAlpha, _mm_sub_ps(a1, a0)));
            acc0 = _mm_add_ps(acc0, _mm_mul_ps(_mm_loadu_ps(pcm + k * 2), _mm_unpacklo_ps(w4, w4)));
            acc1 = _mm_add_ps(acc1, _mm_mul_ps(_mm_loadu_ps(pcm + (k + 2) * 2), _mm_unpackhi_ps(w4, w4)));
        }
        acc0 = _mm_add_ps(acc0, acc1);
        const __m128 pairs = _mm_add_ps(acc0, _mm_movehl_ps(acc0, acc0));
        alignas(16) float tmp[4];
        _mm_store_ps(tmp, pairs);
        float s0 = sums[0] + tmp[0];
        float s1 = sums[1] + tmp[1];
        for (; k < count; ++k) {
            const float wk = w0[k] + alpha * (w1[k] - w0[k]);
            s0 += pcm[k * 2] * wk;
            s1 += pcm[k * 2 + 1] * wk;
        }
        sums[0] = s0;
        sums[1] = s1;
        return;
    }

    if (channels == 6) {
        __m128 acca = _mm_loadu_ps(sums);
        __m128 accb = _mm_castsi128_ps(_mm_loadu_si64(sums + 4));
        for (std::size_t k = 0; k < count; ++k) {
            const float* p = pcm + k * 6;
            const __m128 wk = _mm_set1_ps(w0[k] + alpha * (w1[k] - w0[k]));
            acca = _mm_add_ps(acca, _mm_mul_ps(_mm_loadu_ps(p), wk));
            accb = _mm_add_ps(accb, _mm_mul_ps(_mm_castsi128_ps(_mm_loadu_si64(p + 4)), wk));
        }
        _mm_storeu_ps(sums, acca);
        alignas(16) float tmp[4];
        _mm_store_ps(tmp, accb);
        sums[4] = tmp[0];
        sums[5] = tmp[1];
        return;
    }

    for (std::size_t k = 0; k < count; ++k) {
        const float wk = w0[k] + alpha * (w1[k] - w0[k]);
        const __m128 vw = _mm_set1_ps(wk);
        const float* p = pcm + k * channels;
        std::size_t c = 0;
        for (; c + 4 <= channels; c += 4) {
            _mm_storeu_ps(sums + c, _mm_add_ps(_mm_loadu_ps(sums + c), _mm_mul_ps(_mm_loadu_ps(p + c), vw)));
        }
        for (; c < channels; ++c) {
            sums[c] += p[c] * wk;
        }
    }
}

void HalfBandDecimateFrameSse2(
    const float* center,
    float centerWeight,
    const float* oddWeights,
    std::size_t numOddPairs,
    std::size_t channels,
    float* out) noexcept {
    std::size_t c = 0;
    const __m128 vc = _mm_set1_ps(centerWeight);
    for (; c + 4 <= channels; c += 4) {
        __m128 acc = _mm_mul_ps(_mm_loadu_ps(center + c), vc);
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * channels;
            const __m128 sum = _mm_add_ps(_mm_loadu_ps(center - off + c), _mm_loadu_ps(center + off + c));
            acc = _mm_add_ps(acc, _mm_mul_ps(sum, _mm_set1_ps(oddWeights[j])));
        }
        _mm_storeu_ps(out + c, acc);
    }
    for (; c < channels; ++c) {
        float acc = center[c] * centerWeight;
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * channels;
            acc += (center[-static_cast<std::ptrdiff_t>(off) + c] + center[off + c]) * oddWeights[j];
        }
        out[c] = acc;
    }
}

#else

void AccumulateSpanExactScalar(
    const float* pcm,
    const float* w,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    for (std::size_t k = 0; k < count; ++k) {
        const float wk = w[k];
        const float* p = pcm + k * channels;
        for (std::size_t c = 0; c < channels; ++c) {
            sums[c] += p[c] * wk;
        }
    }
}

void AccumulateSpanInterpScalar(
    const float* pcm,
    const float* w0,
    const float* w1,
    float alpha,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    for (std::size_t k = 0; k < count; ++k) {
        const float wk = w0[k] + alpha * (w1[k] - w0[k]);
        const float* p = pcm + k * channels;
        for (std::size_t c = 0; c < channels; ++c) {
            sums[c] += p[c] * wk;
        }
    }
}

void HalfBandDecimateFrameScalar(
    const float* center,
    float centerWeight,
    const float* oddWeights,
    std::size_t numOddPairs,
    std::size_t channels,
    float* out) noexcept {
    for (std::size_t c = 0; c < channels; ++c) {
        float acc = center[c] * centerWeight;
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * channels;
            acc += (center[-static_cast<std::ptrdiff_t>(off) + c] + center[off + c]) * oddWeights[j];
        }
        out[c] = acc;
    }
}

#endif

inline void AccumulateSpanExact(
    const float* pcm,
    const float* w,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    if (count == 0) return;
#if defined(__x86_64__) || defined(_M_X64)
    if (HasAvx2Fma()) {
        detail::AccumulateSpanExactAvx2(pcm, w, count, channels, sums);
        return;
    }
    AccumulateSpanExactSse2(pcm, w, count, channels, sums);
#else
    AccumulateSpanExactScalar(pcm, w, count, channels, sums);
#endif
}

inline void AccumulateSpanInterp(
    const float* pcm,
    const float* w0,
    const float* w1,
    float alpha,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    if (count == 0) return;
#if defined(__x86_64__) || defined(_M_X64)
    if (HasAvx2Fma()) {
        detail::AccumulateSpanInterpAvx2(pcm, w0, w1, alpha, count, channels, sums);
        return;
    }
    AccumulateSpanInterpSse2(pcm, w0, w1, alpha, count, channels, sums);
#else
    AccumulateSpanInterpScalar(pcm, w0, w1, alpha, count, channels, sums);
#endif
}

inline void HalfBandDecimateFrame(
    const float* center,
    float centerWeight,
    const float* oddWeights,
    std::size_t numOddPairs,
    std::size_t channels,
    float* out) noexcept {
#if defined(__x86_64__) || defined(_M_X64)
    if (HasAvx2Fma()) {
        detail::HalfBandDecimateFrameAvx2(center, centerWeight, oddWeights, numOddPairs, channels, out);
        return;
    }
    HalfBandDecimateFrameSse2(center, centerWeight, oddWeights, numOddPairs, channels, out);
#else
    HalfBandDecimateFrameScalar(center, centerWeight, oddWeights, numOddPairs, channels, out);
#endif
}

struct PolyphaseSpec {
    const float* row0 = nullptr;
    const float* row1 = nullptr;
    float alpha = 0.0f;
    std::int64_t firstFrame = 0;
    std::size_t tapCount = 0;
    bool exactPhase = true;
};

template <std::size_t Rows, std::size_t Stride>
void FillPolyphaseSpec(
    double position,
    const float (&bank)[Rows][Stride],
    std::int64_t firstOffset,
    std::size_t taps,
    PolyphaseSpec& spec) noexcept {
    constexpr std::size_t Phases = Rows - 1;
    const std::int64_t p0 = static_cast<std::int64_t>(std::floor(position));
    const double frac = position - static_cast<double>(p0);
    const double phasePos = frac * static_cast<double>(Phases);
    std::size_t idx = static_cast<std::size_t>(phasePos);
    if (idx >= Phases) {
        idx = Phases;
        spec.row0 = bank[idx];
        spec.row1 = nullptr;
        spec.alpha = 0.0f;
        spec.exactPhase = true;
    } else {
        const float a = static_cast<float>(phasePos - static_cast<double>(idx));
        spec.row0 = bank[idx];
        if (a <= 1e-7f) {
            spec.row1 = nullptr;
            spec.alpha = 0.0f;
            spec.exactPhase = true;
        } else if (a >= 1.0f - 1e-7f) {
            spec.row0 = bank[idx + 1];
            spec.row1 = nullptr;
            spec.alpha = 0.0f;
            spec.exactPhase = true;
        } else {
            spec.row1 = bank[idx + 1];
            spec.alpha = a;
            spec.exactPhase = false;
        }
    }
    spec.firstFrame = p0 + firstOffset;
    spec.tapCount = taps;
}

bool TrySelectStaticPolyphase(double position, double step, const PolyphaseTables& tables, PolyphaseSpec& spec) noexcept {
    if (step <= 1.0) {
        FillPolyphaseSpec(position, tables.bank1x, kFirstOffset1x, kTaps1x, spec);
        return true;
    }
    if (std::abs(step - kStep48to441) <= 1e-12) {
        FillPolyphaseSpec(position, tables.bank48to441, kFirstOffset48to441, kTaps48to441, spec);
        return true;
    }
    if (std::abs(step - 2.0) <= 1e-12) {
        FillPolyphaseSpec(position, tables.bank2x, kFirstOffset2x, kTaps2x, spec);
        return true;
    }
    if (std::abs(step - 4.0) <= 1e-12) {
        FillPolyphaseSpec(position, tables.bank4x, kFirstOffset4x, kTaps4x, spec);
        return true;
    }
    return false;
}

inline double ComputeProtoWeightsChunk(
    const float* proto,
    std::int64_t chunkStartFrame,
    std::size_t count,
    double position,
    double scale,
    float* weightsOut) noexcept {
    constexpr double kMaxIndex = static_cast<double>(kProtoMaxDist * kProtoIncrement);
    const double stepIdx = scale * static_cast<double>(kProtoIncrement);
    const float fScale = static_cast<float>(scale);
    double dc = 0.0;
    for (std::size_t i = 0; i < count; ++i) {
        const double dist = std::abs(static_cast<double>(chunkStartFrame + static_cast<std::int64_t>(i)) - position);
        const double idx = dist * stepIdx;
        if (idx >= kMaxIndex) {
            weightsOut[i] = 0.0f;
        } else {
            const std::size_t j = static_cast<std::size_t>(idx);
            const float t = static_cast<float>(idx - static_cast<double>(j));
            const float w = (proto[j] + t * (proto[j + 1] - proto[j])) * fScale;
            weightsOut[i] = w;
            dc += static_cast<double>(w);
        }
    }
    return dc;
}

struct ContiguousSlice {
    const float* pcm = nullptr;
    std::size_t tapOffset = 0;
    std::size_t count = 0;
};

// Splits [firstFrame, firstFrame + tapCount) intersected with [validBegin, validEnd)
// in a power-of-two ring buffer into at most 2 contiguous slices.
std::size_t BuildRingSlices(
    const float* ringData,
    std::size_t ringCapacity,
    std::int64_t validBegin,
    std::int64_t validEnd,
    std::int64_t firstFrame,
    std::size_t tapCount,
    std::size_t channels,
    ContiguousSlice (&slices)[2]) noexcept {
    const std::int64_t windowEnd = firstFrame + static_cast<std::int64_t>(tapCount);
    const std::int64_t effectiveBegin = std::max<std::int64_t>(
        0, std::max<std::int64_t>(validBegin, validEnd - static_cast<std::int64_t>(ringCapacity)));
    const std::int64_t lo = std::max<std::int64_t>(firstFrame, effectiveBegin);
    const std::int64_t hi = std::min<std::int64_t>(windowEnd, validEnd);
    if (lo >= hi) return 0;

    const std::size_t total = static_cast<std::size_t>(hi - lo);
    const std::size_t tapOffset = static_cast<std::size_t>(lo - firstFrame);
    const std::size_t mask = ringCapacity - 1;
    const std::size_t startIdx = static_cast<std::size_t>(lo) & mask;
    const std::size_t untilWrap = ringCapacity - startIdx;

    if (total <= untilWrap) {
        slices[0] = {ringData + startIdx * channels, tapOffset, total};
        return 1;
    }
    slices[0] = {ringData + startIdx * channels, tapOffset, untilWrap};
    slices[1] = {ringData, tapOffset + untilWrap, total - untilWrap};
    return 2;
}

// Same as BuildRingSlices but allows negative frame indices (used by Stage 1 intermediate ring).
std::size_t BuildSignedRingSlices(
    const float* ringData,
    std::size_t ringCapacity,
    std::int64_t validBegin,
    std::int64_t validEnd,
    std::int64_t firstFrame,
    std::size_t tapCount,
    std::size_t channels,
    ContiguousSlice (&slices)[2]) noexcept {
    const std::int64_t windowEnd = firstFrame + static_cast<std::int64_t>(tapCount);
    const std::int64_t effectiveBegin = std::max<std::int64_t>(
        validBegin, validEnd - static_cast<std::int64_t>(ringCapacity));
    const std::int64_t lo = std::max<std::int64_t>(firstFrame, effectiveBegin);
    const std::int64_t hi = std::min<std::int64_t>(windowEnd, validEnd);
    if (lo >= hi) return 0;

    const std::size_t total = static_cast<std::size_t>(hi - lo);
    const std::size_t tapOffset = static_cast<std::size_t>(lo - firstFrame);
    const std::size_t mask = ringCapacity - 1;
    const std::size_t startIdx = static_cast<std::size_t>(lo) & mask;
    const std::size_t untilWrap = ringCapacity - startIdx;

    if (total <= untilWrap) {
        slices[0] = {ringData + startIdx * channels, tapOffset, total};
        return 1;
    }
    slices[0] = {ringData + startIdx * channels, tapOffset, untilWrap};
    slices[1] = {ringData, tapOffset + untilWrap, total - untilWrap};
    return 2;
}

inline void EvaluatePolyphaseContiguous(
    const PolyphaseSpec& spec,
    const float* frames,
    std::int64_t baseFrame,
    std::size_t frameCount,
    std::size_t channels,
    std::span<float> out) noexcept {
    alignas(32) float sums[kMaxChannels]{};
    if (frames != nullptr && frameCount > 0) {
        const std::int64_t validBegin = baseFrame;
        const std::int64_t validEnd = baseFrame + static_cast<std::int64_t>(frameCount);
        const std::int64_t windowEnd = spec.firstFrame + static_cast<std::int64_t>(spec.tapCount);
        const std::int64_t lo = std::max<std::int64_t>(spec.firstFrame, validBegin);
        const std::int64_t hi = std::min<std::int64_t>(windowEnd, validEnd);
        if (lo < hi) {
            const std::size_t count = static_cast<std::size_t>(hi - lo);
            const std::size_t tapOff = static_cast<std::size_t>(lo - spec.firstFrame);
            const float* pcm = frames + static_cast<std::size_t>(lo - baseFrame) * channels;
            if (spec.exactPhase) {
                AccumulateSpanExact(pcm, spec.row0 + tapOff, count, channels, sums);
            } else {
                AccumulateSpanInterp(pcm, spec.row0 + tapOff, spec.row1 + tapOff, spec.alpha, count, channels, sums);
            }
        }
    }
    for (std::size_t c = 0; c < channels; ++c) out[c] = sums[c];
}

inline void EvaluatePolyphaseRing(
    const PolyphaseSpec& spec,
    const float* ringData,
    std::size_t ringCapacity,
    std::int64_t validBegin,
    std::int64_t validEnd,
    std::size_t channels,
    std::span<float> out) noexcept {
    alignas(32) float sums[kMaxChannels]{};
    if (ringData != nullptr && validEnd > validBegin) {
        ContiguousSlice slices[2];
        const std::size_t numSlices = BuildRingSlices(
            ringData, ringCapacity, validBegin, validEnd, spec.firstFrame, spec.tapCount, channels, slices);
        for (std::size_t s = 0; s < numSlices; ++s) {
            if (spec.exactPhase) {
                AccumulateSpanExact(slices[s].pcm, spec.row0 + slices[s].tapOffset, slices[s].count, channels, sums);
            } else {
                AccumulateSpanInterp(
                    slices[s].pcm,
                    spec.row0 + slices[s].tapOffset,
                    spec.row1 + slices[s].tapOffset,
                    spec.alpha,
                    slices[s].count,
                    channels,
                    sums);
            }
        }
    }
    for (std::size_t c = 0; c < channels; ++c) out[c] = sums[c];
}

void HalfBandDecimateBoundaryContig(
    std::int64_t centerFrame,
    const float* frames,
    std::int64_t validBegin,
    std::int64_t validEnd,
    std::size_t channels,
    const PolyphaseTables& tables,
    float* out) noexcept {
    for (std::size_t c = 0; c < channels; ++c) out[c] = 0.0f;
    if (frames == nullptr || validEnd <= validBegin) return;

    if (centerFrame >= validBegin && centerFrame < validEnd) {
        const float* p = frames + static_cast<std::size_t>(centerFrame - validBegin) * channels;
        const float w = tables.halfBandCenter;
        for (std::size_t c = 0; c < channels; ++c) out[c] = p[c] * w;
    }
    for (std::size_t j = 0; j < kHalfBandOddPairs; ++j) {
        const std::int64_t off = static_cast<std::int64_t>(2 * j + 1);
        const float w = tables.halfBandOdd[j];
        const std::int64_t fL = centerFrame - off;
        const std::int64_t fR = centerFrame + off;
        const bool hasL = (fL >= validBegin && fL < validEnd);
        const bool hasR = (fR >= validBegin && fR < validEnd);
        if (hasL && hasR) {
            const float* pL = frames + static_cast<std::size_t>(fL - validBegin) * channels;
            const float* pR = frames + static_cast<std::size_t>(fR - validBegin) * channels;
            for (std::size_t c = 0; c < channels; ++c) out[c] += (pL[c] + pR[c]) * w;
        } else if (hasL) {
            const float* pL = frames + static_cast<std::size_t>(fL - validBegin) * channels;
            for (std::size_t c = 0; c < channels; ++c) out[c] += pL[c] * w;
        } else if (hasR) {
            const float* pR = frames + static_cast<std::size_t>(fR - validBegin) * channels;
            for (std::size_t c = 0; c < channels; ++c) out[c] += pR[c] * w;
        }
    }
}

void HalfBandDecimateBoundaryRing(
    std::int64_t centerFrame,
    const float* ringData,
    std::size_t ringCapacity,
    std::int64_t effectiveBegin,
    std::int64_t validEnd,
    std::size_t channels,
    const PolyphaseTables& tables,
    float* out) noexcept {
    for (std::size_t c = 0; c < channels; ++c) out[c] = 0.0f;
    if (ringData == nullptr || validEnd <= effectiveBegin) return;

    const std::size_t mask = ringCapacity - 1;
    if (centerFrame >= effectiveBegin && centerFrame < validEnd) {
        const float* p = ringData + (static_cast<std::size_t>(centerFrame) & mask) * channels;
        const float w = tables.halfBandCenter;
        for (std::size_t c = 0; c < channels; ++c) out[c] = p[c] * w;
    }
    for (std::size_t j = 0; j < kHalfBandOddPairs; ++j) {
        const std::int64_t off = static_cast<std::int64_t>(2 * j + 1);
        const float w = tables.halfBandOdd[j];
        const std::int64_t fL = centerFrame - off;
        const std::int64_t fR = centerFrame + off;
        const bool hasL = (fL >= effectiveBegin && fL < validEnd);
        const bool hasR = (fR >= effectiveBegin && fR < validEnd);
        if (hasL && hasR) {
            const float* pL = ringData + (static_cast<std::size_t>(fL) & mask) * channels;
            const float* pR = ringData + (static_cast<std::size_t>(fR) & mask) * channels;
            for (std::size_t c = 0; c < channels; ++c) out[c] += (pL[c] + pR[c]) * w;
        } else if (hasL) {
            const float* pL = ringData + (static_cast<std::size_t>(fL) & mask) * channels;
            for (std::size_t c = 0; c < channels; ++c) out[c] += pL[c] * w;
        } else if (hasR) {
            const float* pR = ringData + (static_cast<std::size_t>(fR) & mask) * channels;
            for (std::size_t c = 0; c < channels; ++c) out[c] += pR[c] * w;
        }
    }
}

}  // namespace

double HighQualitySinc::Coefficient(double distance) {
    const double index = std::abs(distance) * slow_high_qual_coeffs.increment;
    if (index >= 340237) return 0;
    const auto i = static_cast<unsigned>(index);
    const double t = index - i;
    // Cubic interpolation of the densely sampled filter, not of audio PCM.
    // This avoids the high-frequency error of linear table interpolation.
    const double a = slow_high_qual_coeffs.coeffs[i ? i - 1 : 1];
    const double b = slow_high_qual_coeffs.coeffs[i];
    const double c = slow_high_qual_coeffs.coeffs[i + 1];
    const double d = slow_high_qual_coeffs.coeffs[i + 2];
    return b + .5 * t * (c - a + t * (2 * a - 5 * b + 4 * c - d + t * (3 * (b - c) + d - a)));
}

void HighQualitySinc::SampleContiguous(
    double position,
    double step,
    std::size_t channels,
    const float* frames,
    std::int64_t baseFrame,
    std::size_t frameCount,
    std::span<float> out) {
    ValidateRequest(position, step, channels, out);
    if (channels == 0) return;

    const PolyphaseTables& tables = GetTables();
    PolyphaseSpec spec{};
    if (TrySelectStaticPolyphase(position, step, tables, spec)) {
        EvaluatePolyphaseContiguous(spec, frames, baseFrame, frameCount, channels, out);
        return;
    }

    // General downsampling path (arbitrary step > 1.0): chunked L2-resident prototype + SIMD.
    alignas(32) float sums[kMaxChannels]{};
    const std::int64_t validBegin = baseFrame;
    const std::int64_t validEnd = baseFrame + static_cast<std::int64_t>(frameCount);
    const double scale = 1.0 / step;
    const std::int64_t first = static_cast<std::int64_t>(std::ceil(position - 143.0 / scale));
    const std::int64_t last = static_cast<std::int64_t>(std::floor(position + 143.0 / scale));
    alignas(32) float chunkWeights[kChunkTaps];
    double dc = 0.0;

    for (std::int64_t f = first; f <= last; f += static_cast<std::int64_t>(kChunkTaps)) {
        const std::size_t count = static_cast<std::size_t>(
            std::min<std::int64_t>(static_cast<std::int64_t>(kChunkTaps), last - f + 1));
        dc += ComputeProtoWeightsChunk(tables.proto, f, count, position, scale, chunkWeights);
        if (frames != nullptr && frameCount > 0) {
            const std::int64_t lo = std::max<std::int64_t>(f, validBegin);
            const std::int64_t hi = std::min<std::int64_t>(f + static_cast<std::int64_t>(count), validEnd);
            if (lo < hi) {
                const std::size_t spanCount = static_cast<std::size_t>(hi - lo);
                const std::size_t tapOff = static_cast<std::size_t>(lo - f);
                const float* pcm = frames + static_cast<std::size_t>(lo - baseFrame) * channels;
                AccumulateSpanExact(pcm, chunkWeights + tapOff, spanCount, channels, sums);
            }
        }
    }

    const float invDc = (dc != 0.0) ? static_cast<float>(1.0 / dc) : 0.0f;
    for (std::size_t c = 0; c < channels; ++c) out[c] = sums[c] * invDc;
}

void HighQualitySinc::SampleRing(
    double position,
    double step,
    std::size_t channels,
    const float* ringData,
    std::size_t ringCapacity,
    std::int64_t validBegin,
    std::int64_t validEnd,
    std::span<float> out) {
    ValidateRequest(position, step, channels, out);
    ValidateRingCapacity(ringCapacity);
    if (channels == 0) return;

    const PolyphaseTables& tables = GetTables();
    PolyphaseSpec spec{};
    if (TrySelectStaticPolyphase(position, step, tables, spec)) {
        EvaluatePolyphaseRing(spec, ringData, ringCapacity, validBegin, validEnd, channels, out);
        return;
    }

    // General downsampling path (arbitrary step > 1.0): chunked L2-resident prototype + SIMD.
    alignas(32) float sums[kMaxChannels]{};
    const double scale = 1.0 / step;
    const std::int64_t first = static_cast<std::int64_t>(std::ceil(position - 143.0 / scale));
    const std::int64_t last = static_cast<std::int64_t>(std::floor(position + 143.0 / scale));
    alignas(32) float chunkWeights[kChunkTaps];
    double dc = 0.0;

    for (std::int64_t f = first; f <= last; f += static_cast<std::int64_t>(kChunkTaps)) {
        const std::size_t count = static_cast<std::size_t>(
            std::min<std::int64_t>(static_cast<std::int64_t>(kChunkTaps), last - f + 1));
        dc += ComputeProtoWeightsChunk(tables.proto, f, count, position, scale, chunkWeights);
        if (ringData != nullptr && validEnd > validBegin) {
            ContiguousSlice slices[2];
            const std::size_t numSlices = BuildRingSlices(
                ringData, ringCapacity, validBegin, validEnd, f, count, channels, slices);
            for (std::size_t s = 0; s < numSlices; ++s) {
                AccumulateSpanExact(slices[s].pcm, chunkWeights + slices[s].tapOffset, slices[s].count, channels, sums);
            }
        }
    }

    const float invDc = (dc != 0.0) ? static_cast<float>(1.0 / dc) : 0.0f;
    for (std::size_t c = 0; c < channels; ++c) out[c] = sums[c] * invDc;
}

void HighQualitySinc::SampleCallback(
    double position,
    double step,
    std::size_t channels,
    const float* (*getFrame)(void*, std::int64_t),
    void* ctx,
    std::span<float> out) {
    ValidateRequest(position, step, channels, out);
    if (channels == 0) return;

    const PolyphaseTables& tables = GetTables();
    alignas(32) float sums[kMaxChannels]{};

    PolyphaseSpec spec{};
    if (TrySelectStaticPolyphase(position, step, tables, spec)) {
        for (std::size_t t = 0; t < spec.tapCount; ++t) {
            if (const float* frame = getFrame(ctx, spec.firstFrame + static_cast<std::int64_t>(t))) {
                const float w = spec.exactPhase
                                    ? spec.row0[t]
                                    : (spec.row0[t] + spec.alpha * (spec.row1[t] - spec.row0[t]));
                for (std::size_t c = 0; c < channels; ++c) {
                    sums[c] += frame[c] * w;
                }
            }
        }
        for (std::size_t c = 0; c < channels; ++c) out[c] = sums[c];
        return;
    }

    const double scale = 1.0 / step;
    const std::int64_t first = static_cast<std::int64_t>(std::ceil(position - 143.0 / scale));
    const std::int64_t last = static_cast<std::int64_t>(std::floor(position + 143.0 / scale));
    alignas(32) float chunkWeights[kChunkTaps];
    double dc = 0.0;

    for (std::int64_t f = first; f <= last; f += static_cast<std::int64_t>(kChunkTaps)) {
        const std::size_t count = static_cast<std::size_t>(
            std::min<std::int64_t>(static_cast<std::int64_t>(kChunkTaps), last - f + 1));
        dc += ComputeProtoWeightsChunk(tables.proto, f, count, position, scale, chunkWeights);
        for (std::size_t i = 0; i < count; ++i) {
            if (const float* frame = getFrame(ctx, f + static_cast<std::int64_t>(i))) {
                const float w = chunkWeights[i];
                for (std::size_t c = 0; c < channels; ++c) {
                    sums[c] += frame[c] * w;
                }
            }
        }
    }

    const float invDc = (dc != 0.0) ? static_cast<float>(1.0 / dc) : 0.0f;
    for (std::size_t c = 0; c < channels; ++c) out[c] = sums[c] * invDc;
}

struct HighQualitySincSession::State {
    // Stage 1 intermediate 2:1 decimated ring buffer (allocated once per session).
    alignas(32) float stage1Ring[kStage1RingFrames * kMaxChannels]{};
    std::int64_t stage1Begin = 0;
    std::int64_t stage1End = 0;
    std::size_t stage1Channels = 0;
    const float* lastInputPtr = nullptr;
    std::size_t lastRingCapacity = 0;
    bool lastUseRing = false;
    bool stage1Valid = false;

    // Session-cached custom polyphase bank for arbitrary ratios in (1.002, 2.05].
    alignas(32) float customBank[kPhasesCustom + 1][kStrideCompact]{};
    double customBankStep = 0.0;

    void ResetHistory() noexcept {
        stage1Begin = 0;
        stage1End = 0;
        stage1Channels = 0;
        lastInputPtr = nullptr;
        lastRingCapacity = 0;
        stage1Valid = false;
    }

    void SelectSingleStageBank(
        double position,
        double step,
        const PolyphaseTables& tables,
        PolyphaseSpec& spec) noexcept {
        if (step <= 1.0) {
            FillPolyphaseSpec(position, tables.bank1x, kFirstOffset1x, kTaps1x, spec);
            return;
        }
        if (step <= kServoMaxStep) {
            FillPolyphaseSpec(position, tables.bankServo, kFirstOffsetServo, kTapsServo, spec);
            return;
        }
        if (step >= 1.084 && step <= 1.092) {
            FillPolyphaseSpec(position, tables.bank48to441, kFirstOffset48to441, kTaps48to441, spec);
            return;
        }
        if (step >= 1.830 && step <= 1.845) {
            FillPolyphaseSpec(position, tables.bankCompact882to48, kFirstOffsetCompact, kTapsCompact, spec);
            return;
        }
        if (step >= 1.995 && step <= 2.005) {
            FillPolyphaseSpec(position, tables.bankCompact2x, kFirstOffsetCompact, kTapsCompact, spec);
            return;
        }
        if (customBankStep <= 0.0 || std::abs(step - customBankStep) > customBankStep * 0.0025) {
            const double cutoffNorm = std::clamp(0.454 / (step * 1.0025), 0.05, 0.454);
            FillKaiserPolyphaseBank<kPhasesCustom, kTapsCompact, kStrideCompact>(
                customBank, kFirstOffsetCompact, cutoffNorm, kCompactBeta);
            customBankStep = step;
        }
        FillPolyphaseSpec(position, customBank, kFirstOffsetCompact, kTapsCompact, spec);
    }

    void EvaluateStage2FromStage1(
        const PolyphaseSpec& spec,
        std::int64_t validBegin,
        std::int64_t validEnd,
        std::size_t channels,
        std::span<float> out) const noexcept {
        alignas(32) float sums[kMaxChannels]{};
        ContiguousSlice slices[2];
        const std::size_t numSlices = BuildSignedRingSlices(
            stage1Ring, kStage1RingFrames, validBegin, validEnd, spec.firstFrame, spec.tapCount, channels, slices);
        for (std::size_t s = 0; s < numSlices; ++s) {
            if (spec.exactPhase) {
                AccumulateSpanExact(slices[s].pcm, spec.row0 + slices[s].tapOffset, slices[s].count, channels, sums);
            } else {
                AccumulateSpanInterp(
                    slices[s].pcm,
                    spec.row0 + slices[s].tapOffset,
                    spec.row1 + slices[s].tapOffset,
                    spec.alpha,
                    slices[s].count,
                    channels,
                    sums);
            }
        }
        for (std::size_t c = 0; c < channels; ++c) out[c] = sums[c];
    }

    void SampleTwoStageContiguous(
        double position,
        double step,
        std::size_t channels,
        const float* frames,
        std::int64_t baseFrame,
        std::size_t frameCount,
        const PolyphaseTables& tables,
        std::span<float> out) noexcept {
        const double pos2 = position * 0.5;
        const double step2 = step * 0.5;
        PolyphaseSpec spec{};
        SelectSingleStageBank(pos2, step2, tables, spec);

        const std::int64_t needBegin = spec.firstFrame;
        const std::int64_t needEnd = spec.firstFrame + static_cast<std::int64_t>(spec.tapCount);
        const std::int64_t validBegin = baseFrame;
        const std::int64_t validEnd = baseFrame + static_cast<std::int64_t>(frameCount);

        if (!stage1Valid || lastUseRing || lastInputPtr != frames || stage1Channels != channels ||
            needBegin < stage1Begin || needBegin > stage1End ||
            needEnd > stage1End + static_cast<std::int64_t>(kStage1RingFrames)) {
            stage1Begin = needBegin;
            stage1End = needBegin;
            stage1Channels = channels;
            lastInputPtr = frames;
            lastRingCapacity = 0;
            lastUseRing = false;
            stage1Valid = true;
        }

        const std::int64_t completeEnd = FloorDiv2(validEnd - 1 - kHalfBandRadius) + 1;
        const std::int64_t computeFrom = std::max<std::int64_t>(stage1End, needBegin);

        for (std::int64_t m = computeFrom; m < needEnd; ++m) {
            float* dst = stage1Ring + (static_cast<std::size_t>(m) & kStage1RingMask) * channels;
            const std::int64_t centerFrame = m * 2;
            if (frames != nullptr &&
                centerFrame - kHalfBandRadius >= validBegin &&
                centerFrame + kHalfBandRadius < validEnd) {
                const float* centerPtr = frames + static_cast<std::size_t>(centerFrame - validBegin) * channels;
                HalfBandDecimateFrame(
                    centerPtr, tables.halfBandCenter, tables.halfBandOdd, kHalfBandOddPairs, channels, dst);
            } else {
                HalfBandDecimateBoundaryContig(
                    centerFrame, frames, validBegin, validEnd, channels, tables, dst);
            }
        }

        const std::int64_t newCachedEnd = std::max<std::int64_t>(stage1End, std::min<std::int64_t>(needEnd, completeEnd));
        stage1End = newCachedEnd;
        const std::int64_t minKeep = std::max<std::int64_t>(stage1Begin, needEnd - static_cast<std::int64_t>(kStage1RingFrames));
        stage1Begin = std::min<std::int64_t>(minKeep, stage1End);

        EvaluateStage2FromStage1(spec, needBegin, needEnd, channels, out);
    }

    void SampleTwoStageRing(
        double position,
        double step,
        std::size_t channels,
        const float* ringData,
        std::size_t ringCapacity,
        std::int64_t validBegin,
        std::int64_t validEnd,
        const PolyphaseTables& tables,
        std::span<float> out) noexcept {
        const double pos2 = position * 0.5;
        const double step2 = step * 0.5;
        PolyphaseSpec spec{};
        SelectSingleStageBank(pos2, step2, tables, spec);

        const std::int64_t needBegin = spec.firstFrame;
        const std::int64_t needEnd = spec.firstFrame + static_cast<std::int64_t>(spec.tapCount);
        const std::int64_t effectiveBegin = std::max<std::int64_t>(
            0, std::max<std::int64_t>(validBegin, validEnd - static_cast<std::int64_t>(ringCapacity)));

        if (!stage1Valid || !lastUseRing || lastInputPtr != ringData || lastRingCapacity != ringCapacity ||
            stage1Channels != channels || needBegin < stage1Begin || needBegin > stage1End ||
            needEnd > stage1End + static_cast<std::int64_t>(kStage1RingFrames)) {
            stage1Begin = needBegin;
            stage1End = needBegin;
            stage1Channels = channels;
            lastInputPtr = ringData;
            lastRingCapacity = ringCapacity;
            lastUseRing = true;
            stage1Valid = true;
        }

        const std::int64_t completeEnd = FloorDiv2(validEnd - 1 - kHalfBandRadius) + 1;
        const std::int64_t computeFrom = std::max<std::int64_t>(stage1End, needBegin);
        const std::size_t ringMask = ringCapacity - 1;
        const std::size_t hbRadiusU = static_cast<std::size_t>(kHalfBandRadius);

        for (std::int64_t m = computeFrom; m < needEnd; ++m) {
            float* dst = stage1Ring + (static_cast<std::size_t>(m) & kStage1RingMask) * channels;
            const std::int64_t centerFrame = m * 2;
            if (ringData != nullptr &&
                centerFrame - kHalfBandRadius >= effectiveBegin &&
                centerFrame + kHalfBandRadius < validEnd) {
                const std::size_t centerIdx = static_cast<std::size_t>(centerFrame) & ringMask;
                if (centerIdx >= hbRadiusU && centerIdx + hbRadiusU < ringCapacity) {
                    HalfBandDecimateFrame(
                        ringData + centerIdx * channels,
                        tables.halfBandCenter,
                        tables.halfBandOdd,
                        kHalfBandOddPairs,
                        channels,
                        dst);
                } else {
                    HalfBandDecimateBoundaryRing(
                        centerFrame, ringData, ringCapacity, effectiveBegin, validEnd, channels, tables, dst);
                }
            } else {
                HalfBandDecimateBoundaryRing(
                    centerFrame, ringData, ringCapacity, effectiveBegin, validEnd, channels, tables, dst);
            }
        }

        const std::int64_t newCachedEnd = std::max<std::int64_t>(stage1End, std::min<std::int64_t>(needEnd, completeEnd));
        stage1End = newCachedEnd;
        const std::int64_t minKeep = std::max<std::int64_t>(stage1Begin, needEnd - static_cast<std::int64_t>(kStage1RingFrames));
        stage1Begin = std::min<std::int64_t>(minKeep, stage1End);

        EvaluateStage2FromStage1(spec, needBegin, needEnd, channels, out);
    }
};

HighQualitySincSession::HighQualitySincSession() : state_(std::make_unique<State>()) {
    (void)GetTables();
}

HighQualitySincSession::~HighQualitySincSession() = default;
HighQualitySincSession::HighQualitySincSession(HighQualitySincSession&&) noexcept = default;
HighQualitySincSession& HighQualitySincSession::operator=(HighQualitySincSession&&) noexcept = default;

void HighQualitySincSession::Reset() noexcept {
    if (state_) state_->ResetHistory();
}

unsigned HighQualitySincSession::Lookahead(double step) noexcept {
    if (!std::isfinite(step) || step <= 0.0) return HighQualitySinc::Radius(1.0);
    if (step > kTwoStageMinStep && step <= kTwoStageMaxStep) {
        // Stage 2 (192 taps -> radius 96 at intermediate rate) + Stage 1 half-band radius 15.
        return static_cast<unsigned>(2 * (kTapsCompact / 2) + kHalfBandRadius);
    }
    return HighQualitySinc::Radius(step);
}

void HighQualitySincSession::SampleContiguous(
    double position,
    double step,
    std::size_t channels,
    const float* frames,
    std::int64_t baseFrame,
    std::size_t frameCount,
    std::span<float> out) {
    ValidateRequest(position, step, channels, out);
    if (channels == 0) return;

    const PolyphaseTables& tables = GetTables();
    if (step <= kTwoStageMinStep) {
        state_->stage1Valid = false;
        PolyphaseSpec spec{};
        state_->SelectSingleStageBank(position, step, tables, spec);
        EvaluatePolyphaseContiguous(spec, frames, baseFrame, frameCount, channels, out);
        return;
    }
    if (step <= kTwoStageMaxStep) {
        state_->SampleTwoStageContiguous(position, step, channels, frames, baseFrame, frameCount, tables, out);
        return;
    }
    state_->stage1Valid = false;
    HighQualitySinc::SampleContiguous(position, step, channels, frames, baseFrame, frameCount, out);
}

void HighQualitySincSession::SampleRing(
    double position,
    double step,
    std::size_t channels,
    const float* ringData,
    std::size_t ringCapacity,
    std::int64_t validBegin,
    std::int64_t validEnd,
    std::span<float> out) {
    ValidateRequest(position, step, channels, out);
    ValidateRingCapacity(ringCapacity);
    if (channels == 0) return;

    const PolyphaseTables& tables = GetTables();
    if (step <= kTwoStageMinStep) {
        state_->stage1Valid = false;
        PolyphaseSpec spec{};
        state_->SelectSingleStageBank(position, step, tables, spec);
        EvaluatePolyphaseRing(spec, ringData, ringCapacity, validBegin, validEnd, channels, out);
        return;
    }
    if (step <= kTwoStageMaxStep) {
        state_->SampleTwoStageRing(position, step, channels, ringData, ringCapacity, validBegin, validEnd, tables, out);
        return;
    }
    state_->stage1Valid = false;
    HighQualitySinc::SampleRing(position, step, channels, ringData, ringCapacity, validBegin, validEnd, out);
}

}  // namespace spatial
