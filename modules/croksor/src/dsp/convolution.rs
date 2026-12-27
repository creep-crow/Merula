//! Zero-latency uniform partitioned overlap-save (UPOLS) multichannel FIR convolver.
//!
//! Architecture:
//! - Control thread reads and validates 48 kHz WAV impulse responses (16/24/32-bit PCM and
//!   32-bit IEEE float, up to 65,536 taps per channel), applies gain, checks finiteness and
//!   L1 norm bounds, and pre-computes partitioned FFT spectra with `rustfft`.
//! - Partition 0 (`h[0..PART_SIZE]`) executes directly in the time domain so algorithmic
//!   latency is strictly 0 samples regardless of the caller's audio block size.
//! - Partitions `1..P` execute via overlap-save FFT (`FFT_SIZE = 2 * PART_SIZE`) using the
//!   conjugate-symmetric half-spectrum (`HALF_BINS = PART_SIZE + 1`) frequency-domain delay line.
//! - Audio thread performs zero heap allocations, zero deallocations, zero file I/O, and
//!   zero mutex waits during `process_frame` and `reset`.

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

/// Partition size `B` (FFT size `N = 2 * B = 512`, half-spectrum bins `N/2 + 1 = 257`).
pub const PART_SIZE: usize = 256;
pub const FFT_SIZE: usize = PART_SIZE * 2;
#[allow(dead_code)]
pub const HALF_BINS: usize = PART_SIZE + 1;
const HALF_PART: usize = PART_SIZE / 2;

