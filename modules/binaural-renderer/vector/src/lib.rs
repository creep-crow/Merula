//! AVX2 dispatch for statically selected kernels in the audio renderer.
//! Selection is made during preparation. There is no table of raw pointers.
#![deny(unsafe_op_in_unsafe_fn)]

#[derive(Clone, Copy)]
pub struct Dispatch {
    #[cfg(target_arch = "x86_64")]
    avx2: bool,
    #[cfg(target_arch = "x86_64")]
    fma: bool,
}

impl Default for Dispatch {
    fn default() -> Self {
        Self {
            #[cfg(target_arch = "x86_64")]
            avx2: !cfg!(feature = "force-portable") && std::arch::is_x86_feature_detected!("avx2"),
            #[cfg(target_arch = "x86_64")]
            fma: !cfg!(feature = "force-portable")
                && std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma"),
        }
    }
}

impl Dispatch {
    /// Explicit scalar/SSE2 fallback, independent of detected capabilities.
    pub const fn portable() -> Self {
        Self {
            #[cfg(target_arch = "x86_64")]
            avx2: false,
            #[cfg(target_arch = "x86_64")]
            fma: false,
        }
    }
    /// Runtime-checked AVX2/FMA dispatch for callers that want to pin the
    /// vector path. Returning `None` keeps the constructor safe on portable
    /// hosts and when the `force-portable` feature is enabled.
    #[cfg(target_arch = "x86_64")]
    pub fn avx2_fma() -> Option<Self> {
        (!cfg!(feature = "force-portable")
            && std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma"))
        .then_some(Self {
            avx2: true,
            fma: true,
        })
    }
    #[cfg(not(target_arch = "x86_64"))]
    pub fn avx2_fma() -> Option<Self> {
        None
    }
    /// A positive result allows a kernel to arrange its work in
    /// wider batches. Enter the specialized path only through run.
    pub const fn wide(self) -> bool {
        #[cfg(target_arch = "x86_64")]
        {
            self.avx2
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            false
        }
    }
    /// True when the runtime can enter the AVX2/FMA specialization.
    #[cfg(target_arch = "x86_64")]
    pub const fn has_avx2_fma(self) -> bool {
        self.avx2 && self.fma
    }
    #[cfg(not(target_arch = "x86_64"))]
    pub const fn has_avx2_fma(self) -> bool {
        false
    }
    /// Invoke once. The closure is monomorphized on both paths.
    /// Use an inline kernel so the optimizer can see its inner loop.
    #[inline(always)]
    pub fn run(self, f: impl FnOnce()) {
        #[cfg(target_arch = "x86_64")]
        if self.wide() {
            // SAFETY: only Default can set this private field to true,
            // after checking both CPU and OS support via the standard library.
            if self.has_avx2_fma() {
                // SAFETY: `fma` is set only after the standard-library feature
                // probe, and the explicit constructor is opt-in for callers
                // that provide the same guarantee.
                unsafe { Self::avx2_fma_call(f) };
            } else {
                // SAFETY: `avx2` is set only after the standard-library probe.
                unsafe { Self::avx2(f) };
            }
            return;
        }
        f();
    }
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    #[inline(never)]
    fn avx2(f: impl FnOnce()) {
        f()
    }
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    #[inline(never)]
    fn avx2_fma_call(f: impl FnOnce()) {
        f()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_matches_the_runtime_and_never_repeats_a_kernel() {
        #[cfg(target_arch = "x86_64")]
        {
            assert!(!Dispatch::portable().wide());
            assert_eq!(
                Dispatch::default().wide(),
                !cfg!(feature = "force-portable") && std::arch::is_x86_feature_detected!("avx2")
            );
            assert_eq!(
                Dispatch::default().has_avx2_fma(),
                !cfg!(feature = "force-portable")
                    && std::arch::is_x86_feature_detected!("avx2")
                    && std::arch::is_x86_feature_detected!("fma")
            );
        }
        for dispatch in [Dispatch::default(), Dispatch::portable()] {
            let mut calls = 0;
            dispatch.run(|| calls += 1);
            assert_eq!(calls, 1);
        }
    }
}
