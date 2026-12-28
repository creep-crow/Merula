//! Path C room externalization engine:
//! - 6-wall first-order Scattering Delay Network (SDN) early engine (0–50 ms)
//!   with 1/(d_sw + d_wl) path attenuation, 2nd-order isotropic scattering,
//!   control-thread minimum-phase wall absorption IIRs, 3rd-order Thiran
//!   fractional delays, and 3DoF/6DoF head-tracked binaural rendering.
//! - 8-line, 4-stage cascaded paraunitary Scattering-FDN late diffuse tail
//!   (beyond 50 ms) with fixed orthogonal scattering matrices, ms-scaled
//!   coprime delays, and frequency-dependent minimum-phase damping.
//! - 1,500 pulses/s Binaural Dark Velvet Noise (DVN) decorrelator with
//!   stratified uniform interaural jitter in [-d/c, +d/c] and a single real
//!   Nyquist bin, crossfaded from early reflections around mixing time t_m.
//!
//! Clean-room Apache-2.0 implementation. A measured room can instead be
//! supplied by the host's partitioned convolver via `MeasuredRoom`.

use crate::{
    BedChannel, HeadPose, HybridSpatialConfig, RoomReverbEngine, SAMPLE_RATE_HZ, STATE_FLOOR,
    SceneFrame,
    direct_path::{REFERENCE_DELAY, thiran},
    flush_pcm,
    mixer::{FADE, Ramp},
    spherical,
};
use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::atomic::{AtomicU64, Ordering};

pub trait MeasuredRoom: Send {
    fn reset(&mut self);
    fn tail_frames(&self) -> usize;
    fn process(&mut self, stereo: &mut [[f32; 2]]);
}

const FS: f32 = SAMPLE_RATE_HZ as f32;
const SPEED_OF_SOUND_M_S: f32 = 343.0;
const FLOOR_BITS: u32 = STATE_FLOOR.to_bits();

// 6-wall SDN constants.
const WALLS: usize = 6;
/// Wall excitation ring length (341 ms at 48 kHz), comfortably covers 30 m rooms.
const WALL_RING: usize = 16_384;
const WALL_RING_MASK: usize = WALL_RING - 1;
/// Wall-to-listener delay line length (170 ms at 48 kHz), covers 30 m half-room + ITD.
const LISTENER_RING: usize = 8_192;
const LISTENER_RING_MASK: usize = LISTENER_RING - 1;
/// Inter-wall waveguide delay ring for 2nd-order isotropic scattering.
const SCATTER_RING: usize = 8_192;
const SCATTER_RING_MASK: usize = SCATTER_RING - 1;
/// Minimum Thiran 3rd-order delay (matches direct_path::MIN_DELAY).
const THIRAN_MIN_DELAY: f32 = 2.0 + 1.0 / 16.0;

// 8-line, 4-stage cascaded paraunitary Scattering-FDN constants.
const FDN_LINES: usize = 8;
const FDN_STAGES: usize = 3; // 3 delay stages between 4 orthogonal mixing matrices Q1..Q4
const FDN_MAX_DELAY: usize = 4_096;
const FDN_RING_MASK: usize = FDN_MAX_DELAY - 1;
const SCAT_STAGE_RING: usize = 512;
const SCAT_STAGE_MASK: usize = SCAT_STAGE_RING - 1;

/// Base FDN delay lengths in milliseconds (mutually coprime when scaled to 48 kHz).
const FDN_DELAYS_MS: [f32; FDN_LINES] =
    [7.104, 8.896, 10.729, 12.896, 15.312, 18.104, 21.104, 24.688];

/// Fixed 3-stage scattering delay lengths in milliseconds for the 4-stage
/// paraunitary cascade U(z) = Q4 * D3(z) * Q3 * D2(z) * Q2 * D1(z) * Q1.
const SCAT_DELAYS_MS: [[f32; FDN_LINES]; FDN_STAGES] = [
    [0.229, 0.354, 0.521, 0.708, 0.896, 1.125, 1.375, 1.646],
    [0.417, 0.667, 0.979, 1.292, 1.667, 2.083, 2.521, 3.021],
    [0.583, 0.917, 1.312, 1.792, 2.333, 2.937, 3.583, 4.312],
];

// 1,500 pulses/s Binaural Dark Velvet Noise (DVN) decorrelator constants.
const DVN_PULSES_PER_SEC: usize = 1_500;
const DVN_GRID_SAMPLES: usize = SAMPLE_RATE_HZ as usize / DVN_PULSES_PER_SEC; // 32 samples at 48 kHz
/// 64 pulses at 1,500 pulses/s = 42.67 ms (2,048 samples), arranged in 4 stratified strata of 16.
const DVN_PULSES: usize = 64;
const DVN_STRATA: usize = 4;
const DVN_PER_STRATUM: usize = DVN_PULSES / DVN_STRATA;
/// Late FDN onset pre-delay ring (for aligning late buildup with mixing time t_m).
const LATE_ONSET_RING: usize = 8_192;
const LATE_ONSET_MASK: usize = LATE_ONSET_RING - 1;

/// Mixing time target in milliseconds (50 ms = 2,400 samples at 48 kHz).
const MIXING_TIME_MS: f32 = 50.0;
const MIXING_TIME_SAMPLES: usize = (MIXING_TIME_MS * FS / 1000.0) as usize; // 2400

/// Target early + late stereo return energy for an omnidirectional unity send
/// at default room parameters ([4.2, 5.0, 2.8] m, RT60 = 0.28 s, externalization = 1.0).
/// Used by `mixer.rs` for static equal-loudness calibration.
const EARLY_TARGET_ENERGY: f32 = 0.036;
const LATE_TARGET_ENERGY: f32 = 0.045;

/// Expected stereo return energy for uncorrelated reflections at unity send.
pub(crate) fn reference_power() -> f32 {
    EARLY_TARGET_ENERGY + LATE_TARGET_ENERGY
}

#[inline]
fn clean(x: f32) -> f32 {
    if x.is_finite() && x.abs().to_bits() >= FLOOR_BITS {
        x
    } else {
        0.0
    }
}

/// First-order minimum-phase bilinear shelving IIR filter:
/// H(z) = (b0 + b1 * z^-1) / (1 + a1 * z^-1).
/// Strictly passive (|H(e^{jw})| in [g_nyq, g_dc] subset (0, 1)) and
/// unconditionally minimum-phase (|pole| < 1, |zero| < 1).
/// Convex linear interpolation of two valid coefficient sets remains stable
/// and minimum-phase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbsorptionIir {
    pub b0: f32,
    pub b1: f32,
    pub a1: f32,
}

impl AbsorptionIir {
    /// Control-thread closed-form minimum-phase shelf fit for DC gain `g_dc`
    /// and Nyquist gain `g_nyq` with transition frequency `freq_hz`.
    pub fn design_shelf(g_dc: f32, g_nyq: f32, freq_hz: f32) -> Self {
        let g_dc = g_dc.clamp(0.01, 0.995);
        let g_nyq = g_nyq.clamp(0.005, g_dc);
        let f = freq_hz.clamp(200.0, FS * 0.45);
        let k = (PI * f / FS).tan();
        let inv_a0 = 1.0 / (1.0 + k);
        Self {
            b0: (g_dc * k + g_nyq) * inv_a0,
            b1: (g_dc * k - g_nyq) * inv_a0,
            a1: (k - 1.0) * inv_a0,
        }
    }

    #[inline]
    fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            b0: self.b0 + (other.b0 - self.b0) * t,
            b1: self.b1 + (other.b1 - self.b1) * t,
            a1: self.a1 + (other.a1 - self.a1) * t,
        }
    }

    /// Magnitude squared at angular frequency `omega` in radians/sample.
    #[cfg(test)]
    fn mag_sq(self, omega: f32) -> f32 {
        let (s, c) = omega.sin_cos();
        let num_re = self.b0 + self.b1 * c;
        let num_im = -self.b1 * s;
        let den_re = 1.0 + self.a1 * c;
        let den_im = -self.a1 * s;
        (num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im)
    }
}

#[derive(Clone, Copy, Default)]
struct Iir1State {
    x1: f32,
    y1: f32,
}

impl Iir1State {
    #[inline]
    fn process(&mut self, x: f32, c: AbsorptionIir) -> f32 {
        let y = flush_pcm(c.b0 * x + c.b1 * self.x1 - c.a1 * self.y1, FLOOR_BITS);
        self.x1 = x;
        self.y1 = y;
        y
    }

    #[inline]
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

/// First-order all-pass phase diffuser A(z) = (g + z^-1) / (1 + g * z^-1)
/// with exact unity magnitude |A(e^{jw})| == 1.0 at all frequencies.
/// Prevents equidistant opposing walls from summing coherently in-phase.
#[derive(Clone, Copy, Default)]
struct Allpass1State {
    x1: f32,
    y1: f32,
}

impl Allpass1State {
    #[inline]
    fn process(&mut self, x: f32, g: f32) -> f32 {
        let y = flush_pcm(g * x + self.x1 - g * self.y1, FLOOR_BITS);
        self.x1 = x;
        self.y1 = y;
        y
    }