#[cfg(target_arch = "x86_64")]
#[inline]
fn has_avx2_fma() -> bool {
    use std::sync::atomic::AtomicU8;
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

#[inline]
fn runtime_avx2_fma() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        has_avx2_fma()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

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

/// 32-byte-aligned split-planar spectrum for bins `0..PART_SIZE` (DC at bin 0 with `im[0] = 0`).
/// Nyquist bin `PART_SIZE` is purely real and stored separately per partition.
#[repr(C, align(32))]
#[derive(Clone, Copy)]
struct SplitSpectrum {
    re: [f32; PART_SIZE],
    im: [f32; PART_SIZE],
}

impl Default for SplitSpectrum {
    fn default() -> Self {
        Self {
            re: [0.0; PART_SIZE],
            im: [0.0; PART_SIZE],
        }
    }
}

#[inline]
fn fdl_mac_one_scalar(acc: &mut SplitSpectrum, x: &SplitSpectrum, h: &SplitSpectrum) {
    for k in 0..PART_SIZE {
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
unsafe fn fdl_mac_one_avx2_fma(acc: &mut SplitSpectrum, x: &SplitSpectrum, h: &SplitSpectrum) {
    use std::arch::x86_64::*;
    let mut k = 0usize;
    unsafe {
        let acc_re = acc.re.as_mut_ptr();
        let acc_im = acc.im.as_mut_ptr();
        let x_re = x.re.as_ptr();
        let x_im = x.im.as_ptr();
        let h_re = h.re.as_ptr();
        let h_im = h.im.as_ptr();
        while k < PART_SIZE {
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
unsafe fn fdl_mac_two_avx2_fma(
    acc: &mut SplitSpectrum,
    x0: &SplitSpectrum,
    h0: &SplitSpectrum,
    x1: &SplitSpectrum,
    h1: &SplitSpectrum,
) {
    use std::arch::x86_64::*;
    let mut k = 0usize;
    unsafe {
        let acc_re = acc.re.as_mut_ptr();
        let acc_im = acc.im.as_mut_ptr();
        let x0_re = x0.re.as_ptr();
        let x0_im = x0.im.as_ptr();
        let h0_re = h0.re.as_ptr();
        let h0_im = h0.im.as_ptr();
        let x1_re = x1.re.as_ptr();
        let x1_im = x1.im.as_ptr();
        let h1_re = h1.re.as_ptr();
        let h1_im = h1.im.as_ptr();
        while k < PART_SIZE {
            let mut ar = _mm256_load_ps(acc_re.add(k));
            let mut ai = _mm256_load_ps(acc_im.add(k));

            let xr0 = _mm256_load_ps(x0_re.add(k));
            let xi0 = _mm256_load_ps(x0_im.add(k));
            let hr0 = _mm256_load_ps(h0_re.add(k));
            let hi0 = _mm256_load_ps(h0_im.add(k));
            ar = _mm256_fmadd_ps(xr0, hr0, ar);
            ar = _mm256_fnmadd_ps(xi0, hi0, ar);
            ai = _mm256_fmadd_ps(xr0, hi0, ai);
            ai = _mm256_fmadd_ps(xi0, hr0, ai);

            let xr1 = _mm256_load_ps(x1_re.add(k));
            let xi1 = _mm256_load_ps(x1_im.add(k));
            let hr1 = _mm256_load_ps(h1_re.add(k));
            let hi1 = _mm256_load_ps(h1_im.add(k));
            ar = _mm256_fmadd_ps(xr1, hr1, ar);
            ar = _mm256_fnmadd_ps(xi1, hi1, ar);
            ai = _mm256_fmadd_ps(xr1, hi1, ai);
            ai = _mm256_fmadd_ps(xi1, hr1, ai);

            _mm256_store_ps(acc_re.add(k), ar);
            _mm256_store_ps(acc_im.add(k), ai);
            k += 8;
        }
    }
}

/// 512-point real FFT/IFFT implemented via 256-point complex `rustfft` plans with
/// even-odd real-to-complex pack/unpack.
struct RealFft512 {
    fft_half: std::sync::Arc<dyn Fft<f32>>,
    ifft_half: std::sync::Arc<dyn Fft<f32>>,
    twiddle_re: Box<[f32; HALF_PART]>,
    twiddle_im: Box<[f32; HALF_PART]>,
}

impl RealFft512 {
    fn new() -> (Self, usize) {
        let mut planner = FftPlanner::<f32>::new();
        let fft_half = planner.plan_fft_forward(PART_SIZE);
        let ifft_half = planner.plan_fft_inverse(PART_SIZE);
        let scratch_len = fft_half
            .get_inplace_scratch_len()
            .max(ifft_half.get_inplace_scratch_len());
        let mut twiddle_re = Box::new([0.0_f32; HALF_PART]);
        let mut twiddle_im = Box::new([0.0_f32; HALF_PART]);
        for k in 0..HALF_PART {
            let angle = (std::f64::consts::TAU * (k as f64)) / (FFT_SIZE as f64);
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

    /// Computes the 512-point real-to-complex forward FFT of `[prev | curr]` into
    /// `out_spec` (bins `0..PART_SIZE`) and returns the real Nyquist bin (`PART_SIZE`).
    #[inline]
    fn forward(
        &self,
        prev: &[f32; PART_SIZE],
        curr: &[f32; PART_SIZE],
        buf: &mut [Complex32; PART_SIZE],
        scratch: &mut [Complex32],
        out_spec: &mut SplitSpectrum,
    ) -> f32 {
        for m in 0..HALF_PART {
            buf[m] = Complex32::new(prev[2 * m], prev[2 * m + 1]);
            buf[HALF_PART + m] = Complex32::new(curr[2 * m], curr[2 * m + 1]);
        }
        self.fft_half.process_with_scratch(buf, scratch);

        let z0 = buf[0];
        out_spec.re[0] = z0.re + z0.im;
        out_spec.im[0] = 0.0;
        let nyquist = z0.re - z0.im;

        for k in 1..HALF_PART {
            let mk = PART_SIZE - k;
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

        let z_mid = buf[HALF_PART];
        out_spec.re[HALF_PART] = z_mid.re;
        out_spec.im[HALF_PART] = -z_mid.im;

        nyquist
    }

    /// Computes the 512-point complex-to-real inverse FFT of `(spec, nyquist)` and writes
    /// the scaled second half `[PART_SIZE..FFT_SIZE]` into `out_tail`.
    #[inline]
    fn inverse_second_half(
        &self,
        spec: &SplitSpectrum,
        nyquist: f32,
        buf: &mut [Complex32; PART_SIZE],
        scratch: &mut [Complex32],
        out_tail: &mut [f32; PART_SIZE],
    ) {
        let dc = spec.re[0];
        buf[0] = Complex32::new(dc + nyquist, dc - nyquist);

        for k in 1..HALF_PART {
            let mk = PART_SIZE - k;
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

        buf[HALF_PART] = Complex32::new(2.0 * spec.re[HALF_PART], -2.0 * spec.im[HALF_PART]);
        self.ifft_half.process_with_scratch(buf, scratch);

        const INV_N: f32 = 1.0 / (FFT_SIZE as f32);
        for m in 0..HALF_PART {
            let z = buf[HALF_PART + m];
            out_tail[2 * m] = z.re * INV_N;
            out_tail[2 * m + 1] = z.im * INV_N;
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

#[derive(Clone, Copy)]
struct SpectrumSet<'a> {
    spectra: &'a [SplitSpectrum],
    nyq: &'a [f32],
}

impl<'a> SpectrumSet<'a> {
    #[inline]
    fn new(spectra: &'a [SplitSpectrum], nyq: &'a [f32]) -> Self {
        debug_assert_eq!(spectra.len(), nyq.len());
        Self { spectra, nyq }
    }

    #[inline]
    fn len(self) -> usize {
        self.spectra.len()
    }
}

struct AccumTarget<'a> {
    spec: &'a mut SplitSpectrum,
    nyq: &'a mut f32,
}

#[inline]
fn accumulate_single_path(
    accum: &mut AccumTarget<'_>,
    fdl: SpectrumSet<'_>,
    part: SpectrumSet<'_>,
    mut slot: usize,
    mut p: usize,
    use_avx2: bool,
) {
    let fdl_len = fdl.len();
    let num_parts = part.len();
    debug_assert!(num_parts <= fdl_len);

    #[cfg(target_arch = "x86_64")]
    if use_avx2 {
        while p + 1 < num_parts {
            let slot0 = slot;
            let slot1 = if slot0 == 0 { fdl_len - 1 } else { slot0 - 1 };
            *accum.nyq += fdl.nyq[slot0] * part.nyq[p] + fdl.nyq[slot1] * part.nyq[p + 1];
            // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
            unsafe {
                fdl_mac_two_avx2_fma(
                    accum.spec,
                    &fdl.spectra[slot0],
                    &part.spectra[p],
                    &fdl.spectra[slot1],
                    &part.spectra[p + 1],
                );
            }
            slot = if slot1 == 0 { fdl_len - 1 } else { slot1 - 1 };
            p += 2;
        }
        if p < num_parts {
            *accum.nyq += fdl.nyq[slot] * part.nyq[p];
            // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
            unsafe {
                fdl_mac_one_avx2_fma(accum.spec, &fdl.spectra[slot], &part.spectra[p]);
            }
        }
        return;
    }

    #[cfg(not(target_arch = "x86_64"))]
    let _ = use_avx2;

    while p < num_parts {
        *accum.nyq += fdl.nyq[slot] * part.nyq[p];
        fdl_mac_one_scalar(accum.spec, &fdl.spectra[slot], &part.spectra[p]);
        slot = if slot == 0 { fdl_len - 1 } else { slot - 1 };
        p += 1;
    }
}

/// Accumulates one shared input FDL into both left and right ear output spectra,
/// keeping each FDL partition pair hot in L1 cache across both ear filter sets.
#[inline]
fn accumulate_input_to_stereo_outputs(
    accum_l: &mut AccumTarget<'_>,
    accum_r: &mut AccumTarget<'_>,
    fdl: SpectrumSet<'_>,
    part_l: SpectrumSet<'_>,
    part_r: SpectrumSet<'_>,
    cur_slot: usize,
    use_avx2: bool,
) {
    let fdl_len = fdl.len();
    let shared_parts = part_l.len().min(part_r.len());
    let mut slot = cur_slot;
    let mut p = 0usize;

    #[cfg(target_arch = "x86_64")]
    if use_avx2 {
        while p + 1 < shared_parts {
            let slot0 = slot;
            let slot1 = if slot0 == 0 { fdl_len - 1 } else { slot0 - 1 };
            let f0 = &fdl.spectra[slot0];
            let f1 = &fdl.spectra[slot1];
            let nyq0 = fdl.nyq[slot0];
            let nyq1 = fdl.nyq[slot1];
            *accum_l.nyq += nyq0 * part_l.nyq[p] + nyq1 * part_l.nyq[p + 1];
            *accum_r.nyq += nyq0 * part_r.nyq[p] + nyq1 * part_r.nyq[p + 1];
            // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
            unsafe {
                fdl_mac_two_avx2_fma(
                    accum_l.spec,
                    f0,
                    &part_l.spectra[p],
                    f1,
                    &part_l.spectra[p + 1],
                );
                fdl_mac_two_avx2_fma(
                    accum_r.spec,
                    f0,
                    &part_r.spectra[p],
                    f1,
                    &part_r.spectra[p + 1],
                );
            }
            slot = if slot1 == 0 { fdl_len - 1 } else { slot1 - 1 };
            p += 2;
        }
        if p < shared_parts {
            let f0 = &fdl.spectra[slot];
            let nyq0 = fdl.nyq[slot];
            *accum_l.nyq += nyq0 * part_l.nyq[p];
            *accum_r.nyq += nyq0 * part_r.nyq[p];
            // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
            unsafe {
                fdl_mac_one_avx2_fma(accum_l.spec, f0, &part_l.spectra[p]);
                fdl_mac_one_avx2_fma(accum_r.spec, f0, &part_r.spectra[p]);
            }
            slot = if slot == 0 { fdl_len - 1 } else { slot - 1 };
        }
    } else {
        while p < shared_parts {
            let f0 = &fdl.spectra[slot];
            let nyq0 = fdl.nyq[slot];
            *accum_l.nyq += nyq0 * part_l.nyq[p];
            *accum_r.nyq += nyq0 * part_r.nyq[p];
            fdl_mac_one_scalar(accum_l.spec, f0, &part_l.spectra[p]);
            fdl_mac_one_scalar(accum_r.spec, f0, &part_r.spectra[p]);
            slot = if slot == 0 { fdl_len - 1 } else { slot - 1 };
            p += 1;
        }
    }

    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = use_avx2;
        while p < shared_parts {
            let f0 = &fdl.spectra[slot];
            let nyq0 = fdl.nyq[slot];
            *accum_l.nyq += nyq0 * part_l.nyq[p];
            *accum_r.nyq += nyq0 * part_r.nyq[p];
            fdl_mac_one_scalar(accum_l.spec, f0, &part_l.spectra[p]);
            fdl_mac_one_scalar(accum_r.spec, f0, &part_r.spectra[p]);
            slot = if slot == 0 { fdl_len - 1 } else { slot - 1 };
            p += 1;
        }
    }

    if part_l.len() > shared_parts {
        accumulate_single_path(accum_l, fdl, part_l, slot, shared_parts, use_avx2);
    } else if part_r.len() > shared_parts {
        accumulate_single_path(accum_r, fdl, part_r, slot, shared_parts, use_avx2);
    }
}

/// Per-channel zero-latency partitioned FFT convolver state.
struct ChannelConvolver {
    active: bool,
    taps: usize,
    /// Reversed direct time-domain head taps `h[head_len - 1 - i]` for `i in 0..head_len`.
    head_taps_rev: [f32; PART_SIZE],
    head_len: usize,
    /// Mirrored circular time-domain input history (`PART_SIZE * 2`) so the `head_len`
    /// newest samples always form one contiguous ascending slice.
    head_ring: [f32; PART_SIZE * 2],
    head_pos: usize,
    /// Frequency-domain filter partitions `H[1..=num_fft_parts]`, stored in split-planar
    /// form for bins `0..PART_SIZE` plus a separate real Nyquist value per partition.
    num_fft_parts: usize,
    part_spectra: Vec<SplitSpectrum>,
    part_nyq: Vec<f32>,
    /// Frequency-domain delay line (FDL): `num_fft_parts` split-planar slots + Nyquist bins.
    fdl: Vec<SplitSpectrum>,
    fdl_nyq: Vec<f32>,
    fdl_pos: usize,
    /// Previous and current `PART_SIZE` input blocks for overlap-save FFT.
    prev_block: [f32; PART_SIZE],
    curr_block: [f32; PART_SIZE],
    /// Staggered initial FFT block phase `(ch * PART_SIZE) / num_channels` restored on `reset`.
    initial_block_pos: usize,
    block_pos: usize,
    /// Pre-computed tail contribution from partitions `1..=num_fft_parts` for the current block.
    fft_tail_out: [f32; PART_SIZE],
}

impl ChannelConvolver {
    fn bypass() -> Self {
        Self {
            active: false,
            taps: 0,
            head_taps_rev: [0.0; PART_SIZE],
            head_len: 0,
            head_ring: [0.0; PART_SIZE * 2],
            head_pos: 0,
            num_fft_parts: 0,
            part_spectra: Vec::new(),
            part_nyq: Vec::new(),
            fdl: Vec::new(),
            fdl_nyq: Vec::new(),
            fdl_pos: 0,
            prev_block: [0.0; PART_SIZE],
            curr_block: [0.0; PART_SIZE],
            initial_block_pos: 0,
            block_pos: 0,
            fft_tail_out: [0.0; PART_SIZE],
        }
    }

    fn from_impulse(
        ir: &[f32],
        gain_linear: f64,
        initial_block_pos: usize,
        real_fft: &RealFft512,
        fft_buf: &mut [Complex32; PART_SIZE],
        scratch: &mut [Complex32],
    ) -> Result<Self, ConvolutionError> {
        validate_impulse(ir, gain_linear)?;

        let taps = ir.len();
        let head_len = taps.min(PART_SIZE);
        let mut head_taps_rev = [0.0_f32; PART_SIZE];
        for (k, &src) in ir[..head_len].iter().enumerate() {
            head_taps_rev[head_len - 1 - k] = (src as f64 * gain_linear) as f32;
        }

        let tail_taps = taps.saturating_sub(PART_SIZE);
        let num_fft_parts = tail_taps.div_ceil(PART_SIZE);
        let mut part_spectra = vec![SplitSpectrum::default(); num_fft_parts];
        let mut part_nyq = vec![0.0_f32; num_fft_parts];
        let zeros = [0.0_f32; PART_SIZE];
        let mut part_time = [0.0_f32; PART_SIZE];

        for p in 0..num_fft_parts {
            part_time.fill(0.0);
            let start = (p + 1) * PART_SIZE;
            let end = (start + PART_SIZE).min(taps);
            for (i, &src) in ir[start..end].iter().enumerate() {
                part_time[i] = (src as f64 * gain_linear) as f32;
            }
            part_nyq[p] =
                real_fft.forward(&part_time, &zeros, fft_buf, scratch, &mut part_spectra[p]);
        }

        let staggered_pos = initial_block_pos % PART_SIZE;
        Ok(Self {
            active: true,
            taps,
            head_taps_rev,
            head_len,
            head_ring: [0.0; PART_SIZE * 2],
            head_pos: 0,
            num_fft_parts,
            part_spectra,
            part_nyq,
            fdl: vec![SplitSpectrum::default(); num_fft_parts],
            fdl_nyq: vec![0.0; num_fft_parts],
            fdl_pos: 0,
            prev_block: [0.0; PART_SIZE],
            curr_block: [0.0; PART_SIZE],
            initial_block_pos: staggered_pos,
            block_pos: staggered_pos,
            fft_tail_out: [0.0; PART_SIZE],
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
            head_ring: [0.0; PART_SIZE * 2],
            head_pos: 0,
            num_fft_parts: self.num_fft_parts,
            part_spectra: self.part_spectra.clone(),
            part_nyq: self.part_nyq.clone(),
            fdl: vec![SplitSpectrum::default(); self.num_fft_parts],
            fdl_nyq: vec![0.0; self.num_fft_parts],
            fdl_pos: 0,
            prev_block: [0.0; PART_SIZE],
            curr_block: [0.0; PART_SIZE],
            initial_block_pos: self.initial_block_pos,
            block_pos: self.initial_block_pos,
            fft_tail_out: [0.0; PART_SIZE],
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.head_ring.fill(0.0);
        self.head_pos = 0;
        self.fdl.fill(SplitSpectrum::default());
        self.fdl_nyq.fill(0.0);
        self.fdl_pos = 0;
        self.prev_block.fill(0.0);
        self.curr_block.fill(0.0);
        self.block_pos = self.initial_block_pos;
        self.fft_tail_out.fill(0.0);
    }

    #[inline]
    fn process_sample(
        &mut self,
        input: f32,
        real_fft: &RealFft512,
        fft_buf: &mut [Complex32; PART_SIZE],
        accum: &mut SplitSpectrum,
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) -> f32 {
        if !self.active {
            return input;
        }

        // 1. Direct time-domain convolution for partition 0 (h[0..head_len]) using mirrored ring.
        let pos = self.head_pos;
        self.head_ring[pos] = input;
        self.head_ring[pos + PART_SIZE] = input;
        let start = pos + PART_SIZE + 1 - self.head_len;
        let sum = dot_product(
            &self.head_ring[start..start + self.head_len],
            &self.head_taps_rev[..self.head_len],
            use_avx2,
        );
        self.head_pos = (pos + 1) & (PART_SIZE - 1);

        if self.num_fft_parts == 0 {
            return sum;
        }

        // 2. Add pre-computed FFT tail contribution for this sample.
        let out = sum + self.fft_tail_out[self.block_pos];

        // 3. Collect input for next overlap-save FFT partition boundary.
        self.curr_block[self.block_pos] = input;
        self.block_pos += 1;

        if self.block_pos == PART_SIZE {
            self.block_pos = 0;
            self.advance_fft_block(real_fft, fft_buf, accum, scratch, use_avx2);
        }

        out
    }

    #[inline]
    fn process_block(
        &mut self,
        samples: &mut [f32],
        real_fft: &RealFft512,
        fft_buf: &mut [Complex32; PART_SIZE],
        accum: &mut SplitSpectrum,
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) {
        if !self.active {
            return;
        }
        let head_len = self.head_len;
        let has_tail = self.num_fft_parts > 0;
        let mut pos = self.head_pos;
        if !has_tail {
            for sample in samples.iter_mut() {
                let input = *sample;
                self.head_ring[pos] = input;
                self.head_ring[pos + PART_SIZE] = input;
                let start = pos + PART_SIZE + 1 - head_len;
                *sample = dot_product(
                    &self.head_ring[start..start + head_len],
                    &self.head_taps_rev[..head_len],
                    use_avx2,
                );
                pos = (pos + 1) & (PART_SIZE - 1);
            }
            self.head_pos = pos;
            return;
        }

        for sample in samples.iter_mut() {
            let input = *sample;
            self.head_ring[pos] = input;
            self.head_ring[pos + PART_SIZE] = input;
            let start = pos + PART_SIZE + 1 - head_len;
            let sum = dot_product(
                &self.head_ring[start..start + head_len],
                &self.head_taps_rev[..head_len],
                use_avx2,
            );
            pos = (pos + 1) & (PART_SIZE - 1);

            let bp = self.block_pos;
            *sample = sum + self.fft_tail_out[bp];
            self.curr_block[bp] = input;
            self.block_pos = bp + 1;

            if self.block_pos == PART_SIZE {
                self.block_pos = 0;
                self.advance_fft_block(real_fft, fft_buf, accum, scratch, use_avx2);
            }
        }
        self.head_pos = pos;
    }

    #[inline]
    fn advance_fft_block(
        &mut self,
        real_fft: &RealFft512,
        fft_buf: &mut [Complex32; PART_SIZE],
        accum: &mut SplitSpectrum,
        scratch: &mut [Complex32],
        use_avx2: bool,
    ) {
        // Forward 512-point real FFT of [prev_block | curr_block] into current FDL slot.
        let cur_slot = self.fdl_pos;
        self.fdl_nyq[cur_slot] = real_fft.forward(
            &self.prev_block,
            &self.curr_block,
            fft_buf,
            scratch,
            &mut self.fdl[cur_slot],
        );
        self.prev_block.copy_from_slice(&self.curr_block);

        // Multiply-accumulate across all FFT partitions in split-planar form.
        accum.re.fill(0.0);
        accum.im.fill(0.0);
        let mut accum_nyq = 0.0_f32;
        let num_parts = self.num_fft_parts;
        let mut slot = cur_slot;
        let mut p = 0usize;

        #[cfg(target_arch = "x86_64")]
        if use_avx2 {
            while p + 1 < num_parts {
                let slot0 = slot;
                let slot1 = if slot0 == 0 { num_parts - 1 } else { slot0 - 1 };
                accum_nyq += self.fdl_nyq[slot0] * self.part_nyq[p]
                    + self.fdl_nyq[slot1] * self.part_nyq[p + 1];
                // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
                unsafe {
                    fdl_mac_two_avx2_fma(
                        accum,
                        &self.fdl[slot0],
                        &self.part_spectra[p],
                        &self.fdl[slot1],
                        &self.part_spectra[p + 1],
                    );
                }
                slot = if slot1 == 0 { num_parts - 1 } else { slot1 - 1 };
                p += 2;
            }
            if p < num_parts {
                accum_nyq += self.fdl_nyq[slot] * self.part_nyq[p];
                // SAFETY: `use_avx2` is only true when AVX2 and FMA were detected at runtime.
                unsafe {
                    fdl_mac_one_avx2_fma(accum, &self.fdl[slot], &self.part_spectra[p]);
                }
            }
        } else {
            while p < num_parts {
                accum_nyq += self.fdl_nyq[slot] * self.part_nyq[p];
                fdl_mac_one_scalar(accum, &self.fdl[slot], &self.part_spectra[p]);
                slot = if slot == 0 { num_parts - 1 } else { slot - 1 };
                p += 1;
            }
        }

        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = use_avx2;
            while p < num_parts {
                accum_nyq += self.fdl_nyq[slot] * self.part_nyq[p];
                fdl_mac_one_scalar(accum, &self.fdl[slot], &self.part_spectra[p]);
                slot = if slot == 0 { num_parts - 1 } else { slot - 1 };
                p += 1;
            }
        }

        self.fdl_pos += 1;
        if self.fdl_pos == num_parts {
            self.fdl_pos = 0;
        }

        // Inverse 512-point complex-to-real FFT and extract scaled second half [PART_SIZE..FFT_SIZE].
        real_fft.inverse_second_half(accum, accum_nyq, fft_buf, scratch, &mut self.fft_tail_out);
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

/// Complete multichannel partitioned FFT convolver bank, constructed on the control thread.
pub struct ConvolverBank {
    channels: Vec<ChannelConvolver>,
    real_fft: RealFft512,
    fft_buf: Box<[Complex32; PART_SIZE]>,
    accum: Box<SplitSpectrum>,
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
        let gain_linear = 10.0_f64.powf(gain_db / 20.0);
        let (real_fft, scratch_len) = RealFft512::new();
        let mut fft_buf = Box::new([Complex32::default(); PART_SIZE]);
        let mut scratch = vec![Complex32::default(); scratch_len];

        let mut hasher = ImpulseHasher::new();
        let num_channels = impulses.len();
        hasher.write_u64(num_channels as u64);

        let mut channels = Vec::with_capacity(num_channels);
        let mut max_taps = 0usize;
        for (ch_idx, maybe_ir) in impulses.iter().enumerate() {
            let initial_block_pos = (ch_idx * PART_SIZE) / num_channels;
            match maybe_ir {
                Some(ir) => {
                    let ch = ChannelConvolver::from_impulse(
                        ir,
                        gain_linear,
                        initial_block_pos,
                        &real_fft,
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
            real_fft,
            fft_buf,
            accum: Box::new(SplitSpectrum::default()),
            scratch,
            use_avx2: runtime_avx2_fma(),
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
            real_fft: self.real_fft.clone_plans(),
            fft_buf: Box::new([Complex32::default(); PART_SIZE]),
            accum: Box::new(SplitSpectrum::default()),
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
            &self.real_fft,
            &mut self.fft_buf,
            &mut self.accum,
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
            &self.real_fft,
            &mut self.fft_buf,
            &mut self.accum,
            &mut self.scratch,
            self.use_avx2,
        );
    }

    #[cfg(test)]
    fn set_use_avx2(&mut self, enabled: bool) {
        self.use_avx2 = enabled;
    }

    #[cfg(test)]
    fn total_fdl_bytes(&self) -> usize {
        self.channels
            .iter()
            .map(|ch| {
                ch.fdl.len() * std::mem::size_of::<SplitSpectrum>()
                    + ch.fdl_nyq.len() * std::mem::size_of::<f32>()
            })
            .sum()
    }
}

/// Dedicated 2-input, 2-output zero-latency UPOLS matrix convolver for measured
/// stereo BRIR sets (`[LL, LR, RL, RR]`).
///
/// Shares two input time-domain head rings and two input FDLs (L and R),
/// accumulates `Y_L = X_L * H_LL + X_R * H_RL` and `Y_R = X_L * H_LR + X_R * H_RR`
/// in the frequency domain, and executes 2 forward + 2 inverse 512-point real FFTs
/// per 256-frame partition boundary.
pub struct StereoMatrixConvolver {
    max_taps: usize,
    /// Reversed direct time-domain head taps for `[LL, LR, RL, RR]`.
    head_taps_rev: [[f32; PART_SIZE]; 4],
    head_len: [usize; 4],
    /// Mirrored circular time-domain input history for L and R inputs.
    head_ring_l: [f32; PART_SIZE * 2],
    head_ring_r: [f32; PART_SIZE * 2],
    head_pos: usize,
    /// Maximum number of FFT tail partitions across all 4 matrix paths.
    num_fft_parts: usize,
    /// Precomputed filter partition spectra `[H_LL, H_LR, H_RL, H_RR]`.
    part_spectra: [Vec<SplitSpectrum>; 4],
    part_nyq: [Vec<f32>; 4],
    /// Shared input FDLs for L and R (`num_fft_parts` slots each).
    fdl_l: Vec<SplitSpectrum>,
    fdl_nyq_l: Vec<f32>,
    fdl_r: Vec<SplitSpectrum>,
    fdl_nyq_r: Vec<f32>,
    fdl_pos: usize,
    /// Previous and current `PART_SIZE` input blocks for overlap-save FFT.
    prev_block_l: [f32; PART_SIZE],
    curr_block_l: [f32; PART_SIZE],
    prev_block_r: [f32; PART_SIZE],
    curr_block_r: [f32; PART_SIZE],
    /// Shared aligned partition boundary counter for both L and R inputs.
    block_pos: usize,
    /// Pre-computed tail contributions for L and R ears for the current block.
    fft_tail_out_l: [f32; PART_SIZE],
    fft_tail_out_r: [f32; PART_SIZE],
    real_fft: RealFft512,
    fft_buf: Box<[Complex32; PART_SIZE]>,
    accum_l: Box<SplitSpectrum>,
    accum_r: Box<SplitSpectrum>,
    scratch: Vec<Complex32>,
    use_avx2: bool,
    #[cfg(test)]
    fft_exec_count: u64,
}

impl StereoMatrixConvolver {
    /// Builds a 2x2 MIMO zero-latency UPOLS convolver from four impulse slices
    /// ordered `[LL, LR, RL, RR]` on the control thread.
    pub fn from_impulses(impulses: [&[f32]; 4], gain_db: f64) -> Result<Self, ConvolutionError> {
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
        let gain_linear = 10.0_f64.powf(gain_db / 20.0);
        for ir in impulses {
            validate_impulse(ir, gain_linear)?;
        }

        let (real_fft, scratch_len) = RealFft512::new();
        let mut fft_buf = Box::new([Complex32::default(); PART_SIZE]);
        let mut scratch = vec![Complex32::default(); scratch_len];

        let mut max_taps = 0usize;
        let mut head_taps_rev = [[0.0_f32; PART_SIZE]; 4];
        let mut head_len = [0usize; 4];
        let mut part_spectra: [Vec<SplitSpectrum>; 4] = std::array::from_fn(|_| Vec::new());
        let mut part_nyq: [Vec<f32>; 4] = std::array::from_fn(|_| Vec::new());
        let zeros = [0.0_f32; PART_SIZE];
        let mut part_time = [0.0_f32; PART_SIZE];

        for (idx, ir) in impulses.into_iter().enumerate() {
            let taps = ir.len();
            max_taps = max_taps.max(taps);

            let hlen = taps.min(PART_SIZE);
            head_len[idx] = hlen;
            for (k, &src) in ir[..hlen].iter().enumerate() {
                head_taps_rev[idx][hlen - 1 - k] = (src as f64 * gain_linear) as f32;
            }

            let tail_taps = taps.saturating_sub(PART_SIZE);
            let path_parts = tail_taps.div_ceil(PART_SIZE);
            let mut spectra = vec![SplitSpectrum::default(); path_parts];
            let mut nyq = vec![0.0_f32; path_parts];
            for p in 0..path_parts {
                part_time.fill(0.0);
                let start = (p + 1) * PART_SIZE;
                let end = (start + PART_SIZE).min(taps);
                for (i, &src) in ir[start..end].iter().enumerate() {
                    part_time[i] = (src as f64 * gain_linear) as f32;
                }
                nyq[p] = real_fft.forward(
                    &part_time,
                    &zeros,
                    &mut fft_buf,
                    &mut scratch,
                    &mut spectra[p],
                );
            }
            part_spectra[idx] = spectra;
            part_nyq[idx] = nyq;
        }

        let num_fft_parts = max_taps.saturating_sub(PART_SIZE).div_ceil(PART_SIZE);

        Ok(Self {
            max_taps,
            head_taps_rev,
            head_len,
            head_ring_l: [0.0; PART_SIZE * 2],
            head_ring_r: [0.0; PART_SIZE * 2],
            head_pos: 0,
            num_fft_parts,
            part_spectra,
            part_nyq,
            fdl_l: vec![SplitSpectrum::default(); num_fft_parts],
            fdl_nyq_l: vec![0.0; num_fft_parts],
            fdl_r: vec![SplitSpectrum::default(); num_fft_parts],
            fdl_nyq_r: vec![0.0; num_fft_parts],
            fdl_pos: 0,
            prev_block_l: [0.0; PART_SIZE],
            curr_block_l: [0.0; PART_SIZE],
            prev_block_r: [0.0; PART_SIZE],
            curr_block_r: [0.0; PART_SIZE],
            block_pos: 0,
            fft_tail_out_l: [0.0; PART_SIZE],
            fft_tail_out_r: [0.0; PART_SIZE],
            real_fft,
            fft_buf,
            accum_l: Box::new(SplitSpectrum::default()),
            accum_r: Box::new(SplitSpectrum::default()),
            scratch,
            use_avx2: runtime_avx2_fma(),
            #[cfg(test)]
            fft_exec_count: 0,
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
        self.fdl_l.fill(SplitSpectrum::default());
        self.fdl_nyq_l.fill(0.0);
        self.fdl_r.fill(SplitSpectrum::default());
        self.fdl_nyq_r.fill(0.0);
        self.fdl_pos = 0;
        self.prev_block_l.fill(0.0);
        self.curr_block_l.fill(0.0);
        self.prev_block_r.fill(0.0);
        self.curr_block_r.fill(0.0);
        self.block_pos = 0;
        self.fft_tail_out_l.fill(0.0);
        self.fft_tail_out_r.fill(0.0);
    }

    /// Processes an arbitrary-length slice of stereo `[L, R]` frames in place with
    /// zero heap allocations, zero deallocations, zero file I/O, and zero locks.
    #[inline]
    pub fn process_stereo(&mut self, stereo: &mut [[f32; 2]]) {
        let [len_ll, len_lr, len_rl, len_rr] = self.head_len;
        let use_avx2 = self.use_avx2;
        let mut pos = self.head_pos;

        if self.num_fft_parts == 0 {
            for [l, r] in stereo {
                let in_l = *l;
                let in_r = *r;
                self.head_ring_l[pos] = in_l;
                self.head_ring_l[pos + PART_SIZE] = in_l;
                self.head_ring_r[pos] = in_r;
                self.head_ring_r[pos + PART_SIZE] = in_r;

                let base = pos + PART_SIZE + 1;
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
                pos = (pos + 1) & (PART_SIZE - 1);
            }
            self.head_pos = pos;
            return;
        }

        for [l, r] in stereo {
            let in_l = *l;
            let in_r = *r;
            self.head_ring_l[pos] = in_l;
            self.head_ring_l[pos + PART_SIZE] = in_l;
            self.head_ring_r[pos] = in_r;
            self.head_ring_r[pos + PART_SIZE] = in_r;

            let base = pos + PART_SIZE + 1;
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

            pos = (pos + 1) & (PART_SIZE - 1);

            let bp = self.block_pos;
            *l = (ll + rl) + self.fft_tail_out_l[bp];
            *r = (lr + rr) + self.fft_tail_out_r[bp];

            self.curr_block_l[bp] = in_l;
            self.curr_block_r[bp] = in_r;
            self.block_pos = bp + 1;

            if self.block_pos == PART_SIZE {
                self.block_pos = 0;
                self.advance_fft_block();
            }
        }
        self.head_pos = pos;
    }

    #[inline(never)]
    fn advance_fft_block(&mut self) {
        let cur_slot = self.fdl_pos;

        // 1. Two forward 512-point real FFTs (L and R) into shared input FDLs.
        self.fdl_nyq_l[cur_slot] = self.real_fft.forward(
            &self.prev_block_l,
            &self.curr_block_l,
            &mut self.fft_buf,
            &mut self.scratch,
            &mut self.fdl_l[cur_slot],
        );
        self.prev_block_l.copy_from_slice(&self.curr_block_l);

        self.fdl_nyq_r[cur_slot] = self.real_fft.forward(
            &self.prev_block_r,
            &self.curr_block_r,
            &mut self.fft_buf,
            &mut self.scratch,
            &mut self.fdl_r[cur_slot],
        );
        self.prev_block_r.copy_from_slice(&self.curr_block_r);

        // 2. Accumulate Y_L = X_L * H_LL + X_R * H_RL and Y_R = X_L * H_LR + X_R * H_RR.
        self.accum_l.re.fill(0.0);
        self.accum_l.im.fill(0.0);
        self.accum_r.re.fill(0.0);
        self.accum_r.im.fill(0.0);
        let mut accum_nyq_l = 0.0_f32;
        let mut accum_nyq_r = 0.0_f32;

        let mut accum_l = AccumTarget {
            spec: &mut self.accum_l,
            nyq: &mut accum_nyq_l,
        };
        let mut accum_r = AccumTarget {
            spec: &mut self.accum_r,
            nyq: &mut accum_nyq_r,
        };

        accumulate_input_to_stereo_outputs(
            &mut accum_l,
            &mut accum_r,
            SpectrumSet::new(&self.fdl_l, &self.fdl_nyq_l),
            SpectrumSet::new(&self.part_spectra[0], &self.part_nyq[0]),
            SpectrumSet::new(&self.part_spectra[1], &self.part_nyq[1]),
            cur_slot,
            self.use_avx2,
        );

        accumulate_input_to_stereo_outputs(
            &mut accum_l,
            &mut accum_r,
            SpectrumSet::new(&self.fdl_r, &self.fdl_nyq_r),
            SpectrumSet::new(&self.part_spectra[2], &self.part_nyq[2]),
            SpectrumSet::new(&self.part_spectra[3], &self.part_nyq[3]),
            cur_slot,
            self.use_avx2,
        );

        self.fdl_pos += 1;
        if self.fdl_pos == self.num_fft_parts {
            self.fdl_pos = 0;
        }

        // 3. Two inverse 512-point complex-to-real FFTs (left ear and right ear).
        self.real_fft.inverse_second_half(
            &self.accum_l,
            accum_nyq_l,
            &mut self.fft_buf,
            &mut self.scratch,
            &mut self.fft_tail_out_l,
        );
        self.real_fft.inverse_second_half(
            &self.accum_r,
            accum_nyq_r,
            &mut self.fft_buf,
            &mut self.scratch,
            &mut self.fft_tail_out_r,
        );

        #[cfg(test)]
        {
            self.fft_exec_count += 4;
        }
    }

    #[cfg(test)]
    fn set_use_avx2(&mut self, enabled: bool) {
        self.use_avx2 = enabled;
    }

    #[cfg(test)]
    fn num_fft_parts(&self) -> usize {
        self.num_fft_parts
    }

    #[cfg(test)]
    fn fdl_slot_count(&self) -> usize {
        debug_assert_eq!(self.fdl_l.len(), self.fdl_nyq_l.len());
        debug_assert_eq!(self.fdl_r.len(), self.fdl_nyq_r.len());
        self.fdl_l.len() + self.fdl_r.len()
    }

    #[cfg(test)]
    fn total_fdl_bytes(&self) -> usize {
        (self.fdl_l.len() + self.fdl_r.len()) * std::mem::size_of::<SplitSpectrum>()
            + (self.fdl_nyq_l.len() + self.fdl_nyq_r.len()) * std::mem::size_of::<f32>()
    }

    #[cfg(test)]
    fn fft_exec_count(&self) -> u64 {
        self.fft_exec_count
    }

    #[cfg(test)]
    fn reset_fft_exec_count(&mut self) {
        self.fft_exec_count = 0;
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

            let out_avx = run_pass(&mut short_bank, runtime_avx2_fma(), false);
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
            for use_avx2 in [runtime_avx2_fma(), false] {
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

        // 48,000 taps => (48,000 - 256) / 256 = 187 FFT partitions.
        assert_eq!(mimo.num_fft_parts(), 187);
        assert_eq!(mimo.fdl_slot_count(), 2 * mimo.num_fft_parts());
        assert_eq!(bank.total_fdl_bytes(), 1_534_896);
        assert_eq!(mimo.total_fdl_bytes(), 767_448);
        assert_eq!(mimo.total_fdl_bytes() * 2, bank.total_fdl_bytes());

        // Process exactly 1 second (48,000 frames = 187.5 blocks of 256 frames, or 187 boundaries).
        // Verify 4 FFTs per 256-frame block (750 FFTs/s vs 1,500 FFTs/s for 4x SISO).
        mimo.reset_fft_exec_count();
        let mut one_block = vec![[0.1_f32, -0.1_f32]; PART_SIZE];
        mimo.process_stereo(&mut one_block);
        assert_eq!(mimo.fft_exec_count(), 4);

        // Over 48,000 * 2 = 96,000 frames (2.0 s = 375 partition boundaries):
        // 375 * 4 = 1,500 FFTs in 2.0 s => 750 FFTs/s.
        mimo.reset();
        mimo.reset_fft_exec_count();
        let mut two_sec = vec![[0.05_f32, -0.05_f32]; CONVOLUTION_SAMPLE_RATE as usize * 2];
        mimo.process_stereo(&mut two_sec);
        assert_eq!(mimo.fft_exec_count(), 1_500);
        let ffts_per_sec = mimo.fft_exec_count() / 2;
        assert_eq!(ffts_per_sec, 750);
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
}
