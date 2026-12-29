//! Zero-latency multi-stage non-uniform partitioned overlap-save (NUPOLS) multichannel FIR convolver.
//!
//! Architecture:
//! - Control thread reads and validates 48 kHz WAV impulse responses (16/24/32-bit PCM and
//!   32-bit IEEE float, up to 65,536 taps per channel), applies gain, checks finiteness and
//!   L1 norm bounds, and pre-computes partitioned FFT spectra with `rustfft`.
//! - Direct time-domain FIR head (`h[0..64]`) executes per sample so algorithmic latency is
//!   strictly 0 samples regardless of the caller's audio block size.
//! - Tail taps (`64..65536`) are partitioned across four geometric overlap-save FFT stages:
//!   - Stage 0 (`B = 64`):   up to  3 partitions covering `[64..256)`
//!   - Stage 1 (`B = 256`):  up to  3 partitions covering `[256..1024)`
//!   - Stage 2 (`B = 1024`): up to  3 partitions covering `[1024..4096)`
//!   - Stage 3 (`B = 4096`): up to 15 partitions covering `[4096..65536)`
//!     (yielding at most 24 total FFT partitions per path).
//! - Coarse-stage FDL multiply-accumulate work (`p = 1..num_parts`) is spread across the
//!   intervening 64-sample base ticks on the single audio thread, and stage/channel phases are
//!   staggered so no single 4,096-sample boundary causes a worst-case CPU spike.
//! - Audio thread performs zero heap allocations, zero deallocations, zero file I/O, and
//!   zero mutex waits during `process_sample`, `process_channel_block`, `process_stereo`, and `reset`.

use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicPtr, Ordering},
    },
};

pub const CONVOLUTION_SAMPLE_RATE: u32 = 48_000;
pub const MAX_CONVOLUTION_TAPS: usize = 65_536;
pub const MAX_CONVOLUTION_CHANNELS: usize = 32;
pub const MAX_CONVOLUTION_GAIN_DB: f64 = 24.0;
pub const MIN_CONVOLUTION_GAIN_DB: f64 = -24.0;
pub const MAX_CONVOLUTION_L1_NORM: f64 = 32.0;

/// Direct time-domain FIR head size and base NUPOLS tick size (`h[0..64]`).
pub const HEAD_SIZE: usize = 64;
/// Geometric NUPOLS stage partition sizes (`B`) and maximum partition counts.
pub const STAGE0_SIZE: usize = 64;
pub const STAGE1_SIZE: usize = 256;
pub const STAGE2_SIZE: usize = 1024;
pub const STAGE3_SIZE: usize = 4096;
pub const STAGE0_MAX_PARTS: usize = 3;
pub const STAGE1_MAX_PARTS: usize = 3;
pub const STAGE2_MAX_PARTS: usize = 3;
pub const STAGE3_MAX_PARTS: usize = 15;
#[cfg_attr(not(test), allow(dead_code))]
pub const MAX_TOTAL_FFT_PARTS: usize =
    STAGE0_MAX_PARTS + STAGE1_MAX_PARTS + STAGE2_MAX_PARTS + STAGE3_MAX_PARTS;

/// Base partition size `B_0 = 64` (base FFT size `N_0 = 128`, half-spectrum bins `65`).
pub const PART_SIZE: usize = HEAD_SIZE;
#[allow(dead_code)]
pub const FFT_SIZE: usize = PART_SIZE * 2;
#[allow(dead_code)]
pub const HALF_BINS: usize = PART_SIZE + 1;

#[inline]
fn dot_product_scalar(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    let len = a.len();
    let mut s0 = 0.0_f32;
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    let mut s3 = 0.0_f32;
    let mut i = 0usize;
    while i + 4 <= len {
        s0 += a[i] * b[i];
        s1 += a[i + 1] * b[i + 1];
        s2 += a[i + 2] * b[i + 2];
        s3 += a[i + 3] * b[i + 3];
        i += 4;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    while i < len {
        sum += a[i] * b[i];
        i += 1;
    }
    sum
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_product_avx2_fma(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;
    debug_assert_eq!(a.len(), b.len());
    let len = a.len();
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    let mut i = 0usize;
    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut acc2 = _mm256_setzero_ps();
    let mut acc3 = _mm256_setzero_ps();

    unsafe {
        while i + 32 <= len {
            acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)), acc0);
            acc1 = _mm256_fmadd_ps(
                _mm256_loadu_ps(pa.add(i + 8)),
                _mm256_loadu_ps(pb.add(i + 8)),
                acc1,
            );
            acc2 = _mm256_fmadd_ps(
                _mm256_loadu_ps(pa.add(i + 16)),
                _mm256_loadu_ps(pb.add(i + 16)),
                acc2,
            );
            acc3 = _mm256_fmadd_ps(
                _mm256_loadu_ps(pa.add(i + 24)),
                _mm256_loadu_ps(pb.add(i + 24)),
                acc3,
            );
            i += 32;
        }
        while i + 8 <= len {
            acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)), acc0);
            i += 8;
        }
    }

    let sum_v = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
    let hi = _mm256_extractf128_ps::<1>(sum_v);
    let lo = _mm256_castps256_ps128(sum_v);
    let mut v = _mm_add_ps(lo, hi);
    v = _mm_add_ps(v, _mm_movehl_ps(v, v));
    v = _mm_add_ss(v, _mm_shuffle_ps::<0x55>(v, v));
    let mut sum = _mm_cvtss_f32(v);

    while i < len {
        sum += a[i] * b[i];
        i += 1;
    }
    sum
}

