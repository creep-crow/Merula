// SPDX-License-Identifier: Apache-2.0
// Internal AVX2+FMA kernel definitions shared between GCC/Clang target-attributed
// translation unit (sinc_resampler.cpp) and MSVC /arch:AVX2 translation unit
// (sinc_resampler_avx2.cpp). Do not include outside those two files.
#pragma once

#include <cstddef>
#include <immintrin.h>

#ifndef NSP_SINC_AVX2_TARGET
#define NSP_SINC_AVX2_TARGET
#endif

#define NSP_SINC_HELPER_NS avx2_helpers
#define NSP_SINC_HELPER_TARGET NSP_SINC_AVX2_TARGET
#include "sinc_resampler_helpers.h"
#undef NSP_SINC_HELPER_TARGET
#undef NSP_SINC_HELPER_NS

namespace spatial::detail {

namespace avx2 {

struct ExactWeightPolicy {
    static constexpr bool kUnroll4 = true;
    const float* w;

    NSP_SINC_AVX2_TARGET
    inline float Scalar(std::size_t k) const noexcept { return w[k]; }

    NSP_SINC_AVX2_TARGET
    inline __m128 Load4(std::size_t k) const noexcept { return _mm_loadu_ps(w + k); }

    NSP_SINC_AVX2_TARGET
    inline __m128 Broadcast128(std::size_t k) const noexcept { return _mm_broadcast_ss(w + k); }

    NSP_SINC_AVX2_TARGET
    inline __m256 Broadcast256(std::size_t k) const noexcept { return _mm256_broadcast_ss(w + k); }
};

struct InterpWeightPolicy {
    static constexpr bool kUnroll4 = false;
    const float* w0;
    const float* w1;
    float alpha;
    __m128 vAlpha;

    NSP_SINC_AVX2_TARGET
    InterpWeightPolicy(const float* w0In, const float* w1In, float alphaIn) noexcept
        : w0(w0In), w1(w1In), alpha(alphaIn), vAlpha(_mm_set1_ps(alphaIn)) {}

    NSP_SINC_AVX2_TARGET
    inline float Scalar(std::size_t k) const noexcept {
        return w0[k] + alpha * (w1[k] - w0[k]);
    }

    NSP_SINC_AVX2_TARGET
    inline __m128 Load4(std::size_t k) const noexcept {
        const __m128 a0 = _mm_loadu_ps(w0 + k);
        const __m128 a1 = _mm_loadu_ps(w1 + k);
        return _mm_fmadd_ps(vAlpha, _mm_sub_ps(a1, a0), a0);
    }

    NSP_SINC_AVX2_TARGET
    inline __m128 Broadcast128(std::size_t k) const noexcept {
        return _mm_set1_ps(Scalar(k));
    }

