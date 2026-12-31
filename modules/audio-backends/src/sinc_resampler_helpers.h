// SPDX-License-Identifier: Apache-2.0
// Internal header-only epilogue helpers shared between AVX2 (target-attributed or
// MSVC /arch:AVX2) and default-target SSE2/scalar resampler kernels.
// Included with NSP_SINC_HELPER_NS and NSP_SINC_HELPER_TARGET configured by the caller.

#include <cstddef>
#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
#endif

#ifndef NSP_SINC_HELPER_NS
#define NSP_SINC_HELPER_NS base_helpers
#endif
#ifndef NSP_SINC_HELPER_TARGET
#define NSP_SINC_HELPER_TARGET
#endif

namespace spatial::detail::NSP_SINC_HELPER_NS {

#if defined(__x86_64__) || defined(_M_X64)

template <class WeightPolicy>
NSP_SINC_HELPER_TARGET
inline void StoreStereoPairAndTail(
    __m128 sum128,
    const float* pcm,
    const WeightPolicy& policy,
    std::size_t k,
    std::size_t count,
    float* sums) noexcept {
    const __m128 sumPairs = _mm_add_ps(sum128, _mm_movehl_ps(sum128, sum128));
    alignas(16) float tmp[4];
    _mm_store_ps(tmp, sumPairs);
    float s0 = sums[0] + tmp[0];
    float s1 = sums[1] + tmp[1];
    for (; k < count; ++k) {
        const float wk = policy.Scalar(k);
        s0 += pcm[k * 2] * wk;
        s1 += pcm[k * 2 + 1] * wk;
    }
    sums[0] = s0;
    sums[1] = s1;
}

NSP_SINC_HELPER_TARGET
inline void Store6ChannelSums(float* dst, __m128 accLo, __m128 accHi) noexcept {
    _mm_storeu_ps(dst, accLo);
    alignas(16) float tmp[4];
    _mm_store_ps(tmp, accHi);
    dst[4] = tmp[0];
    dst[5] = tmp[1];
}

#endif

NSP_SINC_HELPER_TARGET
inline void HalfBandDecimateTailScalar(
    const float* center,
    float centerWeight,
    const float* oddWeights,
    std::size_t numOddPairs,
    std::size_t startChannel,
    std::size_t channels,
    float* out) noexcept {
    for (std::size_t c = startChannel; c < channels; ++c) {
        float acc = center[c] * centerWeight;
        for (std::size_t j = 0; j < numOddPairs; ++j) {
            const std::size_t off = (2 * j + 1) * channels;
            acc += (center[-static_cast<std::ptrdiff_t>(off) + c] + center[off + c]) * oddWeights[j];
        }
        out[c] = acc;
    }
}

}  // namespace spatial::detail::NSP_SINC_HELPER_NS
