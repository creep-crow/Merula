//! AVX2 dispatch for statically selected kernels in the audio renderer.
//! Selection is made during preparation. There is no table of raw pointers.
#![deny(unsafe_op_in_unsafe_fn)]

#[derive(Clone, Copy)]
pub struct Dispatch {
    #[cfg(target_arch = "x86_64")]
    avx2: bool,
}

impl Default for Dispatch {
    fn default() -> Self {
        Self {
            #[cfg(target_arch = "x86_64")]
            avx2: !cfg!(feature = "force-portable") && std::arch::is_x86_feature_detected!("avx2"),
        }
    }
}

impl Dispatch {
    /// Explicit scalar/SSE2 fallback, independent of detected capabilities.
    pub const fn portable() -> Self {
        Self {
            #[cfg(target_arch = "x86_64")]
            avx2: false,
        }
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
    /// Invoke once. The closure is monomorphized on both paths.
    /// Use an inline kernel so the optimizer can see its inner loop.
    #[inline(always)]
    pub fn run(self, f: impl FnOnce()) {
        #[cfg(target_arch = "x86_64")]
        if self.wide() {
            // SAFETY: only Default can set this private field to true,
            // after checking both CPU and OS support via the standard library.
            unsafe { Self::avx2(f) };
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
        }
        for dispatch in [Dispatch::default(), Dispatch::portable()] {
            let mut calls = 0;
            dispatch.run(|| calls += 1);
            assert_eq!(calls, 1);
        }
    }
}