    #[inline]
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

/// First-order Brown-Duda head-shadowing filter per ear for non-in-phase
/// per-reflection binaural rendering.
#[derive(Clone, Copy, Default)]
struct HeadShadowState {
    x1: f32,
    y1: f32,
}

impl HeadShadowState {
    /// `sin_theta`: +1 = ipsilateral (facing this ear), -1 = contralateral.
    #[inline]
    fn process(&mut self, x: f32, sin_theta: f32, head_radius_m: f32) -> f32 {
        // Energy-preserving first-order Brown-Duda head-shadowing shelf:
        // HF gain alpha = sqrt(1 + 0.65 * sin_theta) so L^2 + R^2 == 2.0 at all
        // azimuths and HeadPose rotations (zero global level pumping).
        let alpha = (1.0 + 0.65 * sin_theta.clamp(-1.0, 1.0)).sqrt();
        let omega_0 = 2.0 * SPEED_OF_SOUND_M_S / head_radius_m.clamp(0.070, 0.110);
        let k = omega_0 / (2.0 * FS);
        let inv = 1.0 / (1.0 + k);
        let b0 = (alpha + k) * inv;
        let b1 = (k - alpha) * inv;
        let a1 = (k - 1.0) * inv;
        let y = flush_pcm(b0 * x + b1 * self.x1 - a1 * self.y1, FLOOR_BITS);
        self.x1 = x;
        self.y1 = y;
        y
    }