#[inline]
fn dot_product(a: &[f32], b: &[f32], use_avx2: bool) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if use_avx2 {
        // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
        return unsafe { dot_product_avx2_fma(a, b) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = use_avx2;
    dot_product_scalar(a, b)
}

/// 32-byte-aligned split-planar spectrum for bins `0..B` (DC at bin 0 with `im[0] = 0`).
/// Nyquist bin `B` is purely real and stored separately per partition.
#[repr(C, align(32))]
#[derive(Clone, Copy)]
struct SplitSpectrum<const B: usize> {
    re: [f32; B],
    im: [f32; B],
}

impl<const B: usize> SplitSpectrum<B> {
    #[inline]
    fn clear(&mut self) {
        self.re.fill(0.0);
        self.im.fill(0.0);
    }
}

/// Allocates a zeroed `Box<SplitSpectrum<B>>` directly on the heap without placing a
/// `SplitSpectrum<B>` temporary on the stack.
fn boxed_zeroed_spectrum<const B: usize>() -> Box<SplitSpectrum<B>> {
    // SAFETY: `SplitSpectrum<B>` is `#[repr(C, align(32))]` containing only `[f32; B]` arrays,
    // for which all-zero bytes represent `0.0_f32`.
    unsafe { Box::<SplitSpectrum<B>>::new_zeroed().assume_init() }
}

/// Allocates a zeroed `Vec<SplitSpectrum<B>>` directly on the heap without placing a
/// `SplitSpectrum<B>` temporary on the stack.
fn vec_zeroed_spectra<const B: usize>(len: usize) -> Vec<SplitSpectrum<B>> {
    let mut v = Vec::<SplitSpectrum<B>>::with_capacity(len);
    if len > 0 {
        // SAFETY: `len` elements are allocated; `SplitSpectrum<B>` contains only `[f32; B]` arrays,
        // for which all-zero bytes represent `0.0_f32`.
        unsafe {
            std::ptr::write_bytes(v.as_mut_ptr(), 0, len);
            v.set_len(len);
        }
    }
    v
}

/// Allocates a zeroed `Box<[f32; B]>` on the heap without placing `[f32; B]` on the stack.
fn boxed_zeroed_array<const B: usize>() -> Box<[f32; B]> {
    vec![0.0_f32; B].into_boxed_slice().try_into().unwrap()
}

#[inline]
fn fdl_mac_one_scalar<const B: usize>(
    acc: &mut SplitSpectrum<B>,
    x: &SplitSpectrum<B>,
    h: &SplitSpectrum<B>,
) {
    for k in 0..B {
        let xr = x.re[k];
        let xi = x.im[k];
        let hr = h.re[k];
        let hi = h.im[k];
        acc.re[k] += xr * hr - xi * hi;
        acc.im[k] += xr * hi + xi * hr;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn fdl_mac_one_avx2_fma<const B: usize>(
    acc: &mut SplitSpectrum<B>,
    x: &SplitSpectrum<B>,
    h: &SplitSpectrum<B>,
) {
    use std::arch::x86_64::*;
    const {
        assert!(B >= 8 && B.is_multiple_of(8));
    }
    let mut k = 0usize;
    unsafe {
        let acc_re = acc.re.as_mut_ptr();
        let acc_im = acc.im.as_mut_ptr();
        let x_re = x.re.as_ptr();
        let x_im = x.im.as_ptr();
        let h_re = h.re.as_ptr();
        let h_im = h.im.as_ptr();
        while k < B {
            let xr = _mm256_load_ps(x_re.add(k));
            let xi = _mm256_load_ps(x_im.add(k));
            let hr = _mm256_load_ps(h_re.add(k));
            let hi = _mm256_load_ps(h_im.add(k));
            let mut ar = _mm256_load_ps(acc_re.add(k));
            let mut ai = _mm256_load_ps(acc_im.add(k));
            ar = _mm256_fmadd_ps(xr, hr, ar);
            ar = _mm256_fnmadd_ps(xi, hi, ar);
            ai = _mm256_fmadd_ps(xr, hi, ai);
            ai = _mm256_fmadd_ps(xi, hr, ai);
            _mm256_store_ps(acc_re.add(k), ar);
            _mm256_store_ps(acc_im.add(k), ai);
            k += 8;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn fdl_mac_stereo_one_avx2_fma<const B: usize>(
    acc_l: &mut SplitSpectrum<B>,
    acc_r: &mut SplitSpectrum<B>,
    x: &SplitSpectrum<B>,
    hl: &SplitSpectrum<B>,
    hr: &SplitSpectrum<B>,
) {
    use std::arch::x86_64::*;
    const {
        assert!(B >= 8 && B.is_multiple_of(8));
    }
    let mut k = 0usize;
    unsafe {
        let al_re = acc_l.re.as_mut_ptr();
        let al_im = acc_l.im.as_mut_ptr();
        let ar_re = acc_r.re.as_mut_ptr();
        let ar_im = acc_r.im.as_mut_ptr();
        let x_re = x.re.as_ptr();
        let x_im = x.im.as_ptr();
        let hl_re = hl.re.as_ptr();
        let hl_im = hl.im.as_ptr();
        let hr_re = hr.re.as_ptr();
        let hr_im = hr.im.as_ptr();
        while k < B {
            let xr = _mm256_load_ps(x_re.add(k));
            let xi = _mm256_load_ps(x_im.add(k));

            let hlr = _mm256_load_ps(hl_re.add(k));
            let hli = _mm256_load_ps(hl_im.add(k));
            let mut alr = _mm256_load_ps(al_re.add(k));
            let mut ali = _mm256_load_ps(al_im.add(k));
            alr = _mm256_fmadd_ps(xr, hlr, alr);
            alr = _mm256_fnmadd_ps(xi, hli, alr);
            ali = _mm256_fmadd_ps(xr, hli, ali);
            ali = _mm256_fmadd_ps(xi, hlr, ali);
            _mm256_store_ps(al_re.add(k), alr);
            _mm256_store_ps(al_im.add(k), ali);

            let hrr = _mm256_load_ps(hr_re.add(k));
            let hri = _mm256_load_ps(hr_im.add(k));
            let mut arr = _mm256_load_ps(ar_re.add(k));
            let mut ari = _mm256_load_ps(ar_im.add(k));
            arr = _mm256_fmadd_ps(xr, hrr, arr);
            arr = _mm256_fnmadd_ps(xi, hri, arr);
            ari = _mm256_fmadd_ps(xr, hri, ari);
            ari = _mm256_fmadd_ps(xi, hrr, ari);
            _mm256_store_ps(ar_re.add(k), arr);
            _mm256_store_ps(ar_im.add(k), ari);

            k += 8;
        }
    }
}

#[inline]
fn fdl_mac_one<const B: usize>(
    acc: &mut SplitSpectrum<B>,
    acc_nyq: &mut f32,
    x: &SplitSpectrum<B>,
    x_nyq: f32,
    h: &SplitSpectrum<B>,
    h_nyq: f32,
    use_avx2: bool,
) {
    *acc_nyq += x_nyq * h_nyq;
    #[cfg(target_arch = "x86_64")]
    if use_avx2 {
        // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
        unsafe {
            fdl_mac_one_avx2_fma(acc, x, h);
        }
        return;
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = use_avx2;
    fdl_mac_one_scalar(acc, x, h);
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn fdl_mac_stereo_one<const B: usize>(
    acc_l: &mut SplitSpectrum<B>,
    acc_nyq_l: &mut f32,
    acc_r: &mut SplitSpectrum<B>,
    acc_nyq_r: &mut f32,
    x: &SplitSpectrum<B>,
    x_nyq: f32,
    hl: &SplitSpectrum<B>,
    hl_nyq: f32,
    hr: &SplitSpectrum<B>,
    hr_nyq: f32,
    use_avx2: bool,
) {
    *acc_nyq_l += x_nyq * hl_nyq;
    *acc_nyq_r += x_nyq * hr_nyq;
    #[cfg(target_arch = "x86_64")]
    if use_avx2 {
        // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
        unsafe {
            fdl_mac_stereo_one_avx2_fma(acc_l, acc_r, x, hl, hr);
        }
        return;
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = use_avx2;
    fdl_mac_one_scalar(acc_l, x, hl);
    fdl_mac_one_scalar(acc_r, x, hr);
}

/// `2 * B`-point real FFT/IFFT implemented via `B`-point complex `rustfft` plans with
/// even-odd real-to-complex pack/unpack.
struct RealFft<const B: usize> {
    fft_half: std::sync::Arc<dyn Fft<f32>>,
    ifft_half: std::sync::Arc<dyn Fft<f32>>,
    twiddle_re: Box<[f32]>,
    twiddle_im: Box<[f32]>,
}

impl<const B: usize> RealFft<B> {
    fn new_with_planner(planner: &mut FftPlanner<f32>) -> (Self, usize) {
        const {
            assert!(B >= 8 && B.is_multiple_of(8));
        }
        let half = B / 2;
        let fft_size = B * 2;
        let fft_half = planner.plan_fft_forward(B);
        let ifft_half = planner.plan_fft_inverse(B);
        let scratch_len = fft_half
            .get_inplace_scratch_len()
            .max(ifft_half.get_inplace_scratch_len());
        let mut twiddle_re = vec![0.0_f32; half].into_boxed_slice();
        let mut twiddle_im = vec![0.0_f32; half].into_boxed_slice();
        for k in 0..half {
            let angle = (std::f64::consts::TAU * (k as f64)) / (fft_size as f64);
            twiddle_re[k] = angle.cos() as f32;
            twiddle_im[k] = angle.sin() as f32;
        }
        (
            Self {
                fft_half,
                ifft_half,
                twiddle_re,
                twiddle_im,
            },
            scratch_len,
        )
    }

    fn clone_plans(&self) -> Self {
        Self {
            fft_half: std::sync::Arc::clone(&self.fft_half),
            ifft_half: std::sync::Arc::clone(&self.ifft_half),
            twiddle_re: self.twiddle_re.clone(),
            twiddle_im: self.twiddle_im.clone(),
        }
    }

    /// Computes the `2 * B`-point real-to-complex forward FFT of `[prev | curr]` into
    /// `out_spec` (bins `0..B`) and returns the real Nyquist bin (`B`).
    #[inline]
    fn forward(
        &self,
        prev: &[f32; B],
        curr: &[f32; B],
        buf: &mut [Complex32],
        scratch: &mut [Complex32],
        out_spec: &mut SplitSpectrum<B>,
    ) -> f32 {
        let half = B / 2;
        let buf = &mut buf[..B];
        for m in 0..half {
            buf[m] = Complex32::new(prev[2 * m], prev[2 * m + 1]);
            buf[half + m] = Complex32::new(curr[2 * m], curr[2 * m + 1]);
        }
        self.fft_half.process_with_scratch(buf, scratch);

        let z0 = buf[0];
        out_spec.re[0] = z0.re + z0.im;
        out_spec.im[0] = 0.0;
        let nyquist = z0.re - z0.im;

        for k in 1..half {
            let mk = B - k;
            let a = buf[k];
            let b = buf[mk];
            let e_re = 0.5 * (a.re + b.re);
            let e_im = 0.5 * (a.im - b.im);
            let o_re = 0.5 * (a.im + b.im);
            let o_im = 0.5 * (b.re - a.re);
            let c = self.twiddle_re[k];
            let s = self.twiddle_im[k];
            let t_re = c * o_re + s * o_im;
            let t_im = c * o_im - s * o_re;
            out_spec.re[k] = e_re + t_re;
            out_spec.im[k] = e_im + t_im;
            out_spec.re[mk] = e_re - t_re;
            out_spec.im[mk] = t_im - e_im;
        }

        let z_mid = buf[half];
        out_spec.re[half] = z_mid.re;
        out_spec.im[half] = -z_mid.im;

        nyquist
    }

    /// Computes the `2 * B`-point complex-to-real inverse FFT of `(spec, nyquist)` and writes
    /// the scaled second half `[B..2*B]` into `out_tail`.
    #[inline]
    fn inverse_second_half(
        &self,
        spec: &SplitSpectrum<B>,
        nyquist: f32,
        buf: &mut [Complex32],
        scratch: &mut [Complex32],
        out_tail: &mut [f32; B],
    ) {
        let half = B / 2;
        let buf = &mut buf[..B];
        let dc = spec.re[0];
        buf[0] = Complex32::new(dc + nyquist, dc - nyquist);

        for k in 1..half {
            let mk = B - k;
            let y1_re = spec.re[k];
            let y1_im = spec.im[k];
            let y2_re = spec.re[mk];
            let y2_im = spec.im[mk];
            let e_re = y1_re + y2_re;
            let e_im = y1_im - y2_im;
            let d_re = y1_re - y2_re;
            let d_im = y1_im + y2_im;
            let c = self.twiddle_re[k];
            let s = self.twiddle_im[k];
            let o_re = c * d_re - s * d_im;
            let o_im = c * d_im + s * d_re;
            buf[k] = Complex32::new(e_re - o_im, e_im + o_re);
            buf[mk] = Complex32::new(e_re + o_im, o_re - e_im);
        }

        buf[half] = Complex32::new(2.0 * spec.re[half], -2.0 * spec.im[half]);
        self.ifft_half.process_with_scratch(buf, scratch);

        let inv_n = 1.0_f32 / ((B * 2) as f32);
        for m in 0..half {
            let z = buf[half + m];
            out_tail[2 * m] = z.re * inv_n;
            out_tail[2 * m + 1] = z.im * inv_n;
        }
    }
}

/// Shared real-FFT plans for all four geometric NUPOLS stages (`64, 256, 1024, 4096`).
struct NupolsPlans {
    s64: RealFft<STAGE0_SIZE>,
    s256: RealFft<STAGE1_SIZE>,
    s1024: RealFft<STAGE2_SIZE>,
    s4096: RealFft<STAGE3_SIZE>,
}

impl NupolsPlans {
    fn new() -> (Self, usize) {
        let mut planner = FftPlanner::<f32>::new();
        let (s64, sc64) = RealFft::<STAGE0_SIZE>::new_with_planner(&mut planner);
        let (s256, sc256) = RealFft::<STAGE1_SIZE>::new_with_planner(&mut planner);
        let (s1024, sc1024) = RealFft::<STAGE2_SIZE>::new_with_planner(&mut planner);
        let (s4096, sc4096) = RealFft::<STAGE3_SIZE>::new_with_planner(&mut planner);
        let scratch_len = sc64.max(sc256).max(sc1024).max(sc4096);
        (
            Self {
                s64,
                s256,
                s1024,
                s4096,
            },
            scratch_len,
        )
    }

    fn clone_plans(&self) -> Self {
        Self {
            s64: self.s64.clone_plans(),
            s256: self.s256.clone_plans(),
            s1024: self.s1024.clone_plans(),
            s4096: self.s4096.clone_plans(),
        }
    }
}

/// Actionable FFI error codes for convolution loading & validation.
pub const ERR_INVALID_ARG: i32 = -22;
pub const ERR_FILE_IO: i32 = -101;
pub const ERR_INVALID_WAV: i32 = -102;
pub const ERR_UNSUPPORTED_SAMPLE_RATE: i32 = -103;
pub const ERR_UNSUPPORTED_FORMAT: i32 = -104;
pub const ERR_CHANNEL_MISMATCH: i32 = -105;
pub const ERR_INVALID_TAP_COUNT: i32 = -106;
pub const ERR_NON_FINITE_SAMPLE: i32 = -107;
pub const ERR_EXCESSIVE_GAIN: i32 = -108;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvolutionError {
    pub code: i32,
    pub message: String,
}

impl ConvolutionError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ConvolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

/// Decoded WAV impulse response buffer (planar: `channels[ch][tap]`).
#[derive(Debug, Clone)]
pub struct WavImpulse {
    #[cfg_attr(not(test), allow(dead_code))]
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub taps: usize,
}

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleFormat {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

/// Parses and validates a 48 kHz WAV impulse response from raw bytes on the control thread.
pub fn parse_wav_bytes(bytes: &[u8]) -> Result<WavImpulse, ConvolutionError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(ConvolutionError::new(
            ERR_INVALID_WAV,
            "Invalid WAV header: expected RIFF/WAVE",
        ));
    }

    let mut fmt_channels: Option<usize> = None;
    let mut fmt_sample_rate: Option<u32> = None;
    let mut fmt_sample_format: Option<SampleFormat> = None;
    let mut fmt_block_align: Option<usize> = None;
    let mut data_slice: Option<&[u8]> = None;

    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.saturating_add(chunk_size);
        if payload_end > bytes.len() {
            return Err(ConvolutionError::new(
                ERR_INVALID_WAV,
                "Truncated WAV chunk payload",
            ));
        }
        let payload = &bytes[payload_start..payload_end];

        if chunk_id == b"fmt " {
            if payload.len() < 16 {
                return Err(ConvolutionError::new(
                    ERR_INVALID_WAV,
                    "WAV fmt chunk too short",
                ));
            }
            let format_tag = u16::from_le_bytes(payload[0..2].try_into().unwrap());
            let channels = u16::from_le_bytes(payload[2..4].try_into().unwrap()) as usize;
            let sample_rate = u32::from_le_bytes(payload[4..8].try_into().unwrap());
            let block_align = u16::from_le_bytes(payload[12..14].try_into().unwrap()) as usize;
            let bits_per_sample = u16::from_le_bytes(payload[14..16].try_into().unwrap());

            if channels == 0 || channels > MAX_CONVOLUTION_CHANNELS {
                return Err(ConvolutionError::new(
                    ERR_CHANNEL_MISMATCH,
                    format!("Unsupported WAV channel count: {channels}"),
                ));
            }
            if sample_rate != CONVOLUTION_SAMPLE_RATE {
                return Err(ConvolutionError::new(
                    ERR_UNSUPPORTED_SAMPLE_RATE,
                    format!(
                        "Unsupported WAV sample rate {sample_rate} Hz (expected {CONVOLUTION_SAMPLE_RATE} Hz)"
                    ),
                ));
            }

            let effective_tag = if format_tag == WAVE_FORMAT_EXTENSIBLE {
                if payload.len() < 40 {
                    return Err(ConvolutionError::new(
                        ERR_INVALID_WAV,
                        "WAVEFORMATEXTENSIBLE fmt chunk too short",
                    ));
                }
                let subformat: [u8; 16] = payload[24..40].try_into().unwrap();
                if subformat == KSDATAFORMAT_SUBTYPE_PCM {
                    WAVE_FORMAT_PCM
                } else if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    WAVE_FORMAT_IEEE_FLOAT
                } else {
                    return Err(ConvolutionError::new(
                        ERR_UNSUPPORTED_FORMAT,
                        "Unsupported WAVEFORMATEXTENSIBLE subformat",
                    ));
                }
            } else {
                format_tag
            };

            let sample_format = match (effective_tag, bits_per_sample) {
                (WAVE_FORMAT_PCM, 16) => SampleFormat::Pcm16,
                (WAVE_FORMAT_PCM, 24) => SampleFormat::Pcm24,
                (WAVE_FORMAT_PCM, 32) => SampleFormat::Pcm32,
                (WAVE_FORMAT_IEEE_FLOAT, 32) => SampleFormat::Float32,
                _ => {
                    return Err(ConvolutionError::new(
                        ERR_UNSUPPORTED_FORMAT,
                        format!(
                            "Unsupported WAV format tag {effective_tag} with {bits_per_sample}-bit samples (supported: 16/24/32-bit PCM, 32-bit IEEE float)"
                        ),
                    ));
                }
            };

            let bytes_per_sample = (bits_per_sample as usize) / 8;
            if block_align != channels * bytes_per_sample {
                return Err(ConvolutionError::new(
                    ERR_INVALID_WAV,
                    "WAV block_align does not match channels * bytes_per_sample",
                ));
            }

            fmt_channels = Some(channels);
            fmt_sample_rate = Some(sample_rate);
            fmt_sample_format = Some(sample_format);
            fmt_block_align = Some(block_align);
        } else if chunk_id == b"data" {
            data_slice = Some(payload);
        }

        // RIFF chunks are word-aligned (padded to even byte count).
        pos = payload_end + (chunk_size & 1);
    }

    let channels = fmt_channels.ok_or_else(|| {
        ConvolutionError::new(ERR_INVALID_WAV, "WAV file is missing required fmt chunk")
    })?;
    let sample_rate = fmt_sample_rate.unwrap();
    let sample_format = fmt_sample_format.unwrap();
    let block_align = fmt_block_align.unwrap();
    let data = data_slice.ok_or_else(|| {
        ConvolutionError::new(ERR_INVALID_WAV, "WAV file is missing required data chunk")
    })?;

    if data.is_empty() || !data.len().is_multiple_of(block_align) {
        return Err(ConvolutionError::new(
            ERR_INVALID_WAV,
            "WAV data chunk size is empty or not a multiple of frame size",
        ));
    }

    let taps = data.len() / block_align;
    if taps == 0 || taps > MAX_CONVOLUTION_TAPS {
        return Err(ConvolutionError::new(
            ERR_INVALID_TAP_COUNT,
            format!("WAV impulse length {taps} taps is out of range (1..={MAX_CONVOLUTION_TAPS})"),
        ));
    }

    let mut planar = vec![Vec::with_capacity(taps); channels];
    let bytes_per_sample = block_align / channels;

    for frame in data.chunks_exact(block_align) {
        for (ch, dst) in planar.iter_mut().enumerate() {
            let off = ch * bytes_per_sample;
            let sample = match sample_format {
                SampleFormat::Pcm16 => {
                    let v = i16::from_le_bytes([frame[off], frame[off + 1]]);
                    v as f32 / 32768.0
                }
                SampleFormat::Pcm24 => {
                    let b0 = frame[off] as u32;
                    let b1 = (frame[off + 1] as u32) << 8;
                    let b2 = (frame[off + 2] as u32) << 16;
                    let raw = b0 | b1 | b2;
                    let signed = if (raw & 0x0080_0000) != 0 {
                        (raw | 0xFF00_0000) as i32
                    } else {
                        raw as i32
                    };
                    signed as f32 / 8_388_608.0
                }
                SampleFormat::Pcm32 => {
                    let v = i32::from_le_bytes([
                        frame[off],
                        frame[off + 1],
                        frame[off + 2],
                        frame[off + 3],
                    ]);
                    (v as f64 / 2_147_483_648.0) as f32
                }
                SampleFormat::Float32 => {
                    f32::from_le_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]])
                }
            };
            if !sample.is_finite() {
                return Err(ConvolutionError::new(
                    ERR_NON_FINITE_SAMPLE,
                    format!("Non-finite sample detected in WAV channel {ch}"),
                ));
            }
            dst.push(sample);
        }
    }

    Ok(WavImpulse {
        sample_rate,
        channels: planar,
        taps,
    })
}

/// Reads and validates a 48 kHz WAV impulse response from disk on the control thread.
pub fn load_wav_file(path: &Path) -> Result<WavImpulse, ConvolutionError> {
    let bytes = std::fs::File::open(path)
        .and_then(nsp_binaural::profile_file::read_bounded)
        .map_err(|e| {
            ConvolutionError::new(
                ERR_FILE_IO,
                format!("Failed to read WAV file '{}': {e}", path.display()),
            )
        })?;
    parse_wav_bytes(&bytes)
}

fn validate_gain_db(gain_db: f64) -> Result<f64, ConvolutionError> {
    if !gain_db.is_finite()
        || !(MIN_CONVOLUTION_GAIN_DB..=MAX_CONVOLUTION_GAIN_DB).contains(&gain_db)
    {
        return Err(ConvolutionError::new(
            ERR_INVALID_ARG,
            format!(
                "Convolution gain {gain_db} dB out of range ({MIN_CONVOLUTION_GAIN_DB}..={MAX_CONVOLUTION_GAIN_DB})"
            ),
        ));
    }
    Ok(10.0_f64.powf(gain_db / 20.0))
}

fn validate_impulse(ir: &[f32], gain_linear: f64) -> Result<(), ConvolutionError> {
    if ir.is_empty() || ir.len() > MAX_CONVOLUTION_TAPS {
        return Err(ConvolutionError::new(
            ERR_INVALID_TAP_COUNT,
            format!(
                "Impulse length {} taps out of range (1..={MAX_CONVOLUTION_TAPS})",
                ir.len()
            ),
        ));
    }
    let mut l1 = 0.0_f64;
    for &s in ir {
        if !s.is_finite() {
            return Err(ConvolutionError::new(
                ERR_NON_FINITE_SAMPLE,
                "Non-finite impulse response sample",
            ));
        }
        l1 += (s as f64 * gain_linear).abs();
    }
    if !l1.is_finite() || l1 > MAX_CONVOLUTION_L1_NORM {
        return Err(ConvolutionError::new(
            ERR_EXCESSIVE_GAIN,
            format!(
                "Impulse response L1 gain norm {l1:.3} exceeds safety bound {MAX_CONVOLUTION_L1_NORM}"
            ),
        ));
    }
    Ok(())
}

fn build_head_taps(ir: &[f32], gain_linear: f64) -> ([f32; HEAD_SIZE], usize) {
    let head_len = ir.len().min(HEAD_SIZE);
    let mut head_taps_rev = [0.0_f32; HEAD_SIZE];
    for (k, &src) in ir[..head_len].iter().enumerate() {
        head_taps_rev[head_len - 1 - k] = (src as f64 * gain_linear) as f32;
    }
    (head_taps_rev, head_len)
}

fn build_stage_partitions<const B: usize>(
    ir: &[f32],
    gain_linear: f64,
    max_parts: usize,
    real_fft: &RealFft<B>,
    fft_buf: &mut [Complex32],
    scratch: &mut [Complex32],
) -> (Vec<SplitSpectrum<B>>, Vec<f32>) {
    let taps = ir.len();
    if taps <= B {
        return (Vec::new(), Vec::new());
    }
    let stage_taps = (taps - B).min(max_parts * B);
    let num_parts = stage_taps.div_ceil(B);
    let mut part_spectra = vec_zeroed_spectra::<B>(num_parts);
    let mut part_nyq = vec![0.0_f32; num_parts];
    let zeros = boxed_zeroed_array::<B>();
    let mut part_time = boxed_zeroed_array::<B>();

    for p in 0..num_parts {
        part_time.fill(0.0);
        let start = (p + 1) * B;
        let end = (start + B).min(taps);
        for (i, &src) in ir[start..end].iter().enumerate() {
            part_time[i] = (src as f64 * gain_linear) as f32;
        }
        part_nyq[p] = real_fft.forward(&part_time, &zeros, fft_buf, scratch, &mut part_spectra[p]);
    }
    (part_spectra, part_nyq)
}

/// Generic single-channel NUPOLS overlap-save stage of partition size `B` (`64`, `256`, `1024`,
/// or `4096`) driven by 64-sample base ticks with single-thread background FDL MAC spreading.
struct SisoStage<const B: usize> {
    num_parts: usize,
    part_spectra: Vec<SplitSpectrum<B>>,
    part_nyq: Vec<f32>,
    fdl: Vec<SplitSpectrum<B>>,
    fdl_nyq: Vec<f32>,
    fdl_pos: usize,
    prev_block: Box<[f32; B]>,
    curr_block: Box<[f32; B]>,
    out: Box<[f32; B]>,
    accum: Box<SplitSpectrum<B>>,
    accum_nyq: f32,
    bg_part: usize,
    initial_tick: usize,
    tick_pos: usize,
}

impl<const B: usize> SisoStage<B> {
    const TICKS_PER_BLOCK: usize = B / HEAD_SIZE;

    fn from_impulse(
        ir: &[f32],
        gain_linear: f64,
        max_parts: usize,
        initial_tick: usize,
        real_fft: &RealFft<B>,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
    ) -> Option<Box<Self>> {
        let (part_spectra, part_nyq) =
            build_stage_partitions(ir, gain_linear, max_parts, real_fft, fft_buf, scratch);
        let num_parts = part_spectra.len();
        if num_parts == 0 {
            return None;
        }
        let staggered_tick = initial_tick % Self::TICKS_PER_BLOCK;
        Some(Box::new(Self {
            num_parts,
            part_spectra,
            part_nyq,
            fdl: vec_zeroed_spectra::<B>(num_parts),
            fdl_nyq: vec![0.0; num_parts],
            fdl_pos: 0,
            prev_block: boxed_zeroed_array::<B>(),
            curr_block: boxed_zeroed_array::<B>(),
            out: boxed_zeroed_array::<B>(),
            accum: boxed_zeroed_spectrum::<B>(),
            accum_nyq: 0.0,
            bg_part: 1,
            initial_tick: staggered_tick,
            tick_pos: staggered_tick,
        }))
    }

    #[allow(dead_code)]
    fn clone_fresh(&self) -> Box<Self> {
        Box::new(Self {
            num_parts: self.num_parts,
            part_spectra: self.part_spectra.clone(),
            part_nyq: self.part_nyq.clone(),
            fdl: vec_zeroed_spectra::<B>(self.num_parts),
            fdl_nyq: vec![0.0; self.num_parts],
            fdl_pos: 0,
            prev_block: boxed_zeroed_array::<B>(),
            curr_block: boxed_zeroed_array::<B>(),
            out: boxed_zeroed_array::<B>(),
            accum: boxed_zeroed_spectrum::<B>(),
            accum_nyq: 0.0,
            bg_part: 1,
            initial_tick: self.initial_tick,
            tick_pos: self.initial_tick,
        })
    }

    #[inline]
    fn reset(&mut self) {
        for s in &mut self.fdl {
            s.clear();
        }
        self.fdl_nyq.fill(0.0);
        self.fdl_pos = 0;
        self.prev_block.fill(0.0);
        self.curr_block.fill(0.0);
        self.out.fill(0.0);
        self.accum.clear();
        self.accum_nyq = 0.0;
        self.bg_part = 1;
        self.tick_pos = self.initial_tick;
    }

    #[inline]
    fn advance_tick(
        &mut self,
        base_block: &[f32; HEAD_SIZE],
        real_fft: &RealFft<B>,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) -> &[f32] {
        let write_off = self.tick_pos * HEAD_SIZE;
        self.curr_block[write_off..write_off + HEAD_SIZE].copy_from_slice(base_block);
        self.tick_pos += 1;

        if self.tick_pos < Self::TICKS_PER_BLOCK {
            if self.bg_part < self.num_parts {
                let p = self.bg_part;
                let slot = (self.fdl_pos + self.num_parts - p) % self.num_parts;
                fdl_mac_one(
                    &mut self.accum,
                    &mut self.accum_nyq,
                    &self.fdl[slot],
                    self.fdl_nyq[slot],
                    &self.part_spectra[p],
                    self.part_nyq[p],
                    use_avx2,
                );
                self.bg_part += 1;
            }
        } else {
            self.tick_pos = 0;
            while self.bg_part < self.num_parts {
                let p = self.bg_part;
                let slot = (self.fdl_pos + self.num_parts - p) % self.num_parts;
                fdl_mac_one(
                    &mut self.accum,
                    &mut self.accum_nyq,
                    &self.fdl[slot],
                    self.fdl_nyq[slot],
                    &self.part_spectra[p],
                    self.part_nyq[p],
                    use_avx2,
                );
                self.bg_part += 1;
            }

            let cur_slot = self.fdl_pos;
            self.fdl_nyq[cur_slot] = real_fft.forward(
                &self.prev_block,
                &self.curr_block,
                fft_buf,
                scratch,
                &mut self.fdl[cur_slot],
            );
            self.prev_block.copy_from_slice(&*self.curr_block);

            fdl_mac_one(
                &mut self.accum,
                &mut self.accum_nyq,
                &self.fdl[cur_slot],
                self.fdl_nyq[cur_slot],
                &self.part_spectra[0],
                self.part_nyq[0],
                use_avx2,
            );

            self.fdl_pos += 1;
            if self.fdl_pos == self.num_parts {
                self.fdl_pos = 0;
            }

            real_fft.inverse_second_half(
                &self.accum,
                self.accum_nyq,
                fft_buf,
                scratch,
                &mut self.out,
            );
            self.accum.clear();
            self.accum_nyq = 0.0;
            self.bg_part = 1;
        }

        let read_off = self.tick_pos * HEAD_SIZE;
        &self.out[read_off..read_off + HEAD_SIZE]
    }

    #[cfg(test)]
    fn fdl_bytes(&self) -> usize {
        self.fdl.len() * std::mem::size_of::<SplitSpectrum<B>>()
            + self.fdl_nyq.len() * std::mem::size_of::<f32>()
    }
}

/// Generic 2x2 MIMO NUPOLS overlap-save stage of partition size `B` (`64`, `256`, `1024`,
/// or `4096`) sharing two input FDLs (`L` and `R`) across `[LL, LR, RL, RR]` with
/// single-thread background FDL MAC spreading.
struct MimoStage<const B: usize> {
    num_parts: usize,
    part_spectra: [Vec<SplitSpectrum<B>>; 4],
    part_nyq: [Vec<f32>; 4],
    fdl_l: Vec<SplitSpectrum<B>>,
    fdl_nyq_l: Vec<f32>,
    fdl_r: Vec<SplitSpectrum<B>>,
    fdl_nyq_r: Vec<f32>,
    fdl_pos: usize,
    prev_l: Box<[f32; B]>,
    curr_l: Box<[f32; B]>,
    prev_r: Box<[f32; B]>,
    curr_r: Box<[f32; B]>,
    out_l: Box<[f32; B]>,
    out_r: Box<[f32; B]>,
    accum_l: Box<SplitSpectrum<B>>,
    accum_nyq_l: f32,
    accum_r: Box<SplitSpectrum<B>>,
    accum_nyq_r: f32,
    bg_part: usize,
    initial_tick: usize,
    tick_pos: usize,
}

impl<const B: usize> MimoStage<B> {
    const TICKS_PER_BLOCK: usize = B / HEAD_SIZE;

    fn from_impulses(
        impulses: [&[f32]; 4],
        gain_linear: f64,
        max_parts: usize,
        initial_tick: usize,
        real_fft: &RealFft<B>,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
    ) -> Option<Box<Self>> {
        let mut part_spectra: [Vec<SplitSpectrum<B>>; 4] = std::array::from_fn(|_| Vec::new());
        let mut part_nyq: [Vec<f32>; 4] = std::array::from_fn(|_| Vec::new());
        let mut num_parts = 0usize;

        for (idx, ir) in impulses.into_iter().enumerate() {
            let (ps, pn) =
                build_stage_partitions(ir, gain_linear, max_parts, real_fft, fft_buf, scratch);
            num_parts = num_parts.max(ps.len());
            part_spectra[idx] = ps;
            part_nyq[idx] = pn;
        }
        if num_parts == 0 {
            return None;
        }
        let staggered_tick = initial_tick % Self::TICKS_PER_BLOCK;
        Some(Box::new(Self {
            num_parts,
            part_spectra,
            part_nyq,
            fdl_l: vec_zeroed_spectra::<B>(num_parts),
            fdl_nyq_l: vec![0.0; num_parts],
            fdl_r: vec_zeroed_spectra::<B>(num_parts),
            fdl_nyq_r: vec![0.0; num_parts],
            fdl_pos: 0,
            prev_l: boxed_zeroed_array::<B>(),
            curr_l: boxed_zeroed_array::<B>(),
            prev_r: boxed_zeroed_array::<B>(),
            curr_r: boxed_zeroed_array::<B>(),
            out_l: boxed_zeroed_array::<B>(),
            out_r: boxed_zeroed_array::<B>(),
            accum_l: boxed_zeroed_spectrum::<B>(),
            accum_nyq_l: 0.0,
            accum_r: boxed_zeroed_spectrum::<B>(),
            accum_nyq_r: 0.0,
            bg_part: 1,
            initial_tick: staggered_tick,
            tick_pos: staggered_tick,
        }))
    }

    #[inline]
    fn reset(&mut self) {
        for s in &mut self.fdl_l {
            s.clear();
        }
        self.fdl_nyq_l.fill(0.0);
        for s in &mut self.fdl_r {
            s.clear();
        }
        self.fdl_nyq_r.fill(0.0);
        self.fdl_pos = 0;
        self.prev_l.fill(0.0);
        self.curr_l.fill(0.0);
        self.prev_r.fill(0.0);
        self.curr_r.fill(0.0);
        self.out_l.fill(0.0);
        self.out_r.fill(0.0);
        self.accum_l.clear();
        self.accum_nyq_l = 0.0;
        self.accum_r.clear();
        self.accum_nyq_r = 0.0;
        self.bg_part = 1;
        self.tick_pos = self.initial_tick;
    }

    #[inline]
    fn accumulate_part(&mut self, p: usize, slot: usize, use_avx2: bool) {
        let has_ll = p < self.part_spectra[0].len();
        let has_lr = p < self.part_spectra[1].len();
        if has_ll && has_lr {
            fdl_mac_stereo_one(
                &mut self.accum_l,
                &mut self.accum_nyq_l,
                &mut self.accum_r,
                &mut self.accum_nyq_r,
                &self.fdl_l[slot],
                self.fdl_nyq_l[slot],
                &self.part_spectra[0][p],
                self.part_nyq[0][p],
                &self.part_spectra[1][p],
                self.part_nyq[1][p],
                use_avx2,
            );
        } else if has_ll {
            fdl_mac_one(
                &mut self.accum_l,
                &mut self.accum_nyq_l,
                &self.fdl_l[slot],
                self.fdl_nyq_l[slot],
                &self.part_spectra[0][p],
                self.part_nyq[0][p],
                use_avx2,
            );
        } else if has_lr {
            fdl_mac_one(
                &mut self.accum_r,
                &mut self.accum_nyq_r,
                &self.fdl_l[slot],
                self.fdl_nyq_l[slot],
                &self.part_spectra[1][p],
                self.part_nyq[1][p],
                use_avx2,
            );
        }

        let has_rl = p < self.part_spectra[2].len();
        let has_rr = p < self.part_spectra[3].len();
        if has_rl && has_rr {
            fdl_mac_stereo_one(
                &mut self.accum_l,
                &mut self.accum_nyq_l,
                &mut self.accum_r,
                &mut self.accum_nyq_r,
                &self.fdl_r[slot],
                self.fdl_nyq_r[slot],
                &self.part_spectra[2][p],
                self.part_nyq[2][p],
                &self.part_spectra[3][p],
                self.part_nyq[3][p],
                use_avx2,
            );
        } else if has_rl {
            fdl_mac_one(
                &mut self.accum_l,
                &mut self.accum_nyq_l,
                &self.fdl_r[slot],
                self.fdl_nyq_r[slot],
                &self.part_spectra[2][p],
                self.part_nyq[2][p],
                use_avx2,
            );
        } else if has_rr {
            fdl_mac_one(
                &mut self.accum_r,
                &mut self.accum_nyq_r,
                &self.fdl_r[slot],
                self.fdl_nyq_r[slot],
                &self.part_spectra[3][p],
                self.part_nyq[3][p],
                use_avx2,
            );
        }
    }

    #[inline]
    fn advance_tick(
        &mut self,
        base_l: &[f32; HEAD_SIZE],
        base_r: &[f32; HEAD_SIZE],
        real_fft: &RealFft<B>,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) -> (&[f32], &[f32], u64) {
        let write_off = self.tick_pos * HEAD_SIZE;
        self.curr_l[write_off..write_off + HEAD_SIZE].copy_from_slice(base_l);
        self.curr_r[write_off..write_off + HEAD_SIZE].copy_from_slice(base_r);
        self.tick_pos += 1;

        let mut ffts_run = 0u64;
        if self.tick_pos < Self::TICKS_PER_BLOCK {
            if self.bg_part < self.num_parts {
                let p = self.bg_part;
                let slot = (self.fdl_pos + self.num_parts - p) % self.num_parts;
                self.accumulate_part(p, slot, use_avx2);
                self.bg_part += 1;
            }
        } else {
            self.tick_pos = 0;
            while self.bg_part < self.num_parts {
                let p = self.bg_part;
                let slot = (self.fdl_pos + self.num_parts - p) % self.num_parts;
                self.accumulate_part(p, slot, use_avx2);
                self.bg_part += 1;
            }

            let cur_slot = self.fdl_pos;
            self.fdl_nyq_l[cur_slot] = real_fft.forward(
                &self.prev_l,
                &self.curr_l,
                fft_buf,
                scratch,
                &mut self.fdl_l[cur_slot],
            );
            self.prev_l.copy_from_slice(&*self.curr_l);

            self.fdl_nyq_r[cur_slot] = real_fft.forward(
                &self.prev_r,
                &self.curr_r,
                fft_buf,
                scratch,
                &mut self.fdl_r[cur_slot],
            );
            self.prev_r.copy_from_slice(&*self.curr_r);

            self.accumulate_part(0, cur_slot, use_avx2);

            self.fdl_pos += 1;
            if self.fdl_pos == self.num_parts {
                self.fdl_pos = 0;
            }

            real_fft.inverse_second_half(
                &self.accum_l,
                self.accum_nyq_l,
                fft_buf,
                scratch,
                &mut self.out_l,
            );
            real_fft.inverse_second_half(
                &self.accum_r,
                self.accum_nyq_r,
                fft_buf,
                scratch,
                &mut self.out_r,
            );

            self.accum_l.clear();
            self.accum_nyq_l = 0.0;
            self.accum_r.clear();
            self.accum_nyq_r = 0.0;
            self.bg_part = 1;
            ffts_run = 4;
        }

        let read_off = self.tick_pos * HEAD_SIZE;
        (
            &self.out_l[read_off..read_off + HEAD_SIZE],
            &self.out_r[read_off..read_off + HEAD_SIZE],
            ffts_run,
        )
    }

    #[cfg(test)]
    fn fdl_slot_count(&self) -> usize {
        debug_assert_eq!(self.fdl_l.len(), self.fdl_nyq_l.len());
        debug_assert_eq!(self.fdl_r.len(), self.fdl_nyq_r.len());
        self.fdl_l.len() + self.fdl_r.len()
    }

    #[cfg(test)]
    fn fdl_bytes(&self) -> usize {
        (self.fdl_l.len() + self.fdl_r.len()) * std::mem::size_of::<SplitSpectrum<B>>()
            + (self.fdl_nyq_l.len() + self.fdl_nyq_r.len()) * std::mem::size_of::<f32>()
    }
}

/// Per-channel zero-latency multi-stage NUPOLS convolver state.
struct ChannelConvolver {
    active: bool,
    taps: usize,
    /// Reversed direct time-domain head taps `h[head_len - 1 - i]` for `i in 0..head_len`.
    head_taps_rev: [f32; HEAD_SIZE],
    head_len: usize,
    /// Mirrored circular time-domain input history (`HEAD_SIZE * 2`) so the `head_len`
    /// newest samples always form one contiguous ascending slice.
    head_ring: [f32; HEAD_SIZE * 2],
    head_pos: usize,
    /// True if any FFT tail stage is active (`taps > HEAD_SIZE`).
    has_tail: bool,
    stage64: Option<Box<SisoStage<STAGE0_SIZE>>>,
    stage256: Option<Box<SisoStage<STAGE1_SIZE>>>,
    stage1024: Option<Box<SisoStage<STAGE2_SIZE>>>,
    stage4096: Option<Box<SisoStage<STAGE3_SIZE>>>,
    /// Current 64-sample base block collected before advancing NUPOLS stages.
    curr_base_block: [f32; HEAD_SIZE],
    /// Staggered initial base block phase `(ch * HEAD_SIZE) / num_channels` restored on `reset`.
    initial_block_pos: usize,
    block_pos: usize,
    /// Pre-summed tail contribution from all active NUPOLS stages for the current 64-sample block.
    tail_out: [f32; HEAD_SIZE],
}

impl ChannelConvolver {
    fn bypass() -> Self {
        Self {
            active: false,
            taps: 0,
            head_taps_rev: [0.0; HEAD_SIZE],
            head_len: 0,
            head_ring: [0.0; HEAD_SIZE * 2],
            head_pos: 0,
            has_tail: false,
            stage64: None,
            stage256: None,
            stage1024: None,
            stage4096: None,
            curr_base_block: [0.0; HEAD_SIZE],
            initial_block_pos: 0,
            block_pos: 0,
            tail_out: [0.0; HEAD_SIZE],
        }
    }

    fn from_impulse(
        ir: &[f32],
        gain_linear: f64,
        ch_idx: usize,
        num_channels: usize,
        plans: &NupolsPlans,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
    ) -> Result<Self, ConvolutionError> {
        validate_impulse(ir, gain_linear)?;

        let (head_taps_rev, head_len) = build_head_taps(ir, gain_linear);
        let stage64 = SisoStage::<STAGE0_SIZE>::from_impulse(
            ir,
            gain_linear,
            STAGE0_MAX_PARTS,
            0,
            &plans.s64,
            fft_buf,
            scratch,
        );
        let init_tick_256 = (ch_idx * 4 / num_channels + 1) % 4;
        let stage256 = SisoStage::<STAGE1_SIZE>::from_impulse(
            ir,
            gain_linear,
            STAGE1_MAX_PARTS,
            init_tick_256,
            &plans.s256,
            fft_buf,
            scratch,
        );
        let init_tick_1024 = (ch_idx * 16 / num_channels + 2) % 16;
        let stage1024 = SisoStage::<STAGE2_SIZE>::from_impulse(
            ir,
            gain_linear,
            STAGE2_MAX_PARTS,
            init_tick_1024,
            &plans.s1024,
            fft_buf,
            scratch,
        );
        let init_tick_4096 = (ch_idx * 64 / num_channels) % 64;
        let stage4096 = SisoStage::<STAGE3_SIZE>::from_impulse(
            ir,
            gain_linear,
            STAGE3_MAX_PARTS,
            init_tick_4096,
            &plans.s4096,
            fft_buf,
            scratch,
        );
        let has_tail = stage64.is_some();
        let staggered_pos = ((ch_idx * HEAD_SIZE) / num_channels) % HEAD_SIZE;

        Ok(Self {
            active: true,
            taps: ir.len(),
            head_taps_rev,
            head_len,
            head_ring: [0.0; HEAD_SIZE * 2],
            head_pos: 0,
            has_tail,
            stage64,
            stage256,
            stage1024,
            stage4096,
            curr_base_block: [0.0; HEAD_SIZE],
            initial_block_pos: staggered_pos,
            block_pos: staggered_pos,
            tail_out: [0.0; HEAD_SIZE],
        })
    }

    #[inline]
    #[allow(dead_code)]
    fn clone_fresh(&self) -> Self {
        Self {
            active: self.active,
            taps: self.taps,
            head_taps_rev: self.head_taps_rev,
            head_len: self.head_len,
            head_ring: [0.0; HEAD_SIZE * 2],
            head_pos: 0,
            has_tail: self.has_tail,
            stage64: self.stage64.as_deref().map(SisoStage::clone_fresh),
            stage256: self.stage256.as_deref().map(SisoStage::clone_fresh),
            stage1024: self.stage1024.as_deref().map(SisoStage::clone_fresh),
            stage4096: self.stage4096.as_deref().map(SisoStage::clone_fresh),
            curr_base_block: [0.0; HEAD_SIZE],
            initial_block_pos: self.initial_block_pos,
            block_pos: self.initial_block_pos,
            tail_out: [0.0; HEAD_SIZE],
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.head_ring.fill(0.0);
        self.head_pos = 0;
        if let Some(s) = &mut self.stage64 {
            s.reset();
        }
        if let Some(s) = &mut self.stage256 {
            s.reset();
        }
        if let Some(s) = &mut self.stage1024 {
            s.reset();
        }
        if let Some(s) = &mut self.stage4096 {
            s.reset();
        }
        self.curr_base_block.fill(0.0);
        self.block_pos = self.initial_block_pos;
        self.tail_out.fill(0.0);
    }

    #[inline]
    fn process_sample(
        &mut self,
        input: f32,
        plans: &NupolsPlans,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) -> f32 {
        if !self.active {
            return input;
        }

        // 1. Direct time-domain convolution for head (h[0..head_len]) using mirrored ring.
        let pos = self.head_pos;
        self.head_ring[pos] = input;
        self.head_ring[pos + HEAD_SIZE] = input;
        let start = pos + HEAD_SIZE + 1 - self.head_len;
        let sum = dot_product(
            &self.head_ring[start..start + self.head_len],
            &self.head_taps_rev[..self.head_len],
            use_avx2,
        );
        self.head_pos = (pos + 1) & (HEAD_SIZE - 1);

        if !self.has_tail {
            return sum;
        }

        // 2. Add pre-summed NUPOLS tail contribution for this sample.
        let bp = self.block_pos;
        let out = sum + self.tail_out[bp];

        // 3. Collect input for next 64-sample base tick.
        self.curr_base_block[bp] = input;
        self.block_pos = bp + 1;

        if self.block_pos == HEAD_SIZE {
            self.block_pos = 0;
            self.advance_base_tick(plans, fft_buf, scratch, use_avx2);
        }

        out
    }

    #[inline]
    fn process_block(
        &mut self,
        samples: &mut [f32],
        plans: &NupolsPlans,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) {
        if !self.active {
            return;
        }
        let head_len = self.head_len;
        let mut pos = self.head_pos;
        if !self.has_tail {
            for sample in samples.iter_mut() {
                let input = *sample;
                self.head_ring[pos] = input;
                self.head_ring[pos + HEAD_SIZE] = input;
                let start = pos + HEAD_SIZE + 1 - head_len;
                *sample = dot_product(
                    &self.head_ring[start..start + head_len],
                    &self.head_taps_rev[..head_len],
                    use_avx2,
                );
                pos = (pos + 1) & (HEAD_SIZE - 1);
            }
            self.head_pos = pos;
            return;
        }

        for sample in samples.iter_mut() {
            let input = *sample;
            self.head_ring[pos] = input;
            self.head_ring[pos + HEAD_SIZE] = input;
            let start = pos + HEAD_SIZE + 1 - head_len;
            let sum = dot_product(
                &self.head_ring[start..start + head_len],
                &self.head_taps_rev[..head_len],
                use_avx2,
            );
            pos = (pos + 1) & (HEAD_SIZE - 1);

            let bp = self.block_pos;
            *sample = sum + self.tail_out[bp];
            self.curr_base_block[bp] = input;
            self.block_pos = bp + 1;

            if self.block_pos == HEAD_SIZE {
                self.block_pos = 0;
                self.advance_base_tick(plans, fft_buf, scratch, use_avx2);
            }
        }
        self.head_pos = pos;
    }

    #[inline(never)]
    fn advance_base_tick(
        &mut self,
        plans: &NupolsPlans,
        fft_buf: &mut [Complex32],
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) {
        if let Some(s) = &mut self.stage64 {
            let out = s.advance_tick(
                &self.curr_base_block,
                &plans.s64,
                fft_buf,
                scratch,
                use_avx2,
            );
            self.tail_out.copy_from_slice(out);
        } else {
            self.tail_out.fill(0.0);
        }
        if let Some(s) = &mut self.stage256 {
            let out = s.advance_tick(
                &self.curr_base_block,
                &plans.s256,
                fft_buf,
                scratch,
                use_avx2,
            );
            for (dst, &src) in self.tail_out.iter_mut().zip(out) {
                *dst += src;
            }
        }
        if let Some(s) = &mut self.stage1024 {
            let out = s.advance_tick(
                &self.curr_base_block,
                &plans.s1024,
                fft_buf,
                scratch,
                use_avx2,
            );
            for (dst, &src) in self.tail_out.iter_mut().zip(out) {
                *dst += src;
            }
        }
        if let Some(s) = &mut self.stage4096 {
            let out = s.advance_tick(
                &self.curr_base_block,
                &plans.s4096,
                fft_buf,
                scratch,
                use_avx2,
            );
            for (dst, &src) in self.tail_out.iter_mut().zip(out) {
                *dst += src;
            }
        }
    }

    #[cfg(test)]
    fn num_fft_parts(&self) -> usize {
        self.stage64.as_ref().map_or(0, |s| s.num_parts)
            + self.stage256.as_ref().map_or(0, |s| s.num_parts)
            + self.stage1024.as_ref().map_or(0, |s| s.num_parts)
            + self.stage4096.as_ref().map_or(0, |s| s.num_parts)
    }

    #[cfg(test)]
    fn fdl_bytes(&self) -> usize {
        self.stage64.as_ref().map_or(0, |s| s.fdl_bytes())
            + self.stage256.as_ref().map_or(0, |s| s.fdl_bytes())
            + self.stage1024.as_ref().map_or(0, |s| s.fdl_bytes())
            + self.stage4096.as_ref().map_or(0, |s| s.fdl_bytes())
    }
}

/// Deterministic 128-bit content hasher computed on the control thread so the audio thread
/// can detect unchanged impulse responses in O(1) without scanning FFT spectra.
struct ImpulseHasher {
    h1: u64,
    h2: u64,
}

impl ImpulseHasher {
    fn new() -> Self {
        Self {
            h1: 0xcbf2_9ce4_8422_2325,
            h2: 0x1000_0000_01b3_55aa,
        }
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.h1 ^= v;
        self.h1 = self.h1.wrapping_mul(0x0100_0000_01b3);
        self.h2 ^= v.wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.h2 = self.h2.rotate_left(27).wrapping_mul(0x94d0_49bb_1331_11eb);
    }

    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }

    fn finish(mut self) -> [u64; 2] {
        self.h1 ^= self.h1 >> 33;
        self.h1 = self.h1.wrapping_mul(0xff51_afd7_ed55_8ccd);
        self.h1 ^= self.h1 >> 33;
        self.h2 ^= self.h2 >> 30;
        self.h2 = self.h2.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        self.h2 ^= self.h2 >> 27;
        [self.h1, self.h2]
    }
}

/// Complete multichannel multi-stage NUPOLS convolver bank, constructed on the control thread.
pub struct ConvolverBank {
    channels: Vec<ChannelConvolver>,
    plans: NupolsPlans,
    fft_buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    use_avx2: bool,
    enabled: bool,
    max_taps: usize,
    fingerprint: [u64; 2],
}

impl ConvolverBank {
    /// Builds a multichannel convolver bank from pre-decoded impulse slices (control thread).
    /// Each entry in `impulses` corresponds to one output channel (`None` = pass-through).
    pub fn from_impulses(
        impulses: &[Option<&[f32]>],
        enabled: bool,
        gain_db: f64,
    ) -> Result<Self, ConvolutionError> {
        if impulses.is_empty() || impulses.len() > MAX_CONVOLUTION_CHANNELS {
            return Err(ConvolutionError::new(
                ERR_CHANNEL_MISMATCH,
                format!("Invalid convolution channel count: {}", impulses.len()),
            ));
        }
        let gain_linear = validate_gain_db(gain_db)?;
        let (plans, scratch_len) = NupolsPlans::new();
        let mut fft_buf = vec![Complex32::default(); STAGE3_SIZE];
        let mut scratch = vec![Complex32::default(); scratch_len];

        let mut hasher = ImpulseHasher::new();
        let num_channels = impulses.len();
        hasher.write_u64(num_channels as u64);

        let mut channels = Vec::with_capacity(num_channels);
        let mut max_taps = 0usize;
        for (ch_idx, maybe_ir) in impulses.iter().enumerate() {
            match maybe_ir {
                Some(ir) => {
                    let ch = ChannelConvolver::from_impulse(
                        ir,
                        gain_linear,
                        ch_idx,
                        num_channels,
                        &plans,
                        &mut fft_buf,
                        &mut scratch,
                    )?;
                    hasher.write_u32(1);
                    hasher.write_u64(ir.len() as u64);
                    for &s in *ir {
                        let scaled = (s as f64 * gain_linear) as f32;
                        let bits = if scaled == 0.0 { 0 } else { scaled.to_bits() };
                        hasher.write_u32(bits);
                    }
                    max_taps = max_taps.max(ch.taps);
                    channels.push(ch);
                }
                None => {
                    hasher.write_u32(0);
                    channels.push(ChannelConvolver::bypass());
                }
            }
        }

        let effective_enabled = enabled && max_taps > 0;
        hasher.write_u32(u32::from(effective_enabled));
        let fingerprint = hasher.finish();

        Ok(Self {
            channels,
            plans,
            fft_buf,
            scratch,
            use_avx2: crate::has_avx2_fma(),
            enabled: effective_enabled,
            max_taps,
            fingerprint,
        })
    }

    /// Loads and validates a multichannel convolver bank from disk WAV files (control thread).
    ///
    /// - `global_file`: optional mono (applied to all channels) or `channel_count`-channel WAV
    ///   (mapped in renderer-standard order).
    /// - `channel_files`: optional per-channel mono WAV overrides; length must be `<= channel_count`.
    pub fn from_files(
        channel_count: usize,
        enabled: bool,
        gain_db: f64,
        global_file: Option<&Path>,
        channel_files: &[Option<&Path>],
    ) -> Result<Self, ConvolutionError> {
        if channel_count == 0 || channel_count > MAX_CONVOLUTION_CHANNELS {
            return Err(ConvolutionError::new(
                ERR_CHANNEL_MISMATCH,
                format!("Invalid output channel count: {channel_count}"),
            ));
        }
        if channel_files.len() > channel_count {
            return Err(ConvolutionError::new(
                ERR_CHANNEL_MISMATCH,
                format!(
                    "Per-channel WAV list length {} exceeds output channel count {channel_count}",
                    channel_files.len()
                ),
            ));
        }
        validate_gain_db(gain_db)?;

        let global_wav = match global_file {
            Some(path) => {
                let wav = load_wav_file(path)?;
                if wav.channels.len() != 1 && wav.channels.len() != channel_count {
                    return Err(ConvolutionError::new(
                        ERR_CHANNEL_MISMATCH,
                        format!(
                            "Global WAV '{}' has {} channels, expected 1 (mono) or {channel_count}",
                            path.display(),
                            wav.channels.len()
                        ),
                    ));
                }
                Some(wav)
            }
            None => None,
        };

        let mut per_channel_wavs: Vec<Option<WavImpulse>> = Vec::with_capacity(channel_count);
        for ch in 0..channel_count {
            let maybe_path = channel_files.get(ch).copied().flatten();
            if let Some(path) = maybe_path {
                let wav = load_wav_file(path)?;
                if wav.channels.len() != 1 {
                    return Err(ConvolutionError::new(
                        ERR_CHANNEL_MISMATCH,
                        format!(
                            "Per-channel WAV '{}' for channel {ch} has {} channels, expected 1 (mono)",
                            path.display(),
                            wav.channels.len()
                        ),
                    ));
                }
                per_channel_wavs.push(Some(wav));
            } else {
                per_channel_wavs.push(None);
            }
        }

        let mut impulse_refs: Vec<Option<&[f32]>> = Vec::with_capacity(channel_count);
        for (ch, ch_wav) in per_channel_wavs.iter().enumerate() {
            if let Some(wav) = ch_wav {
                impulse_refs.push(Some(&wav.channels[0]));
            } else if let Some(gwav) = &global_wav {
                if gwav.channels.len() == 1 {
                    impulse_refs.push(Some(&gwav.channels[0]));
                } else {
                    impulse_refs.push(Some(&gwav.channels[ch]));
                }
            } else {
                impulse_refs.push(None);
            }
        }

        Self::from_impulses(&impulse_refs, enabled, gain_db)
    }

    /// Control thread only: clones immutable IR spectra and FFT plans into a fresh
    /// zero-state `ConvolverBank` so multiple pipelines can prepare from one loaded snapshot.
    #[allow(dead_code)]
    pub fn clone_fresh(&self) -> Self {
        Self {
            channels: self
                .channels
                .iter()
                .map(ChannelConvolver::clone_fresh)
                .collect(),
            plans: self.plans.clone_plans(),
            fft_buf: vec![Complex32::default(); self.fft_buf.len()],
            scratch: vec![Complex32::default(); self.scratch.len()],
            use_avx2: self.use_avx2,
            enabled: self.enabled,
            max_taps: self.max_taps,
            fingerprint: self.fingerprint,
        }
    }

    #[inline]
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    #[inline]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    #[inline]
    pub fn max_taps(&self) -> usize {
        self.max_taps
    }

    #[inline]
    pub fn fingerprint(&self) -> [u64; 2] {
        self.fingerprint
    }

    #[inline]
    pub fn tail_frames(&self) -> u32 {
        if self.enabled && self.max_taps > 1 {
            (self.max_taps - 1) as u32
        } else {
            0
        }
    }

    #[inline]
    pub fn reset(&mut self) {
        for ch in &mut self.channels {
            ch.reset();
        }
    }

    /// Processes a single sample for channel `ch` with zero heap allocations and zero locks.
    #[inline]
    pub fn process_sample(&mut self, ch: usize, input: f32) -> f32 {
        self.channels[ch].process_sample(
            input,
            &self.plans,
            &mut self.fft_buf,
            &mut self.scratch,
            self.use_avx2,
        )
    }

    /// Processes a contiguous block of samples for a single channel `ch` in place,
    /// keeping that channel's convolver state hot in L1 cache across the full tile.
    #[inline]
    pub fn process_channel_block(&mut self, ch: usize, samples: &mut [f32]) {
        self.channels[ch].process_block(
            samples,
            &self.plans,
            &mut self.fft_buf,
            &mut self.scratch,
            self.use_avx2,
        );
    }

    #[cfg(test)]
    fn set_use_avx2(&mut self, enabled: bool) {
        self.use_avx2 = enabled;
    }

    #[cfg(test)]
    fn max_channel_fft_parts(&self) -> usize {
        self.channels
            .iter()
            .map(ChannelConvolver::num_fft_parts)
            .max()
            .unwrap_or(0)
    }

    #[cfg(test)]
    fn total_fdl_bytes(&self) -> usize {
        self.channels.iter().map(ChannelConvolver::fdl_bytes).sum()
    }
}

/// Dedicated 2-input, 2-output zero-latency multi-stage NUPOLS matrix convolver for measured
/// stereo BRIR sets (`[LL, LR, RL, RR]`).
///
/// Shares two input time-domain head rings (`h[0..64]`) and two input FDLs (L and R) at every
/// geometric NUPOLS stage (`64`, `256`, `1024`, `4096`), accumulating
/// `Y_L = X_L * H_LL + X_R * H_RL` and `Y_R = X_L * H_LR + X_R * H_RR` in the frequency domain
/// with only 2 forward + 2 inverse real FFTs per stage period.
pub struct StereoMatrixConvolver {
    max_taps: usize,
    /// Reversed direct time-domain head taps for `[LL, LR, RL, RR]` (`h[0..64]`).
    head_taps_rev: [[f32; HEAD_SIZE]; 4],
    head_len: [usize; 4],
    /// Mirrored circular time-domain input history for L and R inputs.
    head_ring_l: [f32; HEAD_SIZE * 2],
    head_ring_r: [f32; HEAD_SIZE * 2],
    head_pos: usize,
    /// True if any FFT tail stage is active (`max_taps > HEAD_SIZE`).
    has_tail: bool,
    stage64: Option<Box<MimoStage<STAGE0_SIZE>>>,
    stage256: Option<Box<MimoStage<STAGE1_SIZE>>>,
    stage1024: Option<Box<MimoStage<STAGE2_SIZE>>>,
    stage4096: Option<Box<MimoStage<STAGE3_SIZE>>>,
    /// Shared 64-sample base input blocks for L and R.
    curr_base_l: [f32; HEAD_SIZE],
    curr_base_r: [f32; HEAD_SIZE],
    block_pos: usize,
    /// Pre-summed tail contributions from all active NUPOLS stages for the current 64-sample block.
    tail_out_l: [f32; HEAD_SIZE],
    tail_out_r: [f32; HEAD_SIZE],
    plans: NupolsPlans,
    fft_buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    use_avx2: bool,
    #[cfg(test)]
    fft_exec_count: u64,
    #[cfg(test)]
    stage_fft_exec_counts: [u64; 4],
}

impl StereoMatrixConvolver {
    /// Builds a 2x2 MIMO zero-latency NUPOLS convolver from four impulse slices
    /// ordered `[LL, LR, RL, RR]` on the control thread.
    pub fn from_impulses(impulses: [&[f32]; 4], gain_db: f64) -> Result<Self, ConvolutionError> {
        let gain_linear = validate_gain_db(gain_db)?;
        for ir in impulses {
            validate_impulse(ir, gain_linear)?;
        }

        let (plans, scratch_len) = NupolsPlans::new();
        let mut fft_buf = vec![Complex32::default(); STAGE3_SIZE];
        let mut scratch = vec![Complex32::default(); scratch_len];

        let mut max_taps = 0usize;
        let mut head_taps_rev = [[0.0_f32; HEAD_SIZE]; 4];
        let mut head_len = [0usize; 4];

        for (idx, ir) in impulses.into_iter().enumerate() {
            max_taps = max_taps.max(ir.len());
            let (taps_rev, len) = build_head_taps(ir, gain_linear);
            head_taps_rev[idx] = taps_rev;
            head_len[idx] = len;
        }

        // Stagger Stage 1 (tick 1 mod 4), Stage 2 (tick 2 mod 16), and Stage 3 (tick 0 mod 64)
        // so coarse-stage boundary FFTs never land on the same 64-sample base tick.
        let stage64 = MimoStage::<STAGE0_SIZE>::from_impulses(
            impulses,
            gain_linear,
            STAGE0_MAX_PARTS,
            0,
            &plans.s64,
            &mut fft_buf,
            &mut scratch,
        );
        let stage256 = MimoStage::<STAGE1_SIZE>::from_impulses(
            impulses,
            gain_linear,
            STAGE1_MAX_PARTS,
            1,
            &plans.s256,
            &mut fft_buf,
            &mut scratch,
        );
        let stage1024 = MimoStage::<STAGE2_SIZE>::from_impulses(
            impulses,
            gain_linear,
            STAGE2_MAX_PARTS,
            2,
            &plans.s1024,
            &mut fft_buf,
            &mut scratch,
        );
        let stage4096 = MimoStage::<STAGE3_SIZE>::from_impulses(
            impulses,
            gain_linear,
            STAGE3_MAX_PARTS,
            0,
            &plans.s4096,
            &mut fft_buf,
            &mut scratch,
        );
        let has_tail = stage64.is_some();

        Ok(Self {
            max_taps,
            head_taps_rev,
            head_len,
            head_ring_l: [0.0; HEAD_SIZE * 2],
            head_ring_r: [0.0; HEAD_SIZE * 2],
            head_pos: 0,
            has_tail,
            stage64,
            stage256,
            stage1024,
            stage4096,
            curr_base_l: [0.0; HEAD_SIZE],
            curr_base_r: [0.0; HEAD_SIZE],
            block_pos: 0,
            tail_out_l: [0.0; HEAD_SIZE],
            tail_out_r: [0.0; HEAD_SIZE],
            plans,
            fft_buf,
            scratch,
            use_avx2: crate::has_avx2_fma(),
            #[cfg(test)]
            fft_exec_count: 0,
            #[cfg(test)]
            stage_fft_exec_counts: [0; 4],
        })
    }

    #[cfg_attr(not(test), allow(dead_code))]
    #[inline]
    pub fn max_taps(&self) -> usize {
        self.max_taps
    }

    #[inline]
    pub fn tail_frames(&self) -> u32 {
        if self.max_taps > 1 {
            (self.max_taps - 1) as u32
        } else {
            0
        }
    }

    #[inline]
    pub fn reset(&mut self) {
        self.head_ring_l.fill(0.0);
        self.head_ring_r.fill(0.0);
        self.head_pos = 0;
        if let Some(s) = &mut self.stage64 {
            s.reset();
        }
        if let Some(s) = &mut self.stage256 {
            s.reset();
        }
        if let Some(s) = &mut self.stage1024 {
            s.reset();
        }
        if let Some(s) = &mut self.stage4096 {
            s.reset();
        }
        self.curr_base_l.fill(0.0);
        self.curr_base_r.fill(0.0);
        self.block_pos = 0;
        self.tail_out_l.fill(0.0);
        self.tail_out_r.fill(0.0);
    }

    /// Processes an arbitrary-length slice of stereo `[L, R]` frames in place with
    /// zero heap allocations, zero deallocations, zero file I/O, and zero locks.
    #[inline]
    pub fn process_stereo(&mut self, stereo: &mut [[f32; 2]]) {
        let [len_ll, len_lr, len_rl, len_rr] = self.head_len;
        let use_avx2 = self.use_avx2;
        let mut pos = self.head_pos;

        if !self.has_tail {
            for [l, r] in stereo {
                let in_l = *l;
                let in_r = *r;
                self.head_ring_l[pos] = in_l;
                self.head_ring_l[pos + HEAD_SIZE] = in_l;
                self.head_ring_r[pos] = in_r;
                self.head_ring_r[pos + HEAD_SIZE] = in_r;

                let base = pos + HEAD_SIZE + 1;
                let start_ll = base - len_ll;
                let start_lr = base - len_lr;
                let start_rl = base - len_rl;
                let start_rr = base - len_rr;

                let ll = dot_product(
                    &self.head_ring_l[start_ll..start_ll + len_ll],
                    &self.head_taps_rev[0][..len_ll],
                    use_avx2,
                );
                let lr = dot_product(
                    &self.head_ring_l[start_lr..start_lr + len_lr],
                    &self.head_taps_rev[1][..len_lr],
                    use_avx2,
                );
                let rl = dot_product(
                    &self.head_ring_r[start_rl..start_rl + len_rl],
                    &self.head_taps_rev[2][..len_rl],
                    use_avx2,
                );
                let rr = dot_product(
                    &self.head_ring_r[start_rr..start_rr + len_rr],
                    &self.head_taps_rev[3][..len_rr],
                    use_avx2,
                );

                *l = ll + rl;
                *r = lr + rr;
                pos = (pos + 1) & (HEAD_SIZE - 1);
            }
            self.head_pos = pos;
            return;
        }

        for [l, r] in stereo {
            let in_l = *l;
            let in_r = *r;
            self.head_ring_l[pos] = in_l;
            self.head_ring_l[pos + HEAD_SIZE] = in_l;
            self.head_ring_r[pos] = in_r;
            self.head_ring_r[pos + HEAD_SIZE] = in_r;

            let base = pos + HEAD_SIZE + 1;
            let start_ll = base - len_ll;
            let start_lr = base - len_lr;
            let start_rl = base - len_rl;
            let start_rr = base - len_rr;

            let ll = dot_product(
                &self.head_ring_l[start_ll..start_ll + len_ll],
                &self.head_taps_rev[0][..len_ll],
                use_avx2,
            );
            let lr = dot_product(
                &self.head_ring_l[start_lr..start_lr + len_lr],
                &self.head_taps_rev[1][..len_lr],
                use_avx2,
            );
            let rl = dot_product(
                &self.head_ring_r[start_rl..start_rl + len_rl],
                &self.head_taps_rev[2][..len_rl],
                use_avx2,
            );
            let rr = dot_product(
                &self.head_ring_r[start_rr..start_rr + len_rr],
                &self.head_taps_rev[3][..len_rr],
                use_avx2,
            );

            pos = (pos + 1) & (HEAD_SIZE - 1);

            let bp = self.block_pos;
            *l = (ll + rl) + self.tail_out_l[bp];
            *r = (lr + rr) + self.tail_out_r[bp];

            self.curr_base_l[bp] = in_l;
            self.curr_base_r[bp] = in_r;
            self.block_pos = bp + 1;

            if self.block_pos == HEAD_SIZE {
                self.block_pos = 0;
                self.advance_base_tick();
            }
        }
        self.head_pos = pos;
    }

    #[inline(never)]
    fn advance_base_tick(&mut self) {
        if let Some(s) = &mut self.stage64 {
            let (out_l, out_r, ffts) = s.advance_tick(
                &self.curr_base_l,
                &self.curr_base_r,
                &self.plans.s64,
                &mut self.fft_buf,
                &mut self.scratch,
                self.use_avx2,
            );
            self.tail_out_l.copy_from_slice(out_l);
            self.tail_out_r.copy_from_slice(out_r);
            #[cfg(test)]
            {
                self.fft_exec_count += ffts;
                self.stage_fft_exec_counts[0] += ffts;
            }
            #[cfg(not(test))]
            let _ = ffts;
        } else {
            self.tail_out_l.fill(0.0);
            self.tail_out_r.fill(0.0);
        }

        if let Some(s) = &mut self.stage256 {
            let (out_l, out_r, ffts) = s.advance_tick(
                &self.curr_base_l,
                &self.curr_base_r,
                &self.plans.s256,
                &mut self.fft_buf,
                &mut self.scratch,
                self.use_avx2,
            );
            for (dst, &src) in self.tail_out_l.iter_mut().zip(out_l) {
                *dst += src;
            }
            for (dst, &src) in self.tail_out_r.iter_mut().zip(out_r) {
                *dst += src;
            }
            #[cfg(test)]
            {
                self.fft_exec_count += ffts;
                self.stage_fft_exec_counts[1] += ffts;
            }
            #[cfg(not(test))]
            let _ = ffts;
        }

        if let Some(s) = &mut self.stage1024 {
            let (out_l, out_r, ffts) = s.advance_tick(
                &self.curr_base_l,
                &self.curr_base_r,
                &self.plans.s1024,
                &mut self.fft_buf,
                &mut self.scratch,
                self.use_avx2,
            );
            for (dst, &src) in self.tail_out_l.iter_mut().zip(out_l) {
                *dst += src;
            }
            for (dst, &src) in self.tail_out_r.iter_mut().zip(out_r) {
                *dst += src;
            }
            #[cfg(test)]
            {
                self.fft_exec_count += ffts;
                self.stage_fft_exec_counts[2] += ffts;
            }
            #[cfg(not(test))]
            let _ = ffts;
        }

        if let Some(s) = &mut self.stage4096 {
            let (out_l, out_r, ffts) = s.advance_tick(
                &self.curr_base_l,
                &self.curr_base_r,
                &self.plans.s4096,
                &mut self.fft_buf,
                &mut self.scratch,
                self.use_avx2,
            );
            for (dst, &src) in self.tail_out_l.iter_mut().zip(out_l) {
                *dst += src;
            }
            for (dst, &src) in self.tail_out_r.iter_mut().zip(out_r) {
                *dst += src;
            }
            #[cfg(test)]
            {
                self.fft_exec_count += ffts;
                self.stage_fft_exec_counts[3] += ffts;
            }
            #[cfg(not(test))]
            let _ = ffts;
        }
    }

    #[cfg(test)]
    fn set_use_avx2(&mut self, enabled: bool) {
        self.use_avx2 = enabled;
    }

    #[cfg(test)]
    fn num_fft_parts(&self) -> usize {
        self.stage64.as_ref().map_or(0, |s| s.num_parts)
            + self.stage256.as_ref().map_or(0, |s| s.num_parts)
            + self.stage1024.as_ref().map_or(0, |s| s.num_parts)
            + self.stage4096.as_ref().map_or(0, |s| s.num_parts)
    }

    #[cfg(test)]
    fn fdl_slot_count(&self) -> usize {
        self.stage64.as_ref().map_or(0, |s| s.fdl_slot_count())
            + self.stage256.as_ref().map_or(0, |s| s.fdl_slot_count())
            + self.stage1024.as_ref().map_or(0, |s| s.fdl_slot_count())
            + self.stage4096.as_ref().map_or(0, |s| s.fdl_slot_count())
    }

    #[cfg(test)]
    fn total_fdl_bytes(&self) -> usize {
        self.stage64.as_ref().map_or(0, |s| s.fdl_bytes())
            + self.stage256.as_ref().map_or(0, |s| s.fdl_bytes())
            + self.stage1024.as_ref().map_or(0, |s| s.fdl_bytes())
            + self.stage4096.as_ref().map_or(0, |s| s.fdl_bytes())
    }

    #[cfg(test)]
    fn fft_exec_count(&self) -> u64 {
        self.fft_exec_count
    }

    #[cfg(test)]
    fn stage_fft_exec_counts(&self) -> [u64; 4] {
        self.stage_fft_exec_counts
    }

    #[cfg(test)]
    fn reset_fft_exec_count(&mut self) {
        self.fft_exec_count = 0;
        self.stage_fft_exec_counts = [0; 4];
    }
}

/// Sentinel pointer indicating "disable/clear convolution" without allocating.
const CLEAR_SENTINEL: usize = 1;

/// Wait-free handoff of `ConvolverBank` from control thread to audio thread.
///
/// The audio thread NEVER allocates and NEVER drops a `ConvolverBank`.
/// When the audio thread replaces its active bank, it parks the previous pointer in
/// `retired` (or a small wait-free retire array), and the control thread reclaims
/// and drops retired banks on subsequent publishes or on `Drop`.
pub struct ConvolutionLiveControl {
    channels: usize,
    pending: AtomicPtr<ConvolverBank>,
    retired: [AtomicPtr<ConvolverBank>; 8],
    publish_lock: Mutex<()>,
}

// SAFETY: Ownership of each `Box<ConvolverBank>` is transferred atomically via `swap`,
// so at most one thread accesses any given `ConvolverBank` at any instant.
unsafe impl Send for ConvolutionLiveControl {}
unsafe impl Sync for ConvolutionLiveControl {}

impl ConvolutionLiveControl {
    pub fn new(channels: usize) -> Self {
        Self {
            channels,
            pending: AtomicPtr::new(std::ptr::null_mut()),
            retired: std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut())),
            publish_lock: Mutex::new(()),
        }
    }

    /// Control thread only: reclaims any retired banks previously parked by the audio thread.
    pub fn reclaim_retired(&self) {
        for slot in &self.retired {
            let ptr = slot.swap(std::ptr::null_mut(), Ordering::AcqRel);
            if !ptr.is_null() {
                // SAFETY: `ptr` was created via `Box::into_raw` and retired by the audio thread.
                unsafe {
                    drop(Box::from_raw(ptr));
                }
            }
        }
    }

    /// Control thread only: publishes a new `ConvolverBank` (or `None` to disable) to the audio thread.
    pub fn publish(&self, bank: Option<Box<ConvolverBank>>) -> Result<(), ConvolutionError> {
        self.validate_update(bank.as_deref())?;
        self.publish_prepared(bank);
        Ok(())
    }

    pub(crate) fn validate_update(
        &self,
        bank: Option<&ConvolverBank>,
    ) -> Result<(), ConvolutionError> {
        if let Some(b) = bank
            && b.channels() != self.channels
        {
            return Err(ConvolutionError::new(
                ERR_CHANNEL_MISMATCH,
                format!(
                    "Convolution bank channel count {} does not match pipeline {}",
                    b.channels(),
                    self.channels
                ),
            ));
        }
        Ok(())
    }

    /// The control thread has already checked the channel count during preparation.
    pub(crate) fn publish_prepared(&self, bank: Option<Box<ConvolverBank>>) {
        let _guard = self.publish_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.reclaim_retired();
        let next_ptr = match bank {
            Some(b) => Box::into_raw(b),
            None => CLEAR_SENTINEL as *mut ConvolverBank,
        };
        let prev = self.pending.swap(next_ptr, Ordering::AcqRel);
        if !prev.is_null() && prev as usize != CLEAR_SENTINEL {
            // SAFETY: Unconsumed bank replaced before audio thread polled it; safe to drop on control thread.
            unsafe {
                drop(Box::from_raw(prev));
            }
        }
    }

    /// Audio thread only (wait-free, zero allocations, zero drops):
    /// Polls for a pending bank update. Returns `Some(Option<Box<ConvolverBank>>)` if updated.
    #[inline]
    pub fn poll(&self) -> Option<Option<Box<ConvolverBank>>> {
        if self.pending.load(Ordering::Acquire).is_null() {
            return None;
        }
        let ptr = self.pending.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if ptr.is_null() {
            return None;
        }
        if ptr as usize == CLEAR_SENTINEL {
            Some(None)
        } else {
            // SAFETY: `ptr` was produced by `Box::into_raw` on the control thread.
            Some(Some(unsafe { Box::from_raw(ptr) }))
        }
    }

    /// Audio thread only (wait-free, zero drops): hands an old `Box<ConvolverBank>` back to
    /// the control thread for deferred deallocation.
    #[inline]
    pub fn retire(&self, bank: Box<ConvolverBank>) {
        let raw = Box::into_raw(bank);
        for slot in &self.retired {
            if slot
                .compare_exchange(
                    std::ptr::null_mut(),
                    raw,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                return;
            }
        }
        // Fallback only if 8 live swaps happened without a single control-thread reclaim.
        let prev = self.retired[0].swap(raw, Ordering::AcqRel);
        if !prev.is_null() {
            // Extremely unlikely; leak rather than ever freeing on the audio thread.
            let _ = prev;
        }
    }
}

impl Drop for ConvolutionLiveControl {
    fn drop(&mut self) {
        let ptr = self.pending.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !ptr.is_null() && ptr as usize != CLEAR_SENTINEL {
            unsafe {
                drop(Box::from_raw(ptr));
            }
        }
        self.reclaim_retired();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to encode a WAV byte buffer for tests.
    fn encode_wav(
        sample_rate: u32,
        channels: &[Vec<f32>],
        format_tag: u16,
        bits_per_sample: u16,
        extensible: bool,
    ) -> Vec<u8> {
        let num_channels = channels.len() as u16;
        let frames = channels[0].len();
        let bytes_per_sample = (bits_per_sample / 8) as usize;
        let block_align = (num_channels as usize) * bytes_per_sample;
        let byte_rate = sample_rate * (block_align as u32);
        let data_size = frames * block_align;
        let fmt_size: u32 = if extensible { 40 } else { 16 };
        let riff_size: u32 = 4 + (8 + fmt_size) + (8 + data_size as u32);

        let mut out = Vec::with_capacity((riff_size + 8) as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WAVE");

        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&fmt_size.to_le_bytes());
        let tag = if extensible {
            WAVE_FORMAT_EXTENSIBLE
        } else {
            format_tag
        };
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&num_channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&(block_align as u16).to_le_bytes());
        out.extend_from_slice(&bits_per_sample.to_le_bytes());
        if extensible {
            out.extend_from_slice(&22u16.to_le_bytes()); // cbSize
            out.extend_from_slice(&bits_per_sample.to_le_bytes()); // validBitsPerSample
            out.extend_from_slice(&0u32.to_le_bytes()); // channelMask
            let subformat = if format_tag == WAVE_FORMAT_IEEE_FLOAT {
                KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            } else {
                KSDATAFORMAT_SUBTYPE_PCM
            };
            out.extend_from_slice(&subformat);
        }

        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data_size as u32).to_le_bytes());
        for f in 0..frames {
            for ch in channels {
                let s = ch[f];
                match (format_tag, bits_per_sample) {
                    (WAVE_FORMAT_PCM, 16) => {
                        let v = (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                    (WAVE_FORMAT_PCM, 24) => {
                        let v = (s * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                        let b = v.to_le_bytes();
                        out.extend_from_slice(&b[0..3]);
                    }
                    (WAVE_FORMAT_PCM, 32) => {
                        let v = (s as f64 * 2_147_483_648.0)
                            .round()
                            .clamp(-2_147_483_648.0, 2_147_483_647.0)
                            as i32;
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                    (WAVE_FORMAT_IEEE_FLOAT, 32) => {
                        out.extend_from_slice(&s.to_le_bytes());
                    }
                    _ => unreachable!(),
                }
            }
        }
        out
    }

    fn reference_convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
        let mut y = vec![0.0_f64; x.len() + h.len() - 1];
        for (i, &xi) in x.iter().enumerate() {
            for (k, &hk) in h.iter().enumerate() {
                y[i + k] += xi as f64 * hk as f64;
            }
        }
        y.into_iter().map(|v| v as f32).collect()
    }

    #[test]
    fn output_wav_retains_legacy_names_but_rejects_oversize_before_parsing() {
        let path = std::env::temp_dir().join(format!("merula-output-{}.ir", std::process::id()));
        let impulse = vec![vec![0.25_f32, -0.125]];
        std::fs::write(
            &path,
            encode_wav(48_000, &impulse, WAVE_FORMAT_IEEE_FLOAT, 32, false),
        )
        .unwrap();
        assert_eq!(load_wav_file(&path).unwrap().channels, impulse);
        std::fs::File::create(&path)
            .unwrap()
            .set_len(nsp_binaural::profile_file::MAX_PROFILE_BYTES + 1)
            .unwrap();
        let error = load_wav_file(&path).unwrap_err();
        std::fs::remove_file(path).unwrap();
        assert_eq!(error.code, ERR_FILE_IO);
        assert!(error.message.contains("128 MiB"));
    }

    #[test]
    fn wav_parser_supports_16_24_32_pcm_and_32_float_and_extensible() {
        let ir = vec![
            vec![0.5_f32, -0.25, 0.125, 0.0],
            vec![-0.5, 0.25, -0.125, 0.0],
        ];
        for (tag, bits, ext, tol) in [
            (WAVE_FORMAT_PCM, 16, false, 1e-4_f32),
            (WAVE_FORMAT_PCM, 24, false, 1e-6_f32),
            (WAVE_FORMAT_PCM, 32, false, 1e-7_f32),
            (WAVE_FORMAT_IEEE_FLOAT, 32, false, 1e-7_f32),
            (WAVE_FORMAT_PCM, 24, true, 1e-6_f32),
            (WAVE_FORMAT_IEEE_FLOAT, 32, true, 1e-7_f32),
        ] {
            let bytes = encode_wav(48_000, &ir, tag, bits, ext);
            let parsed = parse_wav_bytes(&bytes).expect("valid WAV should parse");
            assert_eq!(parsed.sample_rate, 48_000);
            assert_eq!(parsed.channels.len(), 2);
            assert_eq!(parsed.taps, 4);
            for (parsed_ch, expected_ch) in parsed.channels.iter().zip(&ir) {
                assert_eq!(parsed_ch.len(), expected_ch.len());
                for (&actual, &expected) in parsed_ch.iter().zip(expected_ch) {
                    assert!(
                        (actual - expected).abs() <= tol,
                        "mismatch for tag={tag} bits={bits} ext={ext}"
                    );
                }
            }
        }
    }

    #[test]
    fn wav_parser_rejects_invalid_sample_rate_bit_depth_nan_and_taps() {
        let ir = vec![vec![0.5_f32, 0.25]];
        // Wrong sample rate (44.1 kHz)
        let sr_err = parse_wav_bytes(&encode_wav(44_100, &ir, WAVE_FORMAT_IEEE_FLOAT, 32, false))
            .unwrap_err();
        assert_eq!(sr_err.code, ERR_UNSUPPORTED_SAMPLE_RATE);

        // Non-finite sample (NaN)
        let nan_ir = vec![vec![0.5_f32, f32::NAN]];
        let nan_err = parse_wav_bytes(&encode_wav(
            48_000,
            &nan_ir,
            WAVE_FORMAT_IEEE_FLOAT,
            32,
            false,
        ))
        .unwrap_err();
        assert_eq!(nan_err.code, ERR_NON_FINITE_SAMPLE);

        // Non-finite sample (Inf)
        let inf_ir = vec![vec![f32::INFINITY, 0.0]];
        let inf_err = parse_wav_bytes(&encode_wav(
            48_000,
            &inf_ir,
            WAVE_FORMAT_IEEE_FLOAT,
            32,
            false,
        ))
        .unwrap_err();
        assert_eq!(inf_err.code, ERR_NON_FINITE_SAMPLE);

        // Unsupported bit depth (8-bit PCM)
        let mut bad_bits = encode_wav(48_000, &ir, WAVE_FORMAT_PCM, 16, false);
        // Overwrite bits_per_sample at offset 34..36 to 8 and block_align at 32..34 to 1
        bad_bits[32..34].copy_from_slice(&1u16.to_le_bytes());
        bad_bits[34..36].copy_from_slice(&8u16.to_le_bytes());
        let bits_err = parse_wav_bytes(&bad_bits).unwrap_err();
        assert_eq!(bits_err.code, ERR_UNSUPPORTED_FORMAT);

        // Too many taps (> 65536)
        let too_long = vec![vec![0.0_f32; MAX_CONVOLUTION_TAPS + 1]];
        let tap_err = parse_wav_bytes(&encode_wav(
            48_000,
            &too_long,
            WAVE_FORMAT_IEEE_FLOAT,
            32,
            false,
        ))
        .unwrap_err();
        assert_eq!(tap_err.code, ERR_INVALID_TAP_COUNT);

        // Excessive L1 gain
        let loud = vec![1.0_f32; 64];
        let gain_err = ConvolverBank::from_impulses(&[Some(&loud)], true, 0.0)
            .err()
            .expect("excessive L1 gain must fail");
        assert_eq!(gain_err.code, ERR_EXCESSIVE_GAIN);
    }

    #[test]
    fn multichannel_714_convolver_matches_reference_within_1e5_across_block_boundaries_and_drain() {
        // 12-channel (7.1.4) synthetic impulse responses spanning multiple FFT partitions (1100 taps).
        let num_channels = 12;
        let taps = 1100;
        let mut irs = Vec::with_capacity(num_channels);
        for ch in 0..num_channels {
            let mut h = vec![0.0_f32; taps];
            // Distinct damped multi-echo room response per channel
            let decay = 0.996_f32 - (ch as f32) * 0.0002;
            let mut env = 0.5_f32;
            for (t, dst) in h.iter_mut().enumerate() {
                if t == 0 {
                    *dst = 0.6;
                } else if t == 17 + ch * 3
                    || t == 255
                    || t == 256
                    || t == 512 + ch * 11
                    || t == 1099
                {
                    *dst = env * if (t + ch) % 2 == 0 { 0.12 } else { -0.11 };
                } else if t % (31 + ch) == 0 {
                    *dst = env * 0.02 * ((t as f32 * 0.13).sin());
                }
                env *= decay;
            }
            irs.push(h);
        }

        // Write 12-channel 48 kHz 32-bit float WAV to temp file and load via `from_files`.
        let wav_path =
            std::env::temp_dir().join(format!("nsp_conv_714_test_{}.wav", std::process::id()));
        std::fs::write(
            &wav_path,
            encode_wav(48_000, &irs, WAVE_FORMAT_IEEE_FLOAT, 32, false),
        )
        .unwrap();

        let mut bank = ConvolverBank::from_files(num_channels, true, 0.0, Some(&wav_path), &[])
            .expect("12-ch WAV should load");
        let _ = std::fs::remove_file(&wav_path);
        assert_eq!(bank.max_taps(), taps);
        assert_eq!(bank.tail_frames(), (taps - 1) as u32);

        // Generate 1,500 frames of distinct deterministic signals per channel.
        let signal_frames = 1500;
        let mut inputs = vec![vec![0.0_f32; signal_frames]; num_channels];
        for (ch, ch_input) in inputs.iter_mut().enumerate() {
            for (t, sample) in ch_input.iter_mut().enumerate() {
                let phase = (t as f32) * (0.05 + ch as f32 * 0.017);
                *sample = 0.4 * phase.sin() + 0.2 * (phase * 2.7).cos();
            }
        }

        // Process across irregular block sizes (37, 480, 129, 256, ...) + full drain.
        let total_frames = signal_frames + taps - 1;
        let mut outputs = vec![vec![0.0_f32; total_frames]; num_channels];
        let block_sizes = [37, 480, 129, 256, 513, 19, 300];
        let mut frame = 0usize;
        let mut blk_idx = 0usize;
        while frame < total_frames {
            let chunk = block_sizes[blk_idx % block_sizes.len()].min(total_frames - frame);
            blk_idx += 1;
            for f in frame..frame + chunk {
                for ch in 0..num_channels {
                    let x = if f < signal_frames {
                        inputs[ch][f]
                    } else {
                        0.0
                    };
                    outputs[ch][f] = bank.process_sample(ch, x);
                }
            }
            frame += chunk;
        }

        // Compare every channel and every sample (including drain tail) against time-domain reference.
        let mut max_err = 0.0_f32;
        for ch in 0..num_channels {
            let expected = reference_convolve(&inputs[ch], &irs[ch]);
            assert_eq!(expected.len(), total_frames);
            for t in 0..total_frames {
                let err = (outputs[ch][t] - expected[t]).abs();
                if err > max_err {
                    max_err = err;
                }
            }
        }
        assert!(
            max_err < 1e-5,
            "multichannel convolution max error {max_err} exceeded 1e-5"
        );

        // Verify scalar fallback matches AVX2+FMA and time-domain reference after `reset()`,
        // and verify `process_channel_block` matches `process_sample` across staggered channels.
        bank.reset();
        bank.set_use_avx2(false);
        let mut scalar_outputs = vec![vec![0.0_f32; total_frames]; num_channels];
        let mut frame = 0usize;
        let mut blk_idx = 0usize;
        while frame < total_frames {
            let chunk = block_sizes[blk_idx % block_sizes.len()].min(total_frames - frame);
            blk_idx += 1;
            for ch in 0..num_channels {
                for f in frame..frame + chunk {
                    scalar_outputs[ch][f] = if f < signal_frames {
                        inputs[ch][f]
                    } else {
                        0.0
                    };
                }
                bank.process_channel_block(ch, &mut scalar_outputs[ch][frame..frame + chunk]);
            }
            frame += chunk;
        }
        let mut max_simd_scalar_diff = 0.0_f32;
        for ch in 0..num_channels {
            let expected = reference_convolve(&inputs[ch], &irs[ch]);
            for t in 0..total_frames {
                let ref_err = (scalar_outputs[ch][t] - expected[t]).abs();
                assert!(
                    ref_err < 1e-5,
                    "scalar fallback error {ref_err} exceeded 1e-5 at ch={ch} t={t}"
                );
                max_simd_scalar_diff =
                    max_simd_scalar_diff.max((outputs[ch][t] - scalar_outputs[ch][t]).abs());
            }
        }
        assert!(
            max_simd_scalar_diff < 1e-5,
            "AVX2+FMA vs scalar fallback max diff {max_simd_scalar_diff} exceeded 1e-5"
        );

        // Verify short impulse responses (head-only, non-multiples of 8, and exact PART_SIZE)
        // match both reference and scalar fallback before and after `reset()`.
        for &short_taps in &[1usize, 17, 255, 256] {
            let mut short_irs = Vec::with_capacity(4);
            for ch in 0..4 {
                let mut h = vec![0.0_f32; short_taps];
                for (t, dst) in h.iter_mut().enumerate() {
                    let sign = if (t + ch) % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
                    *dst = sign * 0.5 / (1.0 + t as f32);
                }
                short_irs.push(h);
            }
            let refs: Vec<Option<&[f32]>> = short_irs.iter().map(|h| Some(h.as_slice())).collect();
            let mut short_bank = ConvolverBank::from_impulses(&refs, true, 0.0).unwrap();
            let sig_len = 600usize;
            let drain_len = sig_len + short_taps - 1;
            let mut sigs = vec![vec![0.0_f32; sig_len]; 4];
            for (ch, ch_sig) in sigs.iter_mut().enumerate() {
                for (t, dst) in ch_sig.iter_mut().enumerate() {
                    *dst = ((t as f32) * (0.07 + ch as f32 * 0.03)).sin() * 0.4;
                }
            }

            let run_pass = |bank: &mut ConvolverBank, use_avx2: bool, use_block: bool| {
                bank.set_use_avx2(use_avx2);
                let mut out = vec![vec![0.0_f32; drain_len]; 4];
                if use_block {
                    for ch in 0..4 {
                        for t in 0..sig_len {
                            out[ch][t] = sigs[ch][t];
                        }
                        for chunk in out[ch].chunks_mut(64) {
                            bank.process_channel_block(ch, chunk);
                        }
                    }
                } else {
                    for t in 0..drain_len {
                        for ch in 0..4 {
                            let x = if t < sig_len { sigs[ch][t] } else { 0.0 };
                            out[ch][t] = bank.process_sample(ch, x);
                        }
                    }
                }
                out
            };

            let out_avx = run_pass(&mut short_bank, crate::has_avx2_fma(), false);
            short_bank.reset();
            let out_scalar_blk = run_pass(&mut short_bank, false, true);
            for ch in 0..4 {
                let expected = reference_convolve(&sigs[ch], &short_irs[ch]);
                for t in 0..drain_len {
                    let err_avx = (out_avx[ch][t] - expected[t]).abs();
                    let err_sc = (out_scalar_blk[ch][t] - expected[t]).abs();
                    assert!(
                        err_avx < 1e-5 && err_sc < 1e-5,
                        "short_taps={short_taps} ch={ch} t={t} err_avx={err_avx} err_sc={err_sc}"
                    );
                }
            }
        }
    }

    #[test]
    fn sixteen_channel_65536_tap_realtime_headroom() {
        // 16 channels × 65,536 taps at 48 kHz: verify correctness and real-time throughput.
        let num_channels = 16;
        let mut ir = vec![0.0_f32; MAX_CONVOLUTION_TAPS];
        ir[0] = 0.5;
        ir[255] = 0.1;
        ir[256] = -0.1;
        ir[32_768] = 0.05;
        ir[65_535] = -0.025;
        let refs: Vec<Option<&[f32]>> = (0..num_channels).map(|_| Some(ir.as_slice())).collect();
        let mut bank = ConvolverBank::from_impulses(&refs, true, 0.0).unwrap();
        assert_eq!(bank.max_taps(), MAX_CONVOLUTION_TAPS);
        assert_eq!(bank.tail_frames(), (MAX_CONVOLUTION_TAPS - 1) as u32);

        // Process 4,800 frames (100 ms of 16-channel 48 kHz audio = 10 × 480-frame blocks).
        let frames = 4800;
        let start = std::time::Instant::now();
        let mut impulse_at_0 = 0.0_f32;
        let mut impulse_at_256 = 0.0_f32;
        for f in 0..frames {
            let x = if f == 0 { 1.0_f32 } else { 0.0 };
            for ch in 0..num_channels {
                let y = bank.process_sample(ch, x);
                if ch == 0 && f == 0 {
                    impulse_at_0 = y;
                }
                if ch == 0 && f == 256 {
                    impulse_at_256 = y;
                }
            }
        }
        let elapsed = start.elapsed();
        assert!((impulse_at_0 - 0.5).abs() < 1e-6, "{impulse_at_0}");
        assert!((impulse_at_256 - (-0.1)).abs() < 1e-5, "{impulse_at_256}");
        // 100 ms of audio must finish well within 100 ms in opt-level=3 test builds.
        assert!(
            elapsed.as_millis() < 100,
            "16ch x 65536-tap convolution took {} ms for 100 ms audio",
            elapsed.as_millis()
        );
    }

    #[test]
    fn thirty_two_channel_65536_tap_realtime_headroom() {
        // 32 channels × 65,536 taps at 48 kHz: verify staggered impulse accuracy,
        // mean 480-frame (10 ms) block latency, and bounded single-frame FFT spike time.
        let num_channels = 32;
        let mut ir = vec![0.0_f32; MAX_CONVOLUTION_TAPS];
        ir[0] = 0.5;
        ir[255] = 0.1;
        ir[256] = -0.1;
        ir[32_768] = 0.05;
        ir[65_535] = -0.025;
        let refs: Vec<Option<&[f32]>> = (0..num_channels).map(|_| Some(ir.as_slice())).collect();
        let mut bank = ConvolverBank::from_impulses(&refs, true, 0.0).unwrap();

        // Verify exact staggered zero-latency impulse response across channels 0, 15, 31.
        let mut imp_0 = [0.0_f32; 32];
        let mut imp_255 = [0.0_f32; 32];
        let mut imp_256 = [0.0_f32; 32];
        for f in 0..300 {
            let x = if f == 0 { 1.0_f32 } else { 0.0 };
            for ch in 0..num_channels {
                let y = bank.process_sample(ch, x);
                if f == 0 {
                    imp_0[ch] = y;
                } else if f == 255 {
                    imp_255[ch] = y;
                } else if f == 256 {
                    imp_256[ch] = y;
                }
            }
        }
        for ch in 0..num_channels {
            assert!(
                (imp_0[ch] - 0.5).abs() < 1e-6,
                "ch={ch} imp_0={}",
                imp_0[ch]
            );
            assert!(
                (imp_255[ch] - 0.1).abs() < 1e-5,
                "ch={ch} imp_255={}",
                imp_255[ch]
            );
            assert!(
                (imp_256[ch] - (-0.1)).abs() < 1e-5,
                "ch={ch} imp_256={}",
                imp_256[ch]
            );
        }

        // Measure 10 × 480-frame (100 ms) blocks using 64-frame tiled block dispatch
        // (matching `Processor::process_unchecked` steady-state dispatch) and per-frame
        // spike bound with staggered phases.
        bank.reset();
        let block_frames = 480usize;
        let tile_frames = 64usize;
        let num_blocks = 10usize;
        let mut tile_buf = vec![0.0_f32; tile_frames];
        let mut total_block_us = 0.0_f64;
        let mut sink = 0.0_f32;
        for blk in 0..num_blocks {
            let b_start = std::time::Instant::now();
            let mut done = 0usize;
            while done < block_frames {
                let n = tile_frames.min(block_frames - done);
                for ch in 0..num_channels {
                    for (i, dst) in tile_buf[..n].iter_mut().enumerate() {
                        *dst = ((blk * block_frames + done + i) as f32 * 0.013).sin() * 0.25;
                    }
                    bank.process_channel_block(ch, &mut tile_buf[..n]);
                    sink += tile_buf[n - 1];
                }
                done += n;
            }
            total_block_us += b_start.elapsed().as_secs_f64() * 1e6;
        }
        std::hint::black_box(sink);
        let mean_block_us = total_block_us / num_blocks as f64;
        assert!(
            mean_block_us < 10_000.0,
            "32ch x 65536-tap mean 480-frame block took {mean_block_us:.1} us (exceeds 10,000 us real-time budget)"
        );

        // Also check staggered single-frame peak spike across 512 frames (2 full FFT cycles).
        let mut max_frame_us = 0.0_f64;
        let mut frame_sink = 0.0_f32;
        for f in 0..512 {
            let x = (f as f32 * 0.017).sin() * 0.25;
            let f_start = std::time::Instant::now();
            for ch in 0..num_channels {
                frame_sink += bank.process_sample(ch, x);
            }
            let fus = f_start.elapsed().as_secs_f64() * 1e6;
            if fus > max_frame_us {
                max_frame_us = fus;
            }
        }
        std::hint::black_box(frame_sink);
        assert!(
            max_frame_us < 3_000.0,
            "32ch x 65536-tap staggered peak frame spike {max_frame_us:.1} us exceeded 3,000 us bound"
        );
    }

    #[test]
    fn from_files_validates_channel_mismatch_and_missing_file() {
        let missing = Path::new("/nonexistent/path/to/missing_ir.wav");
        let err = ConvolverBank::from_files(12, true, 0.0, Some(missing), &[])
            .err()
            .unwrap();
        assert_eq!(err.code, ERR_FILE_IO);

        // Stereo WAV passed as global file for 12-channel layout -> mismatch
        let stereo_path = std::env::temp_dir().join(format!(
            "nsp_conv_stereo_mismatch_{}.wav",
            std::process::id()
        ));
        let stereo_ir = vec![vec![1.0_f32, 0.0], vec![1.0_f32, 0.0]];
        std::fs::write(
            &stereo_path,
            encode_wav(48_000, &stereo_ir, WAVE_FORMAT_IEEE_FLOAT, 32, false),
        )
        .unwrap();
        let err = ConvolverBank::from_files(12, true, 0.0, Some(&stereo_path), &[])
            .err()
            .unwrap();
        assert_eq!(err.code, ERR_CHANNEL_MISMATCH);

        // Stereo WAV passed as per-channel override -> mismatch
        let err2 = ConvolverBank::from_files(12, true, 0.0, None, &[Some(&stereo_path)])
            .err()
            .unwrap();
        assert_eq!(err2.code, ERR_CHANNEL_MISMATCH);
        let _ = std::fs::remove_file(&stereo_path);
    }

    fn make_synthetic_brir(lengths: [usize; 4]) -> [Vec<f32>; 4] {
        std::array::from_fn(|ch| {
            let len = lengths[ch];
            let mut h = vec![0.0_f32; len];
            // Deterministic damped room-like impulse response with L1 norm well under 32.0.
            let mut rng = 0x1234_5678_u32 ^ ((ch as u32 + 1).wrapping_mul(0x9E37_79B9));
            let scale = if len > 1000 { 0.0025_f32 } else { 0.08_f32 };
            for (t, dst) in h.iter_mut().enumerate() {
                if t == 0 {
                    *dst = match ch {
                        0 => 0.45,
                        1 => 0.12,
                        2 => -0.11,
                        _ => 0.42,
                    };
                } else {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    let u = ((rng >> 8) as f32 / ((1u32 << 24) as f32)) * 2.0 - 1.0;
                    let env = (-4.5 * (t as f32) / (len.max(1) as f32)).exp();
                    *dst = u * scale * env;
                }
            }
            if len > 256 {
                h[255] += if ch % 2 == 0 { 0.03 } else { -0.025 };
                h[256] += if ch < 2 { -0.035 } else { 0.028 };
            }
            if len > 1 {
                h[len - 1] += if ch % 2 == 0 { 0.015 } else { -0.012 };
            }
            h
        })
    }

    fn run_reference_bank_matrix(bank: &mut ConvolverBank, input: &[[f32; 2]]) -> Vec<[f32; 2]> {
        let mut out = Vec::with_capacity(input.len());
        for &[l, r] in input {
            let a = bank.process_sample(0, l);
            let b = bank.process_sample(1, l);
            let c = bank.process_sample(2, r);
            let d = bank.process_sample(3, r);
            out.push([a + c, b + d]);
        }
        out
    }

    #[test]
    fn stereo_matrix_convolver_matches_reference_bank_across_short_long_and_asymmetric_irs() {
        let cases: &[(&str, [usize; 4], usize)] = &[
            ("short_1", [1, 1, 1, 1], 128),
            ("short_17", [17, 17, 17, 17], 300),
            ("short_255", [255, 255, 255, 255], 600),
            ("short_256", [256, 256, 256, 256], 600),
            ("asymmetric_mixed_a", [1000, 17, 513, 256], 1600),
            ("asymmetric_mixed_b", [256, 1024, 1, 777], 1600),
            ("full_1s_48000", [48_000, 48_000, 48_000, 48_000], 2400),
        ];

        for &(label, lengths, signal_frames) in cases {
            let brir = make_synthetic_brir(lengths);
            let ir_slices = [
                brir[0].as_slice(),
                brir[1].as_slice(),
                brir[2].as_slice(),
                brir[3].as_slice(),
            ];
            let bank_refs: [Option<&[f32]>; 4] = ir_slices.map(Some);

            let mut ref_bank = ConvolverBank::from_impulses(&bank_refs, true, 0.0).unwrap();
            let mut mimo = StereoMatrixConvolver::from_impulses(ir_slices, 0.0).unwrap();
            assert_eq!(mimo.max_taps(), ref_bank.max_taps(), "{label}");
            assert_eq!(mimo.tail_frames(), ref_bank.tail_frames(), "{label}");

            // Build deterministic stereo stimulus: impulse at frame 0 + pseudo-noise + tail drain.
            let tail_check = if lengths.iter().copied().max().unwrap() > 4096 {
                1024
            } else {
                mimo.tail_frames() as usize
            };
            let total_frames = signal_frames + tail_check;
            let mut stimulus = vec![[0.0_f32; 2]; total_frames];
            stimulus[0] = [1.0, -0.5];
            let mut rng = 0xCAFE_BABE_u32;
            for frame in &mut stimulus[1..signal_frames] {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let l = ((rng >> 8) as f32 / ((1u32 << 24) as f32)) * 0.8 - 0.4;
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let r = ((rng >> 8) as f32 / ((1u32 << 24) as f32)) * 0.8 - 0.4;
                *frame = [l, r];
            }

            let expected = run_reference_bank_matrix(&mut ref_bank, &stimulus);

            // Check both AVX2 (when available) and scalar paths.
            for use_avx2 in [crate::has_avx2_fma(), false] {
                mimo.reset();
                mimo.set_use_avx2(use_avx2);
                let mut actual = stimulus.clone();
                mimo.process_stereo(&mut actual);

                let mut max_err = 0.0_f32;
                for (t, (a, e)) in actual.iter().zip(&expected).enumerate() {
                    let err_l = (a[0] - e[0]).abs();
                    let err_r = (a[1] - e[1]).abs();
                    max_err = max_err.max(err_l).max(err_r);
                    assert!(
                        err_l <= 1e-5 && err_r <= 1e-5,
                        "case={label} use_avx2={use_avx2} frame={t}: actual={a:?} expected={e:?} err=({err_l}, {err_r})"
                    );
                }
                assert!(
                    max_err <= 1e-5,
                    "case={label} use_avx2={use_avx2} max_err={max_err}"
                );
            }
        }
    }

    #[test]
    fn stereo_matrix_convolver_reset_tail_and_arbitrary_chunk_sizes_match_contiguous() {
        let brir = make_synthetic_brir([1100, 750, 513, 1280]);
        let ir_slices = [
            brir[0].as_slice(),
            brir[1].as_slice(),
            brir[2].as_slice(),
            brir[3].as_slice(),
        ];
        let mut mimo = StereoMatrixConvolver::from_impulses(ir_slices, 0.0).unwrap();
        assert_eq!(mimo.tail_frames(), 1279);

        let signal_frames = 1440usize;
        let total_frames = signal_frames + mimo.tail_frames() as usize;
        let mut stimulus = vec![[0.0_f32; 2]; total_frames];
        for (t, dst) in stimulus[..signal_frames].iter_mut().enumerate() {
            let phase = t as f32 * 0.037;
            *dst = [
                0.35 * phase.sin() + 0.15 * (phase * 3.1).cos(),
                -0.25 * (phase * 1.4).cos() + 0.2 * (phase * 2.3).sin(),
            ];
        }

        // Warm up with non-zero state, then reset mid-partition to verify clean reset.
        let mut dirty = vec![[0.75_f32, -0.5_f32]; 137];
        mimo.process_stereo(&mut dirty);
        mimo.reset();

        // Contiguous baseline.
        let mut contiguous = stimulus.clone();
        mimo.process_stereo(&mut contiguous);

        // Verify empty slice is a no-op and chunked runs match contiguous bit-for-bit.
        for chunk_size in [1usize, 17, 256, 480] {
            mimo.reset();
            let mut chunked = stimulus.clone();
            mimo.process_stereo(&mut []);
            for chunk in chunked.chunks_mut(chunk_size) {
                mimo.process_stereo(chunk);
            }
            for (t, (a, b)) in chunked.iter().zip(&contiguous).enumerate() {
                assert_eq!(
                    a, b,
                    "chunk_size={chunk_size} diverged from contiguous at frame {t}"
                );
            }
        }
    }

    #[test]
    fn stereo_matrix_convolver_validates_inputs() {
        let valid = [0.5_f32, -0.25];
        let empty: &[f32] = &[];
        assert_eq!(
            StereoMatrixConvolver::from_impulses([empty, &valid, &valid, &valid], 0.0)
                .err()
                .unwrap()
                .code,
            ERR_INVALID_TAP_COUNT
        );
        let too_long = vec![0.0_f32; MAX_CONVOLUTION_TAPS + 1];
        assert_eq!(
            StereoMatrixConvolver::from_impulses([&valid, &too_long, &valid, &valid], 0.0)
                .err()
                .unwrap()
                .code,
            ERR_INVALID_TAP_COUNT
        );
        let non_finite = [0.5_f32, f32::NAN];
        assert_eq!(
            StereoMatrixConvolver::from_impulses([&valid, &valid, &non_finite, &valid], 0.0)
                .err()
                .unwrap()
                .code,
            ERR_NON_FINITE_SAMPLE
        );
        let loud = vec![1.0_f32; 64];
        assert_eq!(
            StereoMatrixConvolver::from_impulses([&valid, &valid, &valid, &loud], 0.0)
                .err()
                .unwrap()
                .code,
            ERR_EXCESSIVE_GAIN
        );
        assert_eq!(
            StereoMatrixConvolver::from_impulses([&valid, &valid, &valid, &valid], 30.0)
                .err()
                .unwrap()
                .code,
            ERR_INVALID_ARG
        );
    }

    #[test]
    fn stereo_matrix_convolver_halves_fdl_memory_and_fft_rate_regression() {
        // 1. 48,000 taps => Stage0(3) + Stage1(3) + Stage2(3) + Stage3(11) = 20 partitions.
        let brir = make_synthetic_brir([48_000, 48_000, 48_000, 48_000]);
        let ir_slices = [
            brir[0].as_slice(),
            brir[1].as_slice(),
            brir[2].as_slice(),
            brir[3].as_slice(),
        ];
        let bank_refs: [Option<&[f32]>; 4] = ir_slices.map(Some);

        let bank = ConvolverBank::from_impulses(&bank_refs, true, 0.0).unwrap();
        let mut mimo = StereoMatrixConvolver::from_impulses(ir_slices, 0.0).unwrap();

        assert_eq!(bank.max_channel_fft_parts(), 20);
        assert_eq!(mimo.num_fft_parts(), 20);
        assert_eq!(mimo.fdl_slot_count(), 2 * mimo.num_fft_parts());
        assert_eq!(mimo.total_fdl_bytes() * 2, bank.total_fdl_bytes());

        // 2. 65,536 taps => Stage0(3) + Stage1(3) + Stage2(3) + Stage3(15) = 24 partitions max.
        let brir_max = make_synthetic_brir([MAX_CONVOLUTION_TAPS; 4]);
        let ir_slices_max = [
            brir_max[0].as_slice(),
            brir_max[1].as_slice(),
            brir_max[2].as_slice(),
            brir_max[3].as_slice(),
        ];
        let bank_refs_max: [Option<&[f32]>; 4] = ir_slices_max.map(Some);
        let bank_max = ConvolverBank::from_impulses(&bank_refs_max, true, 0.0).unwrap();
        let mimo_max = StereoMatrixConvolver::from_impulses(ir_slices_max, 0.0).unwrap();
        assert_eq!(bank_max.max_channel_fft_parts(), MAX_TOTAL_FFT_PARTS);
        assert_eq!(mimo_max.num_fft_parts(), MAX_TOTAL_FFT_PARTS);
        assert!(mimo_max.num_fft_parts() <= 24);
        assert_eq!(mimo_max.fdl_slot_count(), 2 * MAX_TOTAL_FFT_PARTS);
        assert_eq!(mimo_max.total_fdl_bytes() * 2, bank_max.total_fdl_bytes());

        // 3. Verify 4 FFTs per stage period (2 forward + 2 inverse) on every active stage.
        // Process exactly 1 full Stage-3 period (4,096 frames = 64 base ticks):
        //   Stage 0 (B=64):   64 boundaries * 4 = 256 FFTs
        //   Stage 1 (B=256):  16 boundaries * 4 =  64 FFTs
        //   Stage 2 (B=1024):  4 boundaries * 4 =  16 FFTs
        //   Stage 3 (B=4096):  1 boundary   * 4 =   4 FFTs
        mimo.reset();
        mimo.reset_fft_exec_count();
        let mut one_stage3_period = vec![[0.1_f32, -0.1_f32]; STAGE3_SIZE];
        mimo.process_stereo(&mut one_stage3_period);
        assert_eq!(mimo.stage_fft_exec_counts(), [256, 64, 16, 4]);
        assert_eq!(mimo.fft_exec_count(), 340);
    }

    #[test]
    fn nupols_stage_boundaries_match_direct_convolution_across_block_sizes() {
        let tap_lengths = [
            1usize,
            63,
            64,
            65,
            255,
            256,
            1_024,
            4_096,
            48_000,
            MAX_CONVOLUTION_TAPS,
        ];
        let block_sizes = [1usize, 17, 64, 256, 480];

        for taps in tap_lengths {
            // Sparse + dense deterministic IR with impulses placed at every stage boundary.
            let mut h0 = vec![0.0_f32; taps];
            let mut h1 = vec![0.0_f32; taps];
            let mut h2 = vec![0.0_f32; taps];
            let mut h3 = vec![0.0_f32; taps];
            let key_indices = [
                0usize, 1, 17, 62, 63, 64, 65, 127, 128, 254, 255, 256, 257, 512, 1_023, 1_024,
                1_025, 2_048, 4_095, 4_096, 4_097, 8_192, 24_000, 47_999, 65_535,
            ];
            for &idx in &key_indices {
                if idx < taps {
                    let s = if idx % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
                    h0[idx] = s * 0.08 / (1.0 + (idx as f32) * 0.001);
                    h1[idx] = -s * 0.05 / (1.0 + (idx as f32) * 0.001);
                    h2[idx] = s * 0.04 / (1.0 + (idx as f32) * 0.001);
                    h3[idx] = -s * 0.07 / (1.0 + (idx as f32) * 0.001);
                }
            }
            h0[taps - 1] += 0.03;
            h1[taps - 1] -= 0.02;
            h2[taps - 1] += 0.015;
            h3[taps - 1] -= 0.025;

            // Keep test runtime fast while exercising every tap including the last tap at 65,535.
            let signal_len = if taps > 4_096 { 96usize } else { 320usize };
            let total_frames = if taps > 4_096 {
                taps + signal_len
            } else {
                signal_len + taps - 1
            };
            let mut sig_l = vec![0.0_f32; signal_len];
            let mut sig_r = vec![0.0_f32; signal_len];
            sig_l[0] = 1.0;
            sig_r[0] = -0.75;
            for t in 1..signal_len {
                let p = t as f32 * 0.073;
                sig_l[t] = 0.35 * p.sin() + 0.15 * (p * 2.3).cos();
                sig_r[t] = -0.3 * (p * 1.4).cos() + 0.2 * (p * 3.1).sin();
            }

            let expected_s0 = reference_convolve(&sig_l, &h0);
            let expected_mimo_l: Vec<f32> = reference_convolve(&sig_l, &h0)
                .into_iter()
                .zip(reference_convolve(&sig_r, &h2))
                .map(|(a, b)| a + b)
                .collect();
            let expected_mimo_r: Vec<f32> = reference_convolve(&sig_l, &h1)
                .into_iter()
                .zip(reference_convolve(&sig_r, &h3))
                .map(|(a, b)| a + b)
                .collect();

            // Check ConvolverBank (staggered 4-channel bank) across AVX2/scalar, reset, and clone_fresh.
            let bank_refs = [
                Some(h0.as_slice()),
                Some(h1.as_slice()),
                Some(h2.as_slice()),
                Some(h3.as_slice()),
            ];
            let mut bank = ConvolverBank::from_impulses(&bank_refs, true, 0.0).unwrap();
            let mut cloned_bank = bank.clone_fresh();
            assert!(bank.max_channel_fft_parts() <= MAX_TOTAL_FFT_PARTS);

            // Dirty state across > 1 full Stage-3 period, then reset to verify clean zeroing.
            let mut dirty = vec![0.5_f32; 4_200];
            bank.process_channel_block(0, &mut dirty);
            bank.reset();

            let mut mimo = StereoMatrixConvolver::from_impulses(
                [h0.as_slice(), h1.as_slice(), h2.as_slice(), h3.as_slice()],
                0.0,
            )
            .unwrap();
            assert!(mimo.num_fft_parts() <= MAX_TOTAL_FFT_PARTS);
            let mut dirty_stereo = vec![[0.5_f32, -0.5_f32]; 4_200];
            mimo.process_stereo(&mut dirty_stereo);
            mimo.reset();

            let test_blocks: &[usize] = if taps > 4_096 {
                &[17, 480]
            } else {
                &block_sizes
            };

            for &blk in test_blocks {
                for use_avx2 in [crate::has_avx2_fma(), false] {
                    bank.reset();
                    bank.set_use_avx2(use_avx2);
                    let mut out_bank = vec![0.0_f32; total_frames];
                    out_bank[..signal_len].copy_from_slice(&sig_l);
                    for chunk in out_bank.chunks_mut(blk) {
                        bank.process_channel_block(0, chunk);
                    }
                    for (t, (&actual, &exp)) in out_bank.iter().zip(&expected_s0).enumerate() {
                        let err = (actual - exp).abs();
                        assert!(
                            err < 1e-5,
                            "ConvolverBank taps={taps} blk={blk} avx2={use_avx2} t={t}: actual={actual} expected={exp} err={err}"
                        );
                    }

                    mimo.reset();
                    mimo.set_use_avx2(use_avx2);
                    let mut out_mimo = vec![[0.0_f32; 2]; total_frames];
                    for t in 0..signal_len {
                        out_mimo[t] = [sig_l[t], sig_r[t]];
                    }
                    for chunk in out_mimo.chunks_mut(blk) {
                        mimo.process_stereo(chunk);
                    }
                    for t in 0..expected_mimo_l.len().min(total_frames) {
                        let err_l = (out_mimo[t][0] - expected_mimo_l[t]).abs();
                        let err_r = (out_mimo[t][1] - expected_mimo_r[t]).abs();
                        assert!(
                            err_l < 1e-5 && err_r < 1e-5,
                            "StereoMatrixConvolver taps={taps} blk={blk} avx2={use_avx2} t={t}: actual={:?} expected=({}, {}) err=({err_l}, {err_r})",
                            out_mimo[t],
                            expected_mimo_l[t],
                            expected_mimo_r[t]
                        );
                    }
                }
            }

            // Verify `clone_fresh` produces exact same output as `bank`.
            let mut out_clone = vec![0.0_f32; total_frames];
            out_clone[..signal_len].copy_from_slice(&sig_l);
            cloned_bank.process_channel_block(0, &mut out_clone);
            for (t, (&actual, &exp)) in out_clone.iter().zip(&expected_s0).enumerate() {
                assert!(
                    (actual - exp).abs() < 1e-5,
                    "clone_fresh taps={taps} t={t}: actual={actual} expected={exp}"
                );
            }
        }
    }

    #[test]
    fn stereo_matrix_convolver_benchmark_48000_tap_brir_480_frame_blocks() {
        let brir = make_synthetic_brir([48_000, 48_000, 48_000, 48_000]);
        let ir_slices = [
            brir[0].as_slice(),
            brir[1].as_slice(),
            brir[2].as_slice(),
            brir[3].as_slice(),
        ];
        let bank_refs: [Option<&[f32]>; 4] = ir_slices.map(Some);

        let mut bank = ConvolverBank::from_impulses(&bank_refs, true, 0.0).unwrap();
        let mut mimo = StereoMatrixConvolver::from_impulses(ir_slices, 0.0).unwrap();

        let block_frames = 480usize;
        let warmup_blocks = 20usize;
        let bench_blocks = 200usize;
        let mut template = vec![[0.0_f32; 2]; block_frames];
        for (i, dst) in template.iter_mut().enumerate() {
            let p = i as f32 * 0.019;
            *dst = [0.3 * p.sin(), -0.25 * (p * 1.7).cos()];
        }

        // Warm up both implementations.
        let mut scratch = vec![[0.0_f32; 2]; block_frames];
        for _ in 0..warmup_blocks {
            scratch.copy_from_slice(&template);
            for [l, r] in &mut scratch {
                let a = bank.process_sample(0, *l);
                let b = bank.process_sample(1, *l);
                let c = bank.process_sample(2, *r);
                let d = bank.process_sample(3, *r);
                *l = a + c;
                *r = b + d;
            }
            scratch.copy_from_slice(&template);
            mimo.process_stereo(&mut scratch);
        }

        // Baseline: 4-channel ConvolverBank.
        let mut base_total_us = 0.0_f64;
        let mut base_peak_us = 0.0_f64;
        let mut base_sink = 0.0_f32;
        for _ in 0..bench_blocks {
            scratch.copy_from_slice(&template);
            let t0 = std::time::Instant::now();
            for [l, r] in &mut scratch {
                let a = bank.process_sample(0, *l);
                let b = bank.process_sample(1, *l);
                let c = bank.process_sample(2, *r);
                let d = bank.process_sample(3, *r);
                *l = a + c;
                *r = b + d;
            }
            let us = t0.elapsed().as_secs_f64() * 1e6;
            base_total_us += us;
            base_peak_us = base_peak_us.max(us);
            base_sink += scratch[block_frames - 1][0] + scratch[block_frames - 1][1];
        }
        std::hint::black_box(base_sink);

        // Post-fix: 2x2 MIMO StereoMatrixConvolver.
        let mut mimo_total_us = 0.0_f64;
        let mut mimo_peak_us = 0.0_f64;
        let mut mimo_sink = 0.0_f32;
        for _ in 0..bench_blocks {
            scratch.copy_from_slice(&template);
            let t0 = std::time::Instant::now();
            mimo.process_stereo(&mut scratch);
            let us = t0.elapsed().as_secs_f64() * 1e6;
            mimo_total_us += us;
            mimo_peak_us = mimo_peak_us.max(us);
            mimo_sink += scratch[block_frames - 1][0] + scratch[block_frames - 1][1];
        }
        std::hint::black_box(mimo_sink);

        let base_mean_us = base_total_us / bench_blocks as f64;
        let mimo_mean_us = mimo_total_us / bench_blocks as f64;
        eprintln!(
            "BRIR 48000-tap 480-frame benchmark ({bench_blocks} blocks): \
             baseline(4x SISO) mean={base_mean_us:.2}us peak={base_peak_us:.2}us ffts/s=1500 fdl_bytes={} | \
             mimo(2x2) mean={mimo_mean_us:.2}us peak={mimo_peak_us:.2}us ffts/s=750 fdl_bytes={}",
            bank.total_fdl_bytes(),
            mimo.total_fdl_bytes(),
        );
        assert!(
            mimo_mean_us < 10_000.0,
            "MIMO 480-frame mean latency {mimo_mean_us:.2}us exceeded 10,000us real-time budget"
        );
    }

    #[test]
    fn benchmark_12ch_and_brir_480_frame_blocks() {
        let block_frames = 480usize;
        let warmup_blocks = 20usize;
        let bench_blocks = 200usize;

        for taps in [4_096usize, MAX_CONVOLUTION_TAPS] {
            let num_channels = 12usize;
            let mut ir = vec![0.0_f32; taps];
            ir[0] = 0.5;
            if taps > 64 {
                ir[64] = -0.1;
            }
            if taps > 256 {
                ir[256] = 0.08;
            }
            if taps > 1024 {
                ir[1024] = -0.05;
            }
            if taps > 4096 {
                ir[4096] = 0.03;
            }
            ir[taps - 1] = -0.02;
            let refs: Vec<Option<&[f32]>> =
                (0..num_channels).map(|_| Some(ir.as_slice())).collect();
            let mut bank = ConvolverBank::from_impulses(&refs, true, 0.0).unwrap();

            let mut template = vec![0.0_f32; block_frames];
            for (i, dst) in template.iter_mut().enumerate() {
                *dst = 0.3 * (i as f32 * 0.019).sin();
            }
            let mut buf = vec![0.0_f32; block_frames];

            for _ in 0..warmup_blocks {
                for ch in 0..num_channels {
                    buf.copy_from_slice(&template);
                    bank.process_channel_block(ch, &mut buf);
                }
            }

            let mut total_us = 0.0_f64;
            let mut peak_us = 0.0_f64;
            let mut sink = 0.0_f32;
            for _ in 0..bench_blocks {
                let t0 = std::time::Instant::now();
                for ch in 0..num_channels {
                    buf.copy_from_slice(&template);
                    bank.process_channel_block(ch, &mut buf);
                    sink += buf[block_frames - 1];
                }
                let us = t0.elapsed().as_secs_f64() * 1e6;
                total_us += us;
                peak_us = peak_us.max(us);
            }
            std::hint::black_box(sink);
            let mean_us = total_us / bench_blocks as f64;
            eprintln!(
                "ConvolverBank 12ch {taps}-tap 480-frame ({bench_blocks} blocks): mean={mean_us:.2}us peak={peak_us:.2}us fdl_bytes={}",
                bank.total_fdl_bytes()
            );
            assert!(
                mean_us < 10_000.0,
                "12ch {taps}-tap mean latency {mean_us:.2}us exceeded 10,000us budget"
            );
        }

        for taps in [48_000usize, MAX_CONVOLUTION_TAPS] {
            let brir = make_synthetic_brir([taps, taps, taps, taps]);
            let ir_slices = [
                brir[0].as_slice(),
                brir[1].as_slice(),
                brir[2].as_slice(),
                brir[3].as_slice(),
            ];
            let mut mimo = StereoMatrixConvolver::from_impulses(ir_slices, 0.0).unwrap();

            let mut template = vec![[0.0_f32; 2]; block_frames];
            for (i, dst) in template.iter_mut().enumerate() {
                let p = i as f32 * 0.019;
                *dst = [0.3 * p.sin(), -0.25 * (p * 1.7).cos()];
            }
            let mut scratch = vec![[0.0_f32; 2]; block_frames];

            for use_avx2 in [crate::has_avx2_fma(), false] {
                mimo.reset();
                mimo.set_use_avx2(use_avx2);
                for _ in 0..warmup_blocks {
                    scratch.copy_from_slice(&template);
                    mimo.process_stereo(&mut scratch);
                }

                let mut total_us = 0.0_f64;
                let mut peak_us = 0.0_f64;
                let mut sink = 0.0_f32;
                for _ in 0..bench_blocks {
                    scratch.copy_from_slice(&template);
                    let t0 = std::time::Instant::now();
                    mimo.process_stereo(&mut scratch);
                    let us = t0.elapsed().as_secs_f64() * 1e6;
                    total_us += us;
                    peak_us = peak_us.max(us);
                    sink += scratch[block_frames - 1][0] + scratch[block_frames - 1][1];
                }
                std::hint::black_box(sink);
                let mean_us = total_us / bench_blocks as f64;
                eprintln!(
                    "StereoMatrixConvolver 2x2 {taps}-tap use_avx2={use_avx2} 480-frame ({bench_blocks} blocks): mean={mean_us:.2}us peak={peak_us:.2}us fdl_bytes={}",
                    mimo.total_fdl_bytes()
                );
                assert!(
                    mean_us < 10_000.0,
                    "2x2 {taps}-tap use_avx2={use_avx2} mean latency {mean_us:.2}us exceeded 10,000us budget"
                );
            }
        }
    }
}