    NSP_SINC_AVX2_TARGET
    inline __m256 Broadcast256(std::size_t k) const noexcept {
        return _mm256_set1_ps(Scalar(k));
    }
};

NSP_SINC_AVX2_TARGET
inline __m256 ExpandStereoWeights(__m128 w4) noexcept {
    const __m128 wLo = _mm_unpacklo_ps(w4, w4);
    const __m128 wHi = _mm_unpackhi_ps(w4, w4);
    return _mm256_insertf128_ps(_mm256_castps128_ps256(wLo), wHi, 1);
}

template <class WeightPolicy>
NSP_SINC_AVX2_TARGET
static inline void AccumulateSpanAvx2Impl(
    const float* pcm,
    const WeightPolicy& policy,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    if (channels == 2) {
        __m256 acc0 = _mm256_setzero_ps();
        __m256 acc1 = _mm256_setzero_ps();
        std::size_t k = 0;
        for (; k + 8 <= count; k += 8) {
            const __m256 wA256 = ExpandStereoWeights(policy.Load4(k));
            acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + k * 2), wA256, acc0);

            const __m256 wB256 = ExpandStereoWeights(policy.Load4(k + 4));
            acc1 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + (k + 4) * 2), wB256, acc1);
        }
        acc0 = _mm256_add_ps(acc0, acc1);
        for (; k + 4 <= count; k += 4) {
            const __m256 wA256 = ExpandStereoWeights(policy.Load4(k));
            acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + k * 2), wA256, acc0);
        }
        const __m128 sum128 = _mm_add_ps(_mm256_castps256_ps128(acc0), _mm256_extractf128_ps(acc0, 1));
        avx2_helpers::StoreStereoPairAndTail(sum128, pcm, policy, k, count, sums);
        return;
    }

    if (channels == 6) {
        __m128 acc0a = _mm_loadu_ps(sums);
        __m128 acc0b = _mm_castsi128_ps(_mm_loadu_si64(sums + 4));
        __m128 acc1a = _mm_setzero_ps();
        __m128 acc1b = _mm_setzero_ps();
        std::size_t k = 0;
        if constexpr (WeightPolicy::kUnroll4) {
            __m128 acc2a = _mm_setzero_ps();
            __m128 acc2b = _mm_setzero_ps();
            __m128 acc3a = _mm_setzero_ps();
            __m128 acc3b = _mm_setzero_ps();
            for (; k + 4 <= count; k += 4) {
                const float* p0 = pcm + (k + 0) * 6;
                const __m128 w0 = policy.Broadcast128(k + 0);
                acc0a = _mm_fmadd_ps(_mm_loadu_ps(p0), w0, acc0a);
                acc0b = _mm_fmadd_ps(_mm_castsi128_ps(_mm_loadu_si64(p0 + 4)), w0, acc0b);

                const float* p1 = p0 + 6;
                const __m128 w1 = policy.Broadcast128(k + 1);
                acc1a = _mm_fmadd_ps(_mm_loadu_ps(p1), w1, acc1a);
                acc1b = _mm_fmadd_ps(_mm_castsi128_ps(_mm_loadu_si64(p1 + 4)), w1, acc1b);

                const float* p2 = p0 + 12;
                const __m128 w2 = policy.Broadcast128(k + 2);
                acc2a = _mm_fmadd_ps(_mm_loadu_ps(p2), w2, acc2a);
                acc2b = _mm_fmadd_ps(_mm_castsi128_ps(_mm_loadu_si64(p2 + 4)), w2, acc2b);

                const float* p3 = p0 + 18;
                const __m128 w3 = policy.Broadcast128(k + 3);
                acc3a = _mm_fmadd_ps(_mm_loadu_ps(p3), w3, acc3a);
                acc3b = _mm_fmadd_ps(_mm_castsi128_ps(_mm_loadu_si64(p3 + 4)), w3, acc3b);
            }
            acc0a = _mm_add_ps(_mm_add_ps(acc0a, acc1a), _mm_add_ps(acc2a, acc3a));
            acc0b = _mm_add_ps(_mm_add_ps(acc0b, acc1b), _mm_add_ps(acc2b, acc3b));
        } else {
            for (; k + 2 <= count; k += 2) {
                const float* p0 = pcm + k * 6;
                const __m128 wa = policy.Broadcast128(k);
                acc0a = _mm_fmadd_ps(_mm_loadu_ps(p0), wa, acc0a);
                acc0b = _mm_fmadd_ps(_mm_castsi128_ps(_mm_loadu_si64(p0 + 4)), wa, acc0b);

                const float* p1 = p0 + 6;
                const __m128 wb = policy.Broadcast128(k + 1);
                acc1a = _mm_fmadd_ps(_mm_loadu_ps(p1), wb, acc1a);
                acc1b = _mm_fmadd_ps(_mm_castsi128_ps(_mm_loadu_si64(p1 + 4)), wb, acc1b);
            }
            acc0a = _mm_add_ps(acc0a, acc1a);
            acc0b = _mm_add_ps(acc0b, acc1b);
        }
        for (; k < count; ++k) {
            const float* p = pcm + k * 6;
            const __m128 wk = policy.Broadcast128(k);
            acc0a = _mm_fmadd_ps(_mm_loadu_ps(p), wk, acc0a);
            acc0b = _mm_fmadd_ps(_mm_castsi128_ps(_mm_loadu_si64(p + 4)), wk, acc0b);
        }
        avx2_helpers::Store6ChannelSums(sums, acc0a, acc0b);
        return;
    }

    if (channels == 8) {
        __m256 acc0 = _mm256_loadu_ps(sums);
        __m256 acc1 = _mm256_setzero_ps();
        std::size_t k = 0;
        if constexpr (WeightPolicy::kUnroll4) {
            __m256 acc2 = _mm256_setzero_ps();
            __m256 acc3 = _mm256_setzero_ps();
            for (; k + 4 <= count; k += 4) {
                acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + (k + 0) * 8), policy.Broadcast256(k + 0), acc0);
                acc1 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + (k + 1) * 8), policy.Broadcast256(k + 1), acc1);
                acc2 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + (k + 2) * 8), policy.Broadcast256(k + 2), acc2);
                acc3 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + (k + 3) * 8), policy.Broadcast256(k + 3), acc3);
            }
            acc0 = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
        } else {
            for (; k + 2 <= count; k += 2) {
                acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + k * 8), policy.Broadcast256(k), acc0);
                acc1 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + (k + 1) * 8), policy.Broadcast256(k + 1), acc1);
            }
            acc0 = _mm256_add_ps(acc0, acc1);
        }
        for (; k < count; ++k) {
            acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(pcm + k * 8), policy.Broadcast256(k), acc0);
        }
        _mm256_storeu_ps(sums, acc0);
        return;
    }

    if (channels == 12) {
        __m256 acc0a = _mm256_loadu_ps(sums);
        __m128 acc0b = _mm_loadu_ps(sums + 8);
        __m256 acc1a = _mm256_setzero_ps();
        __m128 acc1b = _mm_setzero_ps();
        std::size_t k = 0;
        for (; k + 2 <= count; k += 2) {
            const float* p0 = pcm + k * 12;
            const __m256 w0_256 = policy.Broadcast256(k);
            acc0a = _mm256_fmadd_ps(_mm256_loadu_ps(p0), w0_256, acc0a);
            acc0b = _mm_fmadd_ps(_mm_loadu_ps(p0 + 8), _mm256_castps256_ps128(w0_256), acc0b);

            const float* p1 = p0 + 12;
            const __m256 w1_256 = policy.Broadcast256(k + 1);
            acc1a = _mm256_fmadd_ps(_mm256_loadu_ps(p1), w1_256, acc1a);
            acc1b = _mm_fmadd_ps(_mm_loadu_ps(p1 + 8), _mm256_castps256_ps128(w1_256), acc1b);
        }
        acc0a = _mm256_add_ps(acc0a, acc1a);
        acc0b = _mm_add_ps(acc0b, acc1b);
        for (; k < count; ++k) {
            const float* p = pcm + k * 12;
            const __m256 wk = policy.Broadcast256(k);
            acc0a = _mm256_fmadd_ps(_mm256_loadu_ps(p), wk, acc0a);
            acc0b = _mm_fmadd_ps(_mm_loadu_ps(p + 8), _mm256_castps256_ps128(wk), acc0b);
        }
        _mm256_storeu_ps(sums, acc0a);
        _mm_storeu_ps(sums + 8, acc0b);
        return;
    }

    if (channels == 16) {
        __m256 acc0a = _mm256_loadu_ps(sums);
        __m256 acc0b = _mm256_loadu_ps(sums + 8);
        __m256 acc1a = _mm256_setzero_ps();
        __m256 acc1b = _mm256_setzero_ps();
        std::size_t k = 0;
        for (; k + 2 <= count; k += 2) {
            const float* p0 = pcm + k * 16;
            const __m256 w0 = policy.Broadcast256(k);
            acc0a = _mm256_fmadd_ps(_mm256_loadu_ps(p0), w0, acc0a);
            acc0b = _mm256_fmadd_ps(_mm256_loadu_ps(p0 + 8), w0, acc0b);

            const float* p1 = p0 + 16;
            const __m256 w1 = policy.Broadcast256(k + 1);
            acc1a = _mm256_fmadd_ps(_mm256_loadu_ps(p1), w1, acc1a);
            acc1b = _mm256_fmadd_ps(_mm256_loadu_ps(p1 + 8), w1, acc1b);
        }
        acc0a = _mm256_add_ps(acc0a, acc1a);
        acc0b = _mm256_add_ps(acc0b, acc1b);
        for (; k < count; ++k) {
            const float* p = pcm + k * 16;
            const __m256 wk = policy.Broadcast256(k);
            acc0a = _mm256_fmadd_ps(_mm256_loadu_ps(p), wk, acc0a);
            acc0b = _mm256_fmadd_ps(_mm256_loadu_ps(p + 8), wk, acc0b);
        }
        _mm256_storeu_ps(sums, acc0a);
        _mm256_storeu_ps(sums + 8, acc0b);
        return;
    }

    for (std::size_t k = 0; k < count; ++k) {
        const float wk = policy.Scalar(k);
        const __m256 vw = _mm256_set1_ps(wk);
        const float* p = pcm + k * channels;
        std::size_t c = 0;
        for (; c + 8 <= channels; c += 8) {
            _mm256_storeu_ps(sums + c, _mm256_fmadd_ps(_mm256_loadu_ps(p + c), vw, _mm256_loadu_ps(sums + c)));
        }
        for (; c + 4 <= channels; c += 4) {
            _mm_storeu_ps(sums + c, _mm_fmadd_ps(_mm_loadu_ps(p + c), _mm256_castps256_ps128(vw), _mm_loadu_ps(sums + c)));
        }
        for (; c < channels; ++c) {
            sums[c] += p[c] * wk;
        }
    }
}

}  // namespace avx2