    #[inline]
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

/// Control-thread prepared room acoustics snapshot.
/// Contains only pre-fitted, guaranteed-stable coefficients and ms-scaled delays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoomSnapshot {
    pub dims: [f32; 3],
    pub rt60: f32,
    pub head_radius_m: f32,
    pub wall_iir: [AbsorptionIir; WALLS],
    pub wall_scatter_gain: f32,
    pub wall_inter_delays: [usize; WALLS],
    pub early_norm: f32,
    pub fdn_delays: [usize; FDN_LINES],
    pub fdn_damping: [AbsorptionIir; FDN_LINES],
    pub late_onset_delay: usize,
    pub late_input_gain: f32,
    pub tail_frames: usize,
}

impl RoomSnapshot {
    /// Prepare a stable, minimum-phase room snapshot on the control thread.
    pub fn prepare(c: &HybridSpatialConfig) -> Self {
        let dims = [
            c.room_dims_m[0].clamp(1.0, 30.0),
            c.room_dims_m[1].clamp(1.0, 30.0),
            c.room_dims_m[2].clamp(1.0, 30.0),
        ];
        let rt60 = c.rt60_mid_s.clamp(0.1, 0.8);
        let head_radius_m = c.head_radius_m.clamp(0.070, 0.110);

        // Room volume V, surface area S, mean free path L_mfp = 4V / S.
        let volume = dims[0] * dims[1] * dims[2];
        let surface = 2.0 * (dims[0] * dims[1] + dims[1] * dims[2] + dims[2] * dims[0]);
        let mfp = 4.0 * volume / surface.max(1e-3);

        // Eyring/Sabine average wall reflectance for target RT60_mid.
        // R = exp(-3 * ln(10) * mfp / (c * RT60))
        let ln10_3 = 3.0 * std::f32::consts::LN_10; // ~6.907755
        let r_mid = (-ln10_3 * mfp / (SPEED_OF_SOUND_M_S * rt60))
            .exp()
            .clamp(0.30, 0.94);

        // Slight per-wall acoustic differentiation (floor slightly more absorbent,
        // ceiling and side walls slightly brighter) while staying strictly passive.
        let wall_hf_ratios = [0.72, 0.72, 0.70, 0.70, 0.62, 0.76];
        let wall_iir = std::array::from_fn(|w| {
            let g_dc = r_mid;
            let g_nyq = (r_mid * wall_hf_ratios[w]).clamp(0.15, g_dc);
            AbsorptionIir::design_shelf(g_dc, g_nyq, 4_200.0)
        });

        // 2nd+ order isotropic scattering weight (strictly passive and bounded so early
        // reflections bridge 20..50 ms without leaking into the late diffuse field >50 ms).
        let wall_scatter_gain = (0.55 * r_mid).clamp(0.14, 0.38);

        // Inter-wall propagation delays across the room volume (~mean free path to opposing/adjacent walls).
        let wall_inter_delays = std::array::from_fn(|w| {
            let axis = w / 2;
            let dist = (0.75 * dims[axis] + 0.45 * dims[(axis + 1) % 3]).clamp(0.5, 30.0);
            ((dist * FS / SPEED_OF_SOUND_M_S).round() as usize).clamp(32, SCATTER_RING - 16)
        });

        // Early reflection normalization so default room [4.2, 5.0, 2.8] has
        // stereo energy ~ EARLY_TARGET_ENERGY.
        // For default room, sum_{w=0..6} 1/d_w^2 ≈ 0.406, average R_mid^2 ≈ 0.45,
        // stereo factor 2 -> raw stereo energy ≈ 2 * 0.406 * 0.45 ≈ 0.365.
        // Scale early_norm so default room produces EARLY_TARGET_ENERGY.
        let default_sum_inv_d2 =
            2.0 * (1.0 / (4.2f32 * 4.2) + 1.0 / (5.0f32 * 5.0) + 1.0 / (2.8f32 * 2.8));
        let early_norm = (EARLY_TARGET_ENERGY / (2.0 * default_sum_inv_d2 * r_mid * r_mid + 1e-6))
            .sqrt()
            .clamp(0.15, 0.65);

        // Scale FDN delay lengths from ms to SAMPLE_RATE_HZ, keeping them
        // mutually coprime and proportional to room mean free path (clamped).
        let room_scale = (mfp / 2.4).clamp(0.75, 1.35);
        let mut fdn_delays = [0usize; FDN_LINES];
        for (i, &ms) in FDN_DELAYS_MS.iter().enumerate() {
            let raw = (ms * room_scale * FS / 1000.0).round() as usize;
            fdn_delays[i] = next_coprime(raw.clamp(256, FDN_MAX_DELAY - 64), &fdn_delays[..i]);
        }

        // Average scattering delay added by the 3 delay stages inside the FDN loop.
        let avg_scat_samples: f32 = SCAT_DELAYS_MS
            .iter()
            .map(|stage| stage.iter().sum::<f32>() / FDN_LINES as f32)
            .sum::<f32>()
            * FS
            / 1000.0;

        // Per-line frequency-dependent damping IIR for target RT60_mid at DC/mid
        // and natural HF rolloff (0.84 * RT60_mid at Nyquist above 8 kHz).
        let rt60_dc = 1.02 * rt60;
        let rt60_hf = (0.84 * rt60).max(0.08);
        let fdn_damping = std::array::from_fn(|i| {
            let loop_len = fdn_delays[i] as f32 + avg_scat_samples;
            let g_dc = (-ln10_3 * loop_len / (FS * rt60_dc))
                .exp()
                .clamp(0.02, 0.994);
            let g_nyq = (-ln10_3 * loop_len / (FS * rt60_hf))
                .exp()
                .clamp(0.01, g_dc);
            AbsorptionIir::design_shelf(g_dc, g_nyq, 8_000.0)
        });

        // Late onset delay: start feeding the FDN after the 1st-order wall reflections
        // (~20 ms in typical rooms, or after max_axis_samples + 48 in large rooms up to 30 m)
        // so the 4-stage scattering cascade builds diffuse density smoothly across t_m = 50 ms.
        let min_fdn = *fdn_delays.iter().min().unwrap_or(&512);
        let max_axis_samples = (dims.iter().copied().fold(0.0f32, f32::max) * FS
            / SPEED_OF_SOUND_M_S)
            .round() as usize;
        let target_onset =
            (REFERENCE_DELAY + MIXING_TIME_SAMPLES).max(REFERENCE_DELAY + max_axis_samples + 48);
        let late_onset_delay = target_onset
            .saturating_sub(min_fdn)
            .clamp(REFERENCE_DELAY, LATE_ONSET_RING - 64);

        // Calibrate late FDN input gain so the integrated stereo late energy
        // matches LATE_TARGET_ENERGY across RT60 settings (for a paraunitary FDN,
        // total energy of a decaying exponential with time constant tau = RT60 / (6 ln 10)
        // is proportional to RT60).
        // For unity-energy orthogonal FDN with average loop length L_avg:
        // sum_{k=0}^inf g^(2k) = 1 / (1 - g^2) ≈ FS * RT60 / (6 * ln(10) * L_avg).
        let avg_loop =
            fdn_delays.iter().sum::<usize>() as f32 / FDN_LINES as f32 + avg_scat_samples;
        let energy_gain = (FS * rt60) / (2.0 * ln10_3 * avg_loop);
        // Stereo output sums both L and R (~2x mono energy).
        let late_input_gain = (LATE_TARGET_ENERGY / (2.0 * energy_gain.max(1.0)))
            .sqrt()
            .clamp(0.005, 0.25);

        // Tail frames: cover reference delay + max wall flight + 1.25 * RT60 (75 dB decay) + DVN length.
        let dvn_len = DVN_PULSES * DVN_GRID_SAMPLES;
        let max_flight =
            (dims.iter().copied().fold(0.0f32, f32::max) * FS / SPEED_OF_SOUND_M_S).ceil() as usize;
        let decay_samples = (1.25 * rt60 * FS).ceil() as usize;
        let tail_frames =
            REFERENCE_DELAY + max_flight.max(MIXING_TIME_SAMPLES) + decay_samples + dvn_len;

        Self {
            dims,
            rt60,
            head_radius_m,
            wall_iir,
            wall_scatter_gain,
            wall_inter_delays,
            early_norm,
            fdn_delays,
            fdn_damping,
            late_onset_delay,
            late_input_gain,
            tail_frames,
        }
    }
}

/// Find the smallest integer >= `start` that is coprime to all `existing` values.
fn next_coprime(mut candidate: usize, existing: &[usize]) -> usize {
    if candidate < 3 {
        candidate = 3;
    }
    if candidate.is_multiple_of(2) {
        candidate += 1;
    }
    loop {
        if existing.iter().all(|&x| gcd(candidate, x) == 1) {
            return candidate;
        }
        candidate += 2;
    }
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Lock-free atomic snapshot slot for publishing control-thread prepared
/// `RoomSnapshot` parameters (packed dims/rt60/head_radius) to the audio thread.
pub struct AtomicRoomParams {
    epoch: AtomicU64,
    words: [AtomicU64; 3],
}

impl AtomicRoomParams {
    pub fn new(c: &HybridSpatialConfig) -> Self {
        let w = Self::pack(c);
        Self {
            epoch: AtomicU64::new(0),
            words: w.map(AtomicU64::new),
        }
    }

    fn pack(c: &HybridSpatialConfig) -> [u64; 3] {
        let w0 =
            u64::from(c.room_dims_m[0].to_bits()) | (u64::from(c.room_dims_m[1].to_bits()) << 32);
        let w1 = u64::from(c.room_dims_m[2].to_bits()) | (u64::from(c.rt60_mid_s.to_bits()) << 32);
        let w2 =
            u64::from(c.head_radius_m.to_bits()) | (u64::from(c.externalization.to_bits()) << 32);
        [w0, w1, w2]
    }

    pub fn publish(&self, c: &HybridSpatialConfig) -> bool {
        let seq = self.epoch.load(Ordering::Acquire);
        if seq & 1 != 0
            || self
                .epoch
                .compare_exchange(
                    seq,
                    seq.wrapping_add(1),
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                )
                .is_err()
        {
            return false;
        }
        let packed = Self::pack(c);
        for (dst, val) in self.words.iter().zip(packed) {
            dst.store(val, Ordering::Release);
        }
        self.epoch.store(seq.wrapping_add(2), Ordering::Release);
        true
    }

    pub fn try_load(&self) -> Option<([f32; 3], f32, f32, f32)> {
        for _ in 0..3 {
            let start = self.epoch.load(Ordering::Acquire);
            if start & 1 == 0 {
                let w = std::array::from_fn::<u64, 3, _>(|i| self.words[i].load(Ordering::Acquire));
                if self.epoch.load(Ordering::Acquire) == start {
                    let f = |word: u64, shift: u32| f32::from_bits((word >> shift) as u32);
                    return Some((
                        [f(w[0], 0), f(w[0], 32), f(w[1], 0)],
                        f(w[1], 32),
                        f(w[2], 0),
                        f(w[2], 32),
                    ));
                }
            }
        }
        None
    }
}

/// 3rd-order Thiran all-pass fractional delay state for one mono channel.
#[derive(Clone, Copy, Default)]
struct ThiranState {
    y: [f32; 3],
}

impl ThiranState {
    #[inline]
    fn reset(&mut self) {
        self.y = [0.0; 3];
    }

    /// Read from `ring` (power-of-two length `MASK + 1`) at fractional delay `delay`
    /// behind `write_pos`, reusing `crate::direct_path::thiran`.
    #[inline]
    fn read(&mut self, ring: &[f32], mask: usize, write_pos: usize, delay: f32) -> f32 {
        let max_d = (mask - 6) as f32;
        let d = delay.clamp(THIRAN_MIN_DELAY, max_d);
        let int_d = (d - THIRAN_MIN_DELAY) as usize;
        let frac = d - (int_d as f32 + 3.0); // in [-0.9375, 0.0625)
        let [a1, a2, a3] = thiran(frac);
        let x0 = ring[write_pos.wrapping_sub(int_d) & mask];
        let x1 = ring[write_pos.wrapping_sub(int_d + 1) & mask];
        let x2 = ring[write_pos.wrapping_sub(int_d + 2) & mask];
        let x3 = ring[write_pos.wrapping_sub(int_d + 3) & mask];
        let y = (x3 + a3 * (x0 - self.y[2])) + (a2 * (x1 - self.y[1]) + a1 * x2) - a1 * self.y[0];
        let y = flush_pcm(y, FLOOR_BITS);
        self.y = [y, self.y[0], self.y[1]];
        y
    }
}

/// Exact 8x8 orthogonal Hadamard transform H_8 / sqrt(8) (energy-preserving).
#[inline]
fn hadamard8(x: &mut [f32; FDN_LINES]) {
    const INV_SQRT8: f32 = std::f32::consts::FRAC_1_SQRT_2 * 0.5;
    // Stage 1 (stride 1)
    for i in (0..8).step_by(2) {
        let (a, b) = (x[i], x[i + 1]);
        x[i] = a + b;
        x[i + 1] = a - b;
    }
    // Stage 2 (stride 2)
    for i in (0..8).step_by(4) {
        for j in 0..2 {
            let (a, b) = (x[i + j], x[i + j + 2]);
            x[i + j] = a + b;
            x[i + j + 2] = a - b;
        }
    }
    // Stage 3 (stride 4)
    for j in 0..4 {
        let (a, b) = (x[j], x[j + 4]);
        x[j] = (a + b) * INV_SQRT8;
        x[j + 4] = (a - b) * INV_SQRT8;
    }
}

/// Apply fixed orthogonal mixing matrix Q_s for stage `s` in `0..4`.
/// Each Q_s = D_sign(s) * P(s) * H_8 / sqrt(8), strictly orthogonal (Q_s^T Q_s = I_8).
#[inline]
fn apply_orthogonal_stage(stage: usize, x: &mut [f32; FDN_LINES]) {
    const SIGNS: [[f32; FDN_LINES]; 4] = [
        [1.0, -1.0, 1.0, 1.0, -1.0, 1.0, -1.0, 1.0],
        [1.0, 1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0],
        [-1.0, 1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0],
        [1.0, -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0],
    ];
    const PERMS: [[usize; FDN_LINES]; 4] = [
        [0, 1, 2, 3, 4, 5, 6, 7],
        [1, 3, 5, 7, 0, 2, 4, 6],
        [2, 5, 0, 7, 4, 1, 6, 3],
        [3, 6, 1, 4, 7, 2, 5, 0],
    ];
    hadamard8(x);
    let tmp = *x;
    let perm = &PERMS[stage];
    let sign = &SIGNS[stage];
    for i in 0..FDN_LINES {
        x[i] = tmp[perm[i]] * sign[i];
    }
}

/// One sparse tap in the 1,500 pulses/s Binaural Dark Velvet Noise (DVN) kernel.
#[derive(Clone, Copy, Default)]
struct DvnTap {
    line: usize,
    delay_l: usize,
    frac_l: f32,
    delay_r: usize,
    frac_r: f32,
    gain: f32,
    #[cfg(test)]
    jitter_samples: f32,
}

/// Deterministic 1,500 pulses/s Binaural Dark Velvet Noise (DVN) decorrelator.
/// Distributes 64 sparse velvet-noise taps across all 8 uncorrelated FDN lines
/// with stratified uniform interaural jitter Δt_m in [-d/c, +d/c], yielding
/// IC(f) ≈ sinc(2*pi*f*d/c) with low cross-term variance.
struct BinauralDvn {
    taps: [DvnTap; DVN_PULSES],
    /// 1st-order dark coloration filter state per ear.
    dark_l: Iir1State,
    dark_r: Iir1State,
    dark_iir: AbsorptionIir,
    head_radius_m: f32,
}

impl BinauralDvn {
    fn new(head_radius_m: f32) -> Self {
        let mut dvn = Self {
            taps: [DvnTap::default(); DVN_PULSES],
            dark_l: Iir1State::default(),
            dark_r: Iir1State::default(),
            // Gentle dark coloration shelf (unity at DC, -2.5 dB at Nyquist).
            dark_iir: AbsorptionIir::design_shelf(1.0, 0.75, 6_000.0),
            head_radius_m: 0.0,
        };
        dvn.configure(head_radius_m);
        dvn
    }

    fn configure(&mut self, head_radius_m: f32) {
        let r = head_radius_m.clamp(0.070, 0.110);
        if (self.head_radius_m - r).abs() < 1e-6 {
            return;
        }
        self.head_radius_m = r;
        let max_itd_samples = (2.0 * r / SPEED_OF_SOUND_M_S) * FS; // d/c in samples (~24.49 at 87.5mm)
        let center_offset = max_itd_samples.ceil() as usize + 4;

        // Deterministic permutation of 16 stratified bins per stratum (zero runtime randomness).
        const BIN_PERMS: [[usize; DVN_PER_STRATUM]; DVN_STRATA] = [
            [0, 9, 4, 13, 2, 11, 6, 15, 1, 10, 5, 14, 3, 12, 7, 8],
            [7, 14, 3, 10, 5, 12, 1, 8, 6, 15, 2, 11, 4, 13, 0, 9],
            [3, 12, 7, 0, 11, 4, 15, 6, 9, 2, 13, 8, 1, 10, 5, 14],
            [11, 2, 15, 6, 9, 0, 13, 4, 14, 5, 10, 1, 12, 3, 8, 7],
        ];
        let mut rng = 0x5A17_9C3Du32;
        let mut energy = 0.0f32;
        let tau_s = 0.014f32;

        for (s, perm) in BIN_PERMS.iter().enumerate() {
            for (k, &bin) in perm.iter().enumerate() {
                let m = s * DVN_PER_STRATUM + k;
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let cell_offset = ((rng >> 16) as usize) % DVN_GRID_SAMPLES;
                let base_delay = center_offset + m * DVN_GRID_SAMPLES + cell_offset;

                let u = ((bin as f32 + (s as f32 + 0.5) / DVN_STRATA as f32)
                    / DVN_PER_STRATUM as f32)
                    * 2.0
                    - 1.0;
                let dt = u * max_itd_samples;

                let dl = base_delay as f32 - 0.5 * dt;
                let dr = base_delay as f32 + 0.5 * dt;
                let il = dl.floor().max(0.0) as usize;
                let ir = dr.floor().max(0.0) as usize;

                let sign = if (m ^ (m >> 1)) & 1 == 0 { 1.0 } else { -1.0 };
                let t_s = (m * DVN_GRID_SAMPLES) as f32 / FS;
                let env = (-t_s / tau_s).exp();
                let g = sign * env;
                energy += g * g;

                self.taps[m] = DvnTap {
                    line: (m + s * 3) % FDN_LINES,
                    delay_l: il,
                    frac_l: dl - il as f32,
                    delay_r: ir,
                    frac_r: dr - ir as f32,
                    gain: g,
                    #[cfg(test)]
                    jitter_samples: dt,
                };
            }
        }

        // Normalize kernel to unit L2 energy per ear (accounting for 1/sqrt(FDN_LINES) per line).
        let norm = 1.0 / energy.sqrt().max(1e-6);
        for tap in &mut self.taps {
            tap.gain *= norm;
        }
    }

    fn reset(&mut self) {
        self.dark_l.reset();
        self.dark_r.reset();
    }

    /// Convolve all 8 uncorrelated FDN delay lines through the 64-tap 1,500 pulses/s
    /// Binaural DVN decorrelator (reading after each line's coprime FDN delay).
    #[inline]
    fn process_fdn(
        &mut self,
        main_lines: &[f32],
        main_pos: &[usize; FDN_LINES],
        fdn_delays: &[usize; FDN_LINES],
    ) -> [f32; 2] {
        let mut l = 0.0f32;
        let mut r = 0.0f32;
        for tap in &self.taps {
            let base = tap.line * FDN_MAX_DELAY;
            let pos = main_pos[tap.line];
            let line_d = fdn_delays[tap.line];
            let dl = (line_d + tap.delay_l).min(FDN_MAX_DELAY - 2);
            let dr = (line_d + tap.delay_r).min(FDN_MAX_DELAY - 2);
            let i0_l = pos.wrapping_sub(dl) & FDN_RING_MASK;
            let i1_l = pos.wrapping_sub(dl + 1) & FDN_RING_MASK;
            let sl = main_lines[base + i0_l]
                + (main_lines[base + i1_l] - main_lines[base + i0_l]) * tap.frac_l;

            let i0_r = pos.wrapping_sub(dr) & FDN_RING_MASK;
            let i1_r = pos.wrapping_sub(dr + 1) & FDN_RING_MASK;
            let sr = main_lines[base + i0_r]
                + (main_lines[base + i1_r] - main_lines[base + i0_r]) * tap.frac_r;

            l += sl * tap.gain;
            r += sr * tap.gain;
        }
        [
            self.dark_l.process(l, self.dark_iir),
            self.dark_r.process(r, self.dark_iir),
        ]
    }
}

/// 8-line, 4-stage cascaded paraunitary Scattering-FDN.
struct ScatteringFdn {
    /// Main FDN delay lines (8 lines).
    main_lines: Vec<f32>,
    main_pos: [usize; FDN_LINES],
    /// 3 intermediate delay stages for the 4-stage paraunitary scattering matrix.
    scat_lines: Vec<f32>,
    scat_pos: [[usize; FDN_LINES]; FDN_STAGES],
    scat_delays: [[usize; FDN_LINES]; FDN_STAGES],
    /// Per-line frequency-dependent damping filter states.
    damping_state: [Iir1State; FDN_LINES],
    /// Late onset alignment ring buffer.
    onset_ring: Vec<f32>,
    onset_pos: usize,
    /// Per-line stratified binaural tapout interaural delays (2 taps per line = 16 points,
    /// keeping interaural grid aliasing above 15.6 kHz).
    tap_itd: [[f32; 2]; FDN_LINES],
}

impl ScatteringFdn {
    fn new(head_radius_m: f32) -> Self {
        let scat_delays = std::array::from_fn(|s| {
            std::array::from_fn(|i| {
                ((SCAT_DELAYS_MS[s][i] * FS / 1000.0).round() as usize)
                    .clamp(1, SCAT_STAGE_RING - 2)
            })
        });
        let mut fdn = Self {
            main_lines: vec![0.0; FDN_LINES * FDN_MAX_DELAY],
            main_pos: [0; FDN_LINES],
            scat_lines: vec![0.0; FDN_STAGES * FDN_LINES * SCAT_STAGE_RING],
            scat_pos: [[0; FDN_LINES]; FDN_STAGES],
            scat_delays,
            damping_state: [Iir1State::default(); FDN_LINES],
            onset_ring: vec![0.0; LATE_ONSET_RING],
            onset_pos: 0,
            tap_itd: [[0.0; 2]; FDN_LINES],
        };
        fdn.update_head_radius(head_radius_m);
        fdn
    }

    fn update_head_radius(&mut self, head_radius_m: f32) {
        let max_itd = (2.0 * head_radius_m.clamp(0.070, 0.110) / SPEED_OF_SOUND_M_S) * FS;
        // 16 stratified uniform interaural delays in [-d/c, +d/c] (2 per FDN line).
        for (i, pair) in self.tap_itd.iter_mut().enumerate() {
            for (k, slot) in pair.iter_mut().enumerate() {
                let idx = i * 2 + k;
                let u = ((idx as f32 + 0.5) / (FDN_LINES * 2) as f32) * 2.0 - 1.0;
                *slot = u * max_itd;
            }
        }
    }

    fn reset(&mut self) {
        self.main_lines.fill(0.0);
        self.main_pos = [0; FDN_LINES];
        self.scat_lines.fill(0.0);
        self.scat_pos = [[0; FDN_LINES]; FDN_STAGES];
        self.damping_state.iter_mut().for_each(Iir1State::reset);
        self.onset_ring.fill(0.0);
        self.onset_pos = 0;
    }

    /// Process one sample through the onset delay + 4-stage paraunitary
    /// Scattering-FDN, returning direct binaural FDN tapout.
    #[inline]
    fn process(
        &mut self,
        input: f32,
        onset_delay: usize,
        input_gain: f32,
        delays: &[usize; FDN_LINES],
        damping: &[AbsorptionIir; FDN_LINES],
    ) -> [f32; 2] {
        self.onset_ring[self.onset_pos] = clean(input);
        let delayed_in = self.onset_ring
            [self.onset_pos.wrapping_sub(onset_delay) & LATE_ONSET_MASK]
            * input_gain;
        self.onset_pos = (self.onset_pos + 1) & LATE_ONSET_MASK;

        // 1. Read from each main delay line and apply per-line frequency-dependent damping.
        let mut x = [0.0f32; FDN_LINES];
        let mut bin_l = 0.0f32;
        let mut bin_r = 0.0f32;
        const NORM_8: f32 = std::f32::consts::FRAC_1_SQRT_2 * 0.5; // 1 / sqrt(8)

        for i in 0..FDN_LINES {
            let base = i * FDN_MAX_DELAY;
            let pos = self.main_pos[i];
            let d = delays[i];
            let raw = self.main_lines[base + (pos.wrapping_sub(d) & FDN_RING_MASK)];
            let damped = self.damping_state[i].process(raw, damping[i]);
            x[i] = damped;

            // 16-point stratified interaural binaural tapout AFTER each line's coprime delay `d`
            // (two staggered taps per line avoid 8-point grid aliasing at 8 kHz).
            const SUB_OFFSETS: [f32; 2] = [0.0, 53.0];
            for (k, &sub_offset) in SUB_OFFSETS.iter().enumerate() {
                let base_d = d as f32 + sub_offset;
                let dl = base_d - 0.5 * self.tap_itd[i][k];
                let dr = base_d + 0.5 * self.tap_itd[i][k];
                let il = dl as usize;
                let ir = dr as usize;
                let fl = dl - il as f32;
                let fr = dr - ir as f32;
                let sl0 = self.main_lines[base + (pos.wrapping_sub(il) & FDN_RING_MASK)];
                let sl1 = self.main_lines[base + (pos.wrapping_sub(il + 1) & FDN_RING_MASK)];
                let sr0 = self.main_lines[base + (pos.wrapping_sub(ir) & FDN_RING_MASK)];
                let sr1 = self.main_lines[base + (pos.wrapping_sub(ir + 1) & FDN_RING_MASK)];
                let sign = if (i + k) & 1 == 0 { 1.0 } else { -1.0 };
                bin_l += (sl0 + (sl1 - sl0) * fl) * sign * std::f32::consts::FRAC_1_SQRT_2;
                bin_r += (sr0 + (sr1 - sr0) * fr) * sign * std::f32::consts::FRAC_1_SQRT_2;
            }
        }

        // 2. 4-stage cascaded paraunitary scattering matrix:
        //    U(z) = Q4 * D3(z) * Q3 * D2(z) * Q2 * D1(z) * Q1.
        apply_orthogonal_stage(0, &mut x);
        for s in 0..FDN_STAGES {
            let stage_base = s * FDN_LINES * SCAT_STAGE_RING;
            for (i, xi) in x.iter_mut().enumerate() {
                let line_base = stage_base + i * SCAT_STAGE_RING;
                let p = self.scat_pos[s][i];
                self.scat_lines[line_base + p] = *xi;
                let d = self.scat_delays[s][i];
                *xi = self.scat_lines[line_base + (p.wrapping_sub(d) & SCAT_STAGE_MASK)];
                self.scat_pos[s][i] = (p + 1) & SCAT_STAGE_MASK;
            }
            apply_orthogonal_stage(s + 1, &mut x);
        }

        // 3. Inject input evenly with balanced signs into the 8 FDN lines.
        const IN_SIGNS: [f32; FDN_LINES] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
        for i in 0..FDN_LINES {
            let base = i * FDN_MAX_DELAY;
            let p = self.main_pos[i];
            self.main_lines[base + p] =
                flush_pcm(x[i] + delayed_in * IN_SIGNS[i] * NORM_8, FLOOR_BITS);
            self.main_pos[i] = (p + 1) & FDN_RING_MASK;
        }

        [bin_l * NORM_8, bin_r * NORM_8]
    }
}

/// Convert Windows [right, up, back] to RFU [right, front, up].
#[inline]
fn windows_to_rfu(p: [f64; 3]) -> [f32; 3] {
    [p[0] as f32, -p[2] as f32, p[1] as f32]
}

/// Convert RFU [right, front, up] to Windows [right, up, back].
#[inline]
fn rfu_to_windows(p: [f32; 3]) -> [f64; 3] {
    [f64::from(p[0]), f64::from(p[2]), f64::from(-p[1])]
}

/// Clamp a 3D RFU position strictly inside the room with a small margin.
#[inline]
fn clamp_inside_room(p: [f32; 3], dims: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|a| {
        let half = 0.5 * dims[a];
        let margin = (0.15f32).min(0.25 * half);
        let lim = (half - margin).max(0.05);
        p[a].clamp(-lim, lim)
    })
}

/// Compute 1st-order image reflection point on wall `w`, distances `(d_sw, d_wl)`,
/// and unit direction from listener to wall reflection point in world RFU.
#[inline]
fn wall_reflection_geometry(
    w: usize,
    dims: [f32; 3],
    p_s: [f32; 3],
    p_l: [f32; 3],
) -> (f32, f32, [f32; 3]) {
    let axis = w / 2;
    let sign = if w & 1 == 0 { -1.0f32 } else { 1.0f32 };
    let plane = sign * 0.5 * dims[axis];

    let mut p_img = p_s;
    p_img[axis] = 2.0 * plane - p_s[axis];

    let denom = p_img[axis] - p_l[axis];
    let t = if denom.abs() > 1e-6 {
        ((plane - p_l[axis]) / denom).clamp(0.01, 0.99)
    } else {
        0.5
    };
    let p_w = [
        p_l[0] + t * (p_img[0] - p_l[0]),
        p_l[1] + t * (p_img[1] - p_l[1]),
        p_l[2] + t * (p_img[2] - p_l[2]),
    ];

    let d_sw = ((p_w[0] - p_s[0]).powi(2) + (p_w[1] - p_s[1]).powi(2) + (p_w[2] - p_s[2]).powi(2))
        .sqrt()
        .max(0.1);
    let dx = p_w[0] - p_l[0];
    let dy = p_w[1] - p_l[1];
    let dz = p_w[2] - p_l[2];
    let d_wl = (dx * dx + dy * dy + dz * dz).sqrt().max(0.1);
    let inv = 1.0 / d_wl;
    (d_sw, d_wl, [dx * inv, dy * inv, dz * inv])
}

/// Live Path C room engine: 6-wall SDN early engine + 4-stage paraunitary
/// Scattering-FDN + 1,500 pulses/s Binaural DVN tail.
pub(crate) struct Room {
    /// Current and target control-thread prepared snapshots.
    current: RoomSnapshot,
    target: RoomSnapshot,
    snap_fade: usize,
    /// Smooth externalization output gain.
    gain: f32,
    target_gain: f32,
    gain_left: usize,
    /// Smooth world-space `drr_front_protect_db` ramp.
    protect: Ramp,

