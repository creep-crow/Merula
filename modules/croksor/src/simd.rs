#[inline]
pub(crate) fn has_avx2_fma() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use std::sync::atomic::{AtomicU8, Ordering};
        // 0 = unknown, 1 = unavailable, 2 = available
        static CACHED: AtomicU8 = AtomicU8::new(0);
        match CACHED.load(Ordering::Relaxed) {
            1 => false,
            2 => true,
            _ => {
                let detected = std::arch::is_x86_feature_detected!("avx2")
                    && std::arch::is_x86_feature_detected!("fma");
                CACHED.store(if detected { 2 } else { 1 }, Ordering::Relaxed);
                detected
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}