NSP_SINC_AVX2_TARGET
void AccumulateSpanExactAvx2(
    const float* pcm,
    const float* w,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    avx2::AccumulateSpanAvx2Impl(pcm, avx2::ExactWeightPolicy{w}, count, channels, sums);
}

NSP_SINC_AVX2_TARGET
void AccumulateSpanInterpAvx2(
    const float* pcm,
    const float* w0,
    const float* w1,
    float alpha,
    std::size_t count,
    std::size_t channels,
    float* sums) noexcept {
    avx2::AccumulateSpanAvx2Impl(pcm, avx2::InterpWeightPolicy{w0, w1, alpha}, count, channels, sums);
}

NSP_SINC_AVX2_TARGET
void HalfBandDecimateFrameAvx2(
    const float* center,
    float centerWeight,
    const float* oddWeights,
    std::size_t numOddPairs,
    std::size_t channels,
    float* out) noexcept {
    if (channels == 8) {
        __m256 acc = _mm256_mul_ps(_mm256_loadu_ps(center), _mm256_set1_ps(centerWeight));
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * 8;
            const __m256 sum = _mm256_add_ps(_mm256_loadu_ps(center - off), _mm256_loadu_ps(center + off));
            acc = _mm256_fmadd_ps(sum, _mm256_broadcast_ss(oddWeights + j), acc);
        }
        _mm256_storeu_ps(out, acc);
        return;
    }

    if (channels == 6) {
        const __m128 vc = _mm_set1_ps(centerWeight);
        __m128 acca = _mm_mul_ps(_mm_loadu_ps(center), vc);
        __m128 accb = _mm_mul_ps(_mm_castsi128_ps(_mm_loadu_si64(center + 4)), vc);
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * 6;
            const __m128 w = _mm_broadcast_ss(oddWeights + j);
            const __m128 sa = _mm_add_ps(_mm_loadu_ps(center - off), _mm_loadu_ps(center + off));
            const __m128 sb = _mm_add_ps(
                _mm_castsi128_ps(_mm_loadu_si64(center - off + 4)),
                _mm_castsi128_ps(_mm_loadu_si64(center + off + 4)));
            acca = _mm_fmadd_ps(sa, w, acca);
            accb = _mm_fmadd_ps(sb, w, accb);
        }
        avx2_helpers::Store6ChannelSums(out, acca, accb);
        return;
    }

    if (channels == 2) {
        float s0 = center[0] * centerWeight;
        float s1 = center[1] * centerWeight;
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * 2;
            const float w = oddWeights[j];
            s0 += (center[-static_cast<std::ptrdiff_t>(off)] + center[off]) * w;
            s1 += (center[-static_cast<std::ptrdiff_t>(off) + 1] + center[off + 1]) * w;
        }
        out[0] = s0;
        out[1] = s1;
        return;
    }

    if (channels == 12) {
        const __m256 vc = _mm256_set1_ps(centerWeight);
        __m256 acca = _mm256_mul_ps(_mm256_loadu_ps(center), vc);
        __m128 accb = _mm_mul_ps(_mm_loadu_ps(center + 8), _mm256_castps256_ps128(vc));
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * 12;
            const __m256 w = _mm256_broadcast_ss(oddWeights + j);
            const __m256 sa = _mm256_add_ps(_mm256_loadu_ps(center - off), _mm256_loadu_ps(center + off));
            const __m128 sb = _mm_add_ps(_mm_loadu_ps(center - off + 8), _mm_loadu_ps(center + off + 8));
            acca = _mm256_fmadd_ps(sa, w, acca);
            accb = _mm_fmadd_ps(sb, _mm256_castps256_ps128(w), accb);
        }
        _mm256_storeu_ps(out, acca);
        _mm_storeu_ps(out + 8, accb);
        return;
    }

    if (channels == 16) {
        const __m256 vc = _mm256_set1_ps(centerWeight);
        __m256 acca = _mm256_mul_ps(_mm256_loadu_ps(center), vc);
        __m256 accb = _mm256_mul_ps(_mm256_loadu_ps(center + 8), vc);
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * 16;
            const __m256 w = _mm256_broadcast_ss(oddWeights + j);
            const __m256 sa = _mm256_add_ps(_mm256_loadu_ps(center - off), _mm256_loadu_ps(center + off));
            const __m256 sb = _mm256_add_ps(_mm256_loadu_ps(center - off + 8), _mm256_loadu_ps(center + off + 8));
            acca = _mm256_fmadd_ps(sa, w, acca);
            accb = _mm256_fmadd_ps(sb, w, accb);
        }
        _mm256_storeu_ps(out, acca);
        _mm256_storeu_ps(out + 8, accb);
        return;
    }

    std::size_t c = 0;
    const __m256 vc = _mm256_set1_ps(centerWeight);
    for (; c + 8 <= channels; c += 8) {
        __m256 acc = _mm256_mul_ps(_mm256_loadu_ps(center + c), vc);
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * channels;
            const __m256 sum = _mm256_add_ps(_mm256_loadu_ps(center - off + c), _mm256_loadu_ps(center + off + c));
            acc = _mm256_fmadd_ps(sum, _mm256_broadcast_ss(oddWeights + j), acc);
        }
        _mm256_storeu_ps(out + c, acc);
    }
    for (; c + 4 <= channels; c += 4) {
        __m128 acc = _mm_mul_ps(_mm_loadu_ps(center + c), _mm256_castps256_ps128(vc));
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * channels;
            const __m128 sum = _mm_add_ps(_mm_loadu_ps(center - off + c), _mm_loadu_ps(center + off + c));
            acc = _mm_fmadd_ps(sum, _mm_broadcast_ss(oddWeights + j), acc);
        }
        _mm_storeu_ps(out + c, acc);
    }
    avx2_helpers::HalfBandDecimateTailScalar(center, centerWeight, oddWeights, numOddPairs, c, channels, out);
}

}  // namespace spatial::detail