    // 6-wall SDN state (all large buffers heap-allocated once in `new`).
    wall_in: Vec<f32>,
    wall_pos: usize,
    wall_iir_state: [Iir1State; WALLS],
    wall_allpass: [Allpass1State; WALLS],
    /// Inter-wall waveguide delay lines for 2nd-order isotropic scattering.
    scatter_lines: Vec<f32>,
    scatter_pos: usize,
    /// Per-wall output ring buffer for Thiran fractional listener-to-wall readout.
    listener_lines: Vec<f32>,
    listener_pos: usize,
    thiran_l: [ThiranState; WALLS],
    thiran_r: [ThiranState; WALLS],
    shadow_l: [HeadShadowState; WALLS],
    shadow_r: [HeadShadowState; WALLS],
    /// Smoothed per-wall L/R listener delays (samples) and head-relative sin(theta).
    wall_delay_l: [f32; WALLS],
    wall_delay_r: [f32; WALLS],
    wall_sin_theta: [f32; WALLS],
    /// Preallocated mono front-protected send buffer for late tail excitation.
    late_send: Vec<f32>,

    // Late diffuse tail: 8-line 4-stage paraunitary Scattering-FDN + Binaural DVN.
    fdn: ScatteringFdn,
    dvn: BinauralDvn,
    /// Equal-power blend weight between FDN direct binaural and Binaural DVN.
    fdn_dvn_mix: [f32; 2],
    /// Active sample counter since last non-silent excitation (for clean reset behavior).
    active: bool,
}

impl Room {
    pub fn new(c: &HybridSpatialConfig) -> Self {
        let snap = RoomSnapshot::prepare(c);
        let gain = clean(c.externalization);
        let mut wall_delay_l = [0.0f32; WALLS];
        let mut wall_delay_r = [0.0f32; WALLS];
        let mut wall_sin_theta = [0.0f32; WALLS];
        Self::wall_targets(
            snap.dims,
            snap.head_radius_m,
            &HeadPose::default(),
            [0.0; 3],
            &mut wall_delay_l,
            &mut wall_delay_r,
            &mut wall_sin_theta,
        );
        // Equal-power blend favoring the 64-tap 1,500 pulses/s Binaural DVN decorrelator.
        let fdn_dvn_mix = [(FRAC_PI_2 * 0.72).cos(), (FRAC_PI_2 * 0.72).sin()];
        Self {
            current: snap,
            target: snap,
            snap_fade: 0,
            gain,
            target_gain: gain,
            gain_left: 0,
            protect: Ramp::new(c.drr_front_protect_db),
            wall_in: vec![0.0; WALLS * WALL_RING],
            wall_pos: 0,
            wall_iir_state: [Iir1State::default(); WALLS],
            wall_allpass: [Allpass1State::default(); WALLS],
            scatter_lines: vec![0.0; WALLS * SCATTER_RING],
            scatter_pos: 0,
            listener_lines: vec![0.0; WALLS * LISTENER_RING],
            listener_pos: 0,
            thiran_l: [ThiranState::default(); WALLS],
            thiran_r: [ThiranState::default(); WALLS],
            shadow_l: [HeadShadowState::default(); WALLS],
            shadow_r: [HeadShadowState::default(); WALLS],
            wall_delay_l,
            wall_delay_r,
            wall_sin_theta,
            late_send: vec![0.0; 4_096],
            fdn: ScatteringFdn::new(snap.head_radius_m),
            dvn: BinauralDvn::new(snap.head_radius_m),
            fdn_dvn_mix,
            active: false,
        }
    }

