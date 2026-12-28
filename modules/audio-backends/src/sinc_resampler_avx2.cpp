// SPDX-License-Identifier: Apache-2.0
// Dedicated AVX2+FMA translation unit for Windows x64 MSVC builds compiled with /arch:AVX2.
// GCC and Clang compile the identical kernels directly inside sinc_resampler.cpp via
// __attribute__((target("avx2,fma"))).

#if defined(_MSC_VER) && !defined(__clang__) && defined(_M_X64)
#define NSP_SINC_AVX2_TARGET
#include "sinc_resampler_avx2_impl.h"
#endif