    #[inline]
    fn wall_targets(
        dims: [f32; 3],
        head_r: f32,
        pose: &HeadPose,
        p_l: [f32; 3],
        target_dl: &mut [f32; WALLS],
        target_dr: &mut [f32; WALLS],
        target_sin: &mut [f32; WALLS],
    ) {
        for w in 0..WALLS {
            let axis = w / 2;
            let sign = if w & 1 == 0 { -1.0f32 } else { 1.0f32 };
            let mut wall_pt = p_l;
            wall_pt[axis] = sign * 0.5 * dims[axis];
            let d_wl = (wall_pt[axis] - p_l[axis]).abs().max(0.15);
            let mut dir_rfu = [0.0f32; 3];
            dir_rfu[axis] = sign;

            let dir_head = pose.relative_direction(rfu_to_windows(dir_rfu));
            let [az_h, el_h, _] = spherical(dir_head);
            let sin_theta = (az_h.sin() * el_h.cos()) as f32;
            let itd_s =
                (head_r / SPEED_OF_SOUND_M_S) * (sin_theta.clamp(-1.0, 1.0).asin() + sin_theta);
            let itd_samples = itd_s * FS;
            let base_delay = (d_wl * FS / SPEED_OF_SOUND_M_S).max(THIRAN_MIN_DELAY + 20.0);

            target_dl[w] = (base_delay - 0.5 * itd_samples).max(THIRAN_MIN_DELAY);
            target_dr[w] = (base_delay + 0.5 * itd_samples).max(THIRAN_MIN_DELAY);
            target_sin[w] = sin_theta;
        }
    }

    pub fn configure(&mut self, c: &HybridSpatialConfig) {
        self.protect.set(c.drr_front_protect_db);
        let target_gain = clean(c.externalization);
        let next = RoomSnapshot::prepare(c);
        if !self.active {
            self.current = next;
            self.target = next;
            self.snap_fade = 0;
            self.gain = target_gain;
            self.target_gain = target_gain;
            self.gain_left = 0;
            self.fdn.update_head_radius(next.head_radius_m);
            self.dvn.configure(next.head_radius_m);
            return;
        }
        if self.target_gain != target_gain {
            self.target_gain = target_gain;
            self.gain_left = FADE;
        }
        if self.target != next {
            if self.snap_fade > 0 {
                // Continue smoothly from current interpolated state.
                let t = (FADE - self.snap_fade) as f32 / FADE as f32;
                self.current = Self::lerp_snapshot(&self.current, &self.target, t);
            }
            self.target = next;
            self.snap_fade = FADE;
            self.fdn.update_head_radius(next.head_radius_m);
            self.dvn.configure(next.head_radius_m);
        }
    }

    #[inline]
    fn lerp_snapshot(a: &RoomSnapshot, b: &RoomSnapshot, t: f32) -> RoomSnapshot {
        RoomSnapshot {
            dims: std::array::from_fn(|i| a.dims[i] + (b.dims[i] - a.dims[i]) * t),
            rt60: a.rt60 + (b.rt60 - a.rt60) * t,
            head_radius_m: a.head_radius_m + (b.head_radius_m - a.head_radius_m) * t,
            wall_iir: std::array::from_fn(|w| a.wall_iir[w].lerp(b.wall_iir[w], t)),
            wall_scatter_gain: a.wall_scatter_gain
                + (b.wall_scatter_gain - a.wall_scatter_gain) * t,
            wall_inter_delays: if t >= 0.5 {
                b.wall_inter_delays
            } else {
                a.wall_inter_delays
            },
            early_norm: a.early_norm + (b.early_norm - a.early_norm) * t,
            fdn_delays: if t >= 0.5 { b.fdn_delays } else { a.fdn_delays },
            fdn_damping: std::array::from_fn(|i| a.fdn_damping[i].lerp(b.fdn_damping[i], t)),
            late_onset_delay: if t >= 0.5 {
                b.late_onset_delay
            } else {
                a.late_onset_delay
            },
            late_input_gain: a.late_input_gain + (b.late_input_gain - a.late_input_gain) * t,
            tail_frames: a.tail_frames.max(b.tail_frames),
        }
    }

    /// Inject one source (dynamic object or non-LFE bed) into the 6 SDN walls
    /// and the front-protected late send buffer.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn inject_source(
        &mut self,
        pcm: &[f32],
        gain: f32,
        world_dir_windows: [f64; 3],
        p_s: [f32; 3],
        p_l: [f32; 3],
        dims: [f32; 3],
        early_norm: f32,
    ) {
        let frames = pcm.len();
        if frames == 0 || !gain.is_finite() || gain.abs().to_bits() < FLOOR_BITS {
            return;
        }
        // World-space drr_front_protect_db weighting (invariant to HeadPose rotation).
        let [world_az, world_el, _] = spherical(world_dir_windows);
        let coeff = -0.05 * ((world_az.cos() * world_el.cos()) as f32).max(0.0).powi(4);
        let start = coeff * self.protect.value(0);
        let end = coeff * self.protect.value(frames);
        let first = gain * 10f32.powf(start);
        let last = if end == start {
            first
        } else {
            gain * 10f32.powf(end)
        };
        let step = (last - first) / frames as f32;

        // Precompute per-wall source-to-wall delay and 1/(d_sw + d_wl) attenuation.
        let mut sw_int = [0usize; WALLS];
        let mut sw_frac = [0.0f32; WALLS];
        let mut wall_gain = [0.0f32; WALLS];
        for w in 0..WALLS {
            let (d_sw, d_wl, _) = wall_reflection_geometry(w, dims, p_s, p_l);
            let d_tot = (d_sw + d_wl).max(0.5);
            let delay_sw = REFERENCE_DELAY as f32 + d_sw * FS / SPEED_OF_SOUND_M_S;
            let clamped = delay_sw.clamp(0.0, (WALL_RING - frames - 4) as f32);
            let id = clamped as usize;
            sw_int[w] = id;
            sw_frac[w] = clamped - id as f32;
            wall_gain[w] = early_norm / d_tot;
        }

        let base_pos = self.wall_pos;
        if step == 0.0 {
            let send_gain = first;
            for (i, &raw) in pcm.iter().enumerate() {
                let x = clean(raw) * send_gain;
                if x == 0.0 {
                    continue;
                }
                self.late_send[i] += x;
                let write_i = base_pos.wrapping_add(i);
                for w in 0..WALLS {
                    let g = x * wall_gain[w];
                    let f = sw_frac[w];
                    let idx0 = write_i.wrapping_add(sw_int[w]) & WALL_RING_MASK;
                    let idx1 = (idx0 + 1) & WALL_RING_MASK;
                    let wbase = w * WALL_RING;
                    self.wall_in[wbase + idx0] += g * (1.0 - f);
                    self.wall_in[wbase + idx1] += g * f;
                }
            }
        } else {
            for (i, &raw) in pcm.iter().enumerate() {
                let send_gain = first + step * (i + 1) as u32 as f32;
                let x = clean(raw) * send_gain;
                if x == 0.0 {
                    continue;
                }
                self.late_send[i] += x;
                let write_i = base_pos.wrapping_add(i);
                for w in 0..WALLS {
                    let g = x * wall_gain[w];
                    let f = sw_frac[w];
                    let idx0 = write_i.wrapping_add(sw_int[w]) & WALL_RING_MASK;
                    let idx1 = (idx0 + 1) & WALL_RING_MASK;
                    let wbase = w * WALL_RING;
                    self.wall_in[wbase + idx0] += g * (1.0 - f);
                    self.wall_in[wbase + idx1] += g * f;
                }
            }
        }
    }
}

impl RoomReverbEngine for Room {
    fn reset(&mut self) {
        self.current = self.target;
        self.snap_fade = 0;
        self.gain = self.target_gain;
        self.gain_left = 0;
        self.protect = Ramp::new(self.protect.value(FADE));
        self.wall_in.fill(0.0);
        self.wall_pos = 0;
        self.wall_iir_state.iter_mut().for_each(Iir1State::reset);
        self.wall_allpass.iter_mut().for_each(Allpass1State::reset);
        self.scatter_lines.fill(0.0);
        self.scatter_pos = 0;
        self.listener_lines.fill(0.0);
        self.listener_pos = 0;
        self.thiran_l.iter_mut().for_each(ThiranState::reset);
        self.thiran_r.iter_mut().for_each(ThiranState::reset);
        self.shadow_l.iter_mut().for_each(HeadShadowState::reset);
        self.shadow_r.iter_mut().for_each(HeadShadowState::reset);
        Self::wall_targets(
            self.current.dims,
            self.current.head_radius_m,
            &HeadPose::default(),
            [0.0; 3],
            &mut self.wall_delay_l,
            &mut self.wall_delay_r,
            &mut self.wall_sin_theta,
        );
        self.fdn.reset();
        self.dvn.reset();
        self.active = false;
    }

    fn tail_frames(&self) -> usize {
        if self.target_gain == 0.0 {
            return self.gain_left;
        }
        if self.snap_fade > 0 {
            self.current.tail_frames.max(self.target.tail_frames)
        } else {
            self.current.tail_frames
        }
    }

    fn process_add(
        &mut self,
        scene: &SceneFrame<'_>,
        pose: &HeadPose,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let frames = scene
            .frames
            .min(out_l.len())
            .min(out_r.len())
            .min(self.late_send.len());
        if frames == 0 {
            return;
        }
        self.active = true;
        self.late_send[..frames].fill(0.0);

        // Determine current room dimensions and listener 6DoF RFU position.
        let snap_now = if self.snap_fade > 0 {
            let t = (FADE - self.snap_fade) as f32 / FADE as f32;
            Self::lerp_snapshot(&self.current, &self.target, t)
        } else {
            self.current
        };
        let dims = snap_now.dims;
        let p_l = if pose.flags & 3 == 3 {
            clamp_inside_room(pose.pos_xyz_m, dims)
        } else {
            [0.0; 3]
        };

        // Inject all dynamic objects (skipping nothing except zero-gain).
        for o in scene.objects {
            let p_s = clamp_inside_room(windows_to_rfu(o.raw_xyz_m), dims);
            self.inject_source(
                &o.pcm[..frames.min(o.pcm.len())],
                o.gain,
                o.raw_xyz_m,
                p_s,
                p_l,
                dims,
                snap_now.early_norm,
            );
        }

        // Inject all non-LFE bed channels. Discrete LFE is strictly bypassed (G2).
        for b in scene.beds {
            if b.channel == BedChannel::LowFrequency {
                continue;
            }
            // Far-field bed channels originate from the room center for wall-flight
            // geometry while preserving their world-space direction for front protection.
            self.inject_source(
                &b.pcm[..frames.min(b.pcm.len())],
                1.0,
                b.channel.direction(),
                [0.0; 3],
                p_l,
                dims,
                snap_now.early_norm,
            );
        }
        self.protect.advance(frames);

        // Compute target listener-to-wall delays and head-relative azimuth cues
        // for all 6 walls under current 3DoF/6DoF HeadPose.
        let mut target_dl = [0.0f32; WALLS];
        let mut target_dr = [0.0f32; WALLS];
        let mut target_sin = [0.0f32; WALLS];
        let head_r = snap_now.head_radius_m;
        Self::wall_targets(
            dims,
            head_r,
            pose,
            p_l,
            &mut target_dl,
            &mut target_dr,
            &mut target_sin,
        );

        let inv_frames = 1.0 / frames as f32;
        let step_dl: [f32; WALLS] =
            std::array::from_fn(|w| (target_dl[w] - self.wall_delay_l[w]) * inv_frames);
        let step_dr: [f32; WALLS] =
            std::array::from_fn(|w| (target_dr[w] - self.wall_delay_r[w]) * inv_frames);
        let step_sin: [f32; WALLS] =
            std::array::from_fn(|w| (target_sin[w] - self.wall_sin_theta[w]) * inv_frames);

        // Equal-power early-to-late crossfade weights around mixing time t_m:
        // early carries 0..t_m (1st + 2nd order SDN), late carries t_m+ (FDN + DVN).
        let [w_fdn, w_dvn] = self.fdn_dvn_mix;

        for i in 0..frames {
            // Smooth externalization gain ramp.
            if self.gain_left != 0 {
                self.gain += (self.target_gain - self.gain) / self.gain_left as f32;
                self.gain_left -= 1;
            }

            // Smooth snapshot coefficient interpolation (never runs invfreqz).
            let (
                wall_iir,
                scatter_gain,
                inter_delays,
                fdn_delays,
                fdn_damping,
                onset_delay,
                late_in_gain,
            ) = if self.snap_fade > 0 {
                let t = (FADE + 1 - self.snap_fade) as f32 / FADE as f32;
                let s = Self::lerp_snapshot(&self.current, &self.target, t);
                self.snap_fade -= 1;
                if self.snap_fade == 0 {
                    self.current = self.target;
                }
                (
                    s.wall_iir,
                    s.wall_scatter_gain,
                    s.wall_inter_delays,
                    s.fdn_delays,
                    s.fdn_damping,
                    s.late_onset_delay,
                    s.late_input_gain,
                )
            } else {
                (
                    self.current.wall_iir,
                    self.current.wall_scatter_gain,
                    self.current.wall_inter_delays,
                    self.current.fdn_delays,
                    self.current.fdn_damping,
                    self.current.late_onset_delay,
                    self.current.late_input_gain,
                )
            };

            // 1. Process 6 SDN wall nodes (1st-order + 2nd-order isotropic scattering).
            let mut wall_reflected = [0.0f32; WALLS];
            let mut scatter_in = [0.0f32; WALLS];
            for w in 0..WALLS {
                let sbase = w * SCATTER_RING;
                scatter_in[w] = self.scatter_lines
                    [sbase + (self.scatter_pos.wrapping_sub(inter_delays[w]) & SCATTER_RING_MASK)];
            }
            // Isotropic scattering across the 5 other walls: S_5 = (2/5) J_5 - I_5.
            let scat_sum: f32 = scatter_in.iter().sum();

            let mut early_l = 0.0f32;
            let mut early_r = 0.0f32;

            for w in 0..WALLS {
                let wbase = w * WALL_RING;
                let direct_in = self.wall_in[wbase + self.wall_pos];
                self.wall_in[wbase + self.wall_pos] = 0.0;

                // 2nd-order isotropic scattered contribution from the other 5 walls.
                let others_sum = scat_sum - scatter_in[w];
                let scattered = (0.4 * others_sum - scatter_in[w]) * scatter_gain;

                // Minimum-phase wall absorption IIR + per-wall unity-magnitude all-pass
                // phase diffuser (ensures equidistant opposing walls are non-in-phase).
                const WALL_AP_G: [f32; WALLS] = [0.55, -0.55, 0.62, -0.62, 0.48, -0.48];
                let absorbed = self.wall_iir_state[w].process(direct_in + scattered, wall_iir[w]);
                let filtered = self.wall_allpass[w].process(absorbed, WALL_AP_G[w]);
                wall_reflected[w] = filtered;

                // Write into listener-to-wall delay line and read via 3rd-order Thiran.
                let lbase = w * LISTENER_RING;
                self.listener_lines[lbase + self.listener_pos] = filtered;

                self.wall_delay_l[w] += step_dl[w];
                self.wall_delay_r[w] += step_dr[w];
                self.wall_sin_theta[w] += step_sin[w];

                let raw_l = self.thiran_l[w].read(
                    &self.listener_lines[lbase..lbase + LISTENER_RING],
                    LISTENER_RING_MASK,
                    self.listener_pos,
                    self.wall_delay_l[w],
                );
                let raw_r = self.thiran_r[w].read(
                    &self.listener_lines[lbase..lbase + LISTENER_RING],
                    LISTENER_RING_MASK,
                    self.listener_pos,
                    self.wall_delay_r[w],
                );

                // Per-reflection non-in-phase binaural rendering (head-shadowing ILD).
                let sin_t = self.wall_sin_theta[w];
                let ear_l = self.shadow_l[w].process(raw_l, sin_t, head_r);
                let ear_r = self.shadow_r[w].process(raw_r, -sin_t, head_r);
                early_l += ear_l;
                early_r += ear_r;
            }

            // Feed 1st-order wall outputs into inter-wall scatter lines (2nd-order only;
            // bounded decay keeps early energy concentrated in 0..50 ms).
            for (w, &reflected) in wall_reflected.iter().enumerate() {
                let sbase = w * SCATTER_RING;
                self.scatter_lines[sbase + self.scatter_pos] = reflected;
            }
            self.wall_pos = (self.wall_pos + 1) & WALL_RING_MASK;
            self.scatter_pos = (self.scatter_pos + 1) & SCATTER_RING_MASK;
            self.listener_pos = (self.listener_pos + 1) & LISTENER_RING_MASK;

            // 2. Late diffuse tail: 8-line 4-stage paraunitary Scattering-FDN + Binaural DVN.
            let fdn_lr = self.fdn.process(
                self.late_send[i],
                onset_delay,
                late_in_gain,
                &fdn_delays,
                &fdn_damping,
            );
            let dvn_lr =
                self.dvn
                    .process_fdn(&self.fdn.main_lines, &self.fdn.main_pos, &fdn_delays);
            let late_l = w_fdn * fdn_lr[0] + w_dvn * dvn_lr[0];
            let late_r = w_fdn * fdn_lr[1] + w_dvn * dvn_lr[1];

            // 3. Combine early SDN + late FDN/DVN scaled by externalization gain.
            if self.gain > 0.0 {
                out_l[i] += (early_l + late_l) * self.gain;
                out_r[i] += (early_r + late_r) * self.gain;
            }
        }

        // Snap smoothed per-wall parameters to exact targets at block end.
        self.wall_delay_l = target_dl;
        self.wall_delay_r = target_dr;
        self.wall_sin_theta = target_sin;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustfft::{FftPlanner, num_complex::Complex64};
    use std::f64::consts::TAU;

    #[test]
    fn wall_absorption_iir_is_strictly_minimum_phase_and_passive() {
        for rt60 in [0.1f32, 0.28, 0.5, 0.8] {
            for dim in [1.0f32, 4.2, 15.0, 30.0] {
                let mut cfg = HybridSpatialConfig {
                    max_direct_objects: 16,
                    hoa_order: 3,
                    decoder: crate::DecoderMode::BiMagLs,
                    reference: true,
                    head_radius_m: 0.0875,
                    near_field_dvf: false,
                    externalization: 1.0,
                    rt60_mid_s: rt60,
                    room_dims_m: [dim, dim * 1.1f32.min(30.0 / dim), dim],
                    drr_front_protect_db: 3.0,
                    lfe_gain_db: 0.0,
                    sofa_path: None,
                };
                cfg.room_dims_m[1] = (dim * 1.1).min(30.0);
                let snap = RoomSnapshot::prepare(&cfg);
                for f in snap.wall_iir.iter().chain(&snap.fdn_damping) {
                    // Pole at z = -a1 must lie strictly inside unit circle.
                    assert!(f.a1.abs() < 0.999, "unstable pole a1={}", f.a1);
                    // Zero at z = -b1/b0 must lie strictly inside unit circle (minimum-phase).
                    assert!(
                        f.b0 > 0.0 && (f.b1 / f.b0).abs() < 0.999,
                        "non-min-phase {f:?}"
                    );
                    // Passive at DC, mid, and Nyquist.
                    for omega in [0.0, 0.25 * PI, 0.5 * PI, PI] {
                        let m2 = f.mag_sq(omega);
                        assert!(m2 > 0.0 && m2 < 1.0, "non-passive mag_sq={m2} at {omega}");
                    }
                }
            }
        }
    }

    #[test]
    fn scattering_cascade_is_paraunitary() {
        // Impulse response of the 4-stage scattering cascade U(z) must preserve
        // total L2 energy for every input channel (||U e_k||_2^2 == 1).
        let scat_delays: [[usize; FDN_LINES]; FDN_STAGES] = std::array::from_fn(|s| {
            std::array::from_fn(|i| {
                ((SCAT_DELAYS_MS[s][i] * FS / 1000.0).round() as usize)
                    .clamp(1, SCAT_STAGE_RING - 2)
            })
        });
        for ch in 0..FDN_LINES {
            let mut scat_lines = vec![0.0f32; FDN_STAGES * FDN_LINES * SCAT_STAGE_RING];
            let mut scat_pos = [[0usize; FDN_LINES]; FDN_STAGES];
            let mut energy = 0.0f64;
            for n in 0..1024 {
                let mut x = [0.0f32; FDN_LINES];
                if n == 0 {
                    x[ch] = 1.0;
                }
                apply_orthogonal_stage(0, &mut x);
                for s in 0..FDN_STAGES {
                    let stage_base = s * FDN_LINES * SCAT_STAGE_RING;
                    for i in 0..FDN_LINES {
                        let line_base = stage_base + i * SCAT_STAGE_RING;
                        let p = scat_pos[s][i];
                        scat_lines[line_base + p] = x[i];
                        let d = scat_delays[s][i];
                        x[i] = scat_lines[line_base + (p.wrapping_sub(d) & SCAT_STAGE_MASK)];
                        scat_pos[s][i] = (p + 1) & SCAT_STAGE_MASK;
                    }
                    apply_orthogonal_stage(s + 1, &mut x);
                }
                for v in x {
                    energy += f64::from(v) * f64::from(v);
                }
            }
            assert!(
                (energy - 1.0).abs() < 1e-5,
                "channel {ch} paraunitary energy {energy}"
            );
        }
    }

    #[test]
    fn binaural_dvn_has_balanced_jitter_single_nyquist_bin_and_sinc_coherence() {
        let head_r = 0.0875f32;
        let mut dvn = BinauralDvn::new(head_r);
        let max_itd = (2.0 * head_r / SPEED_OF_SOUND_M_S) * FS;

        // Verify 1,500 pulses/s spacing and balanced positive & negative jitter in [-d/c, +d/c].
        let mut pos_count = 0usize;
        let mut neg_count = 0usize;
        let mut mean_jitter = 0.0f32;
        for tap in &dvn.taps {
            assert!(
                tap.jitter_samples.abs() <= max_itd + 1e-4,
                "jitter {} exceeds ±d/c ({max_itd})",
                tap.jitter_samples
            );
            if tap.jitter_samples > 0.0 {
                pos_count += 1;
            } else {
                neg_count += 1;
            }
            mean_jitter += tap.jitter_samples;
        }
        assert_eq!(pos_count, DVN_PULSES / 2);
        assert_eq!(neg_count, DVN_PULSES / 2);
        assert!(
            mean_jitter.abs() < 1e-3,
            "unbalanced jitter sum {mean_jitter}"
        );

        // Render impulse response of DVN (impulse on all 8 lines) and check single real Nyquist bin.
        let n_ir = 4096usize;
        let zero_delays = [0usize; FDN_LINES];
        let mut lines = vec![0.0f32; FDN_LINES * FDN_MAX_DELAY];
        let mut pos = [0usize; FDN_LINES];
        let mut ir_l = vec![0.0f32; n_ir];
        let mut ir_r = vec![0.0f32; n_ir];
        for i in 0..n_ir {
            for ch in 0..FDN_LINES {
                lines[ch * FDN_MAX_DELAY + pos[ch]] = if i == 0 { 1.0 } else { 0.0 };
                pos[ch] = (pos[ch] + 1) & FDN_RING_MASK;
            }
            let [l, r] = dvn.process_fdn(&lines, &pos, &zero_delays);
            ir_l[i] = l;
            ir_r[i] = r;
        }
        let mut planner = FftPlanner::<f64>::new();
        let fft_ir = planner.plan_fft_forward(n_ir);
        let mut spec_l: Vec<Complex64> = ir_l
            .iter()
            .map(|&v| Complex64::new(f64::from(v), 0.0))
            .collect();
        let mut spec_r: Vec<Complex64> = ir_r
            .iter()
            .map(|&v| Complex64::new(f64::from(v), 0.0))
            .collect();
        fft_ir.process(&mut spec_l);
        fft_ir.process(&mut spec_r);

        // Even-length FFT has a single real Nyquist bin at n_ir / 2.
        assert!(spec_l[n_ir / 2].im.abs() < 1e-12);
        assert!(spec_r[n_ir / 2].im.abs() < 1e-12);

        // Measure signed IC(f) over 24 blocks of 8 mutually uncorrelated noise streams
        // (matching the 8 uncorrelated lines of the Scattering-FDN).
        dvn.reset();
        lines.fill(0.0);
        pos = [0; FDN_LINES];
        let n = 4096usize;
        let fft = planner.plan_fft_forward(n);
        let mut s_ll = vec![0.0f64; n / 2 + 1];
        let mut s_rr = vec![0.0f64; n / 2 + 1];
        let mut s_lr = vec![0.0f64; n / 2 + 1];
        let mut rng = 0x1234_5678u32;
        for _ in 0..24 {
            let mut bl = vec![Complex64::new(0.0, 0.0); n];
            let mut br = vec![Complex64::new(0.0, 0.0); n];
            for i in 0..n {
                for ch in 0..FDN_LINES {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    lines[ch * FDN_MAX_DELAY + pos[ch]] = (rng as i32 as f32) / (i32::MAX as f32);
                    pos[ch] = (pos[ch] + 1) & FDN_RING_MASK;
                }
                let [l, r] = dvn.process_fdn(&lines, &pos, &zero_delays);
                bl[i].re = f64::from(l);
                br[i].re = f64::from(r);
            }
            fft.process(&mut bl);
            fft.process(&mut br);
            for k in 0..=n / 2 {
                s_ll[k] += bl[k].norm_sqr();
                s_rr[k] += br[k].norm_sqr();
                s_lr[k] += (bl[k] * br[k].conj()).re;
            }
        }

        let centers = [
            500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0,
            6300.0, 8000.0,
        ];
        let mut sq_err = 0.0f64;
        for center in centers {
            let lo = (center / 2_f64.powf(1.0 / 6.0) * n as f64 / f64::from(FS)).round() as usize;
            let hi = (center * 2_f64.powf(1.0 / 6.0) * n as f64 / f64::from(FS)).round() as usize;
            let (mut ll, mut rr, mut lr, mut expected) = (0.0, 0.0, 0.0, 0.0);
            for k in lo..hi {
                ll += s_ll[k];
                rr += s_rr[k];
                lr += s_lr[k];
                let kd = TAU * (k as f64 * f64::from(FS) / n as f64) * 0.175 / 343.0;
                expected += kd.sin() / kd;
            }
            let ic = lr / (ll * rr).sqrt();
            expected /= (hi - lo) as f64;
            sq_err += (ic - expected).powi(2);
        }
        let rms = (sq_err / centers.len() as f64).sqrt();
        assert!(rms < 0.15, "DVN IC(f) RMS error {rms:.4} >= 0.15");
    }
}
