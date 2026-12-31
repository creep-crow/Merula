//! Control-thread preparation of measured, 48 kHz HRIRs. The FIR carries the
//! directional spectrum and its minimum-phase delay. Only the remaining
//! interaural delay goes into the renderer's two fractional delay lines.
use crate::{
    BinauralError,
    hrtf::{Kernel, TAPS},
};
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex64 as C};
use std::{
    f64::consts::{FRAC_1_SQRT_2, PI},
    sync::Arc,
};

const MAX_DELAY: f64 = 64.0;
const OVERSAMPLE: usize = 10;
/// Relative floor used when inverting the measured common transfer function.
/// Keeping this explicit makes the conditioning policy inspectable on the
/// control plane without retaining FFT work buffers in the renderer.
pub const CTF_FLOOR_RATIO: f32 = 1e-6;

/// Un-inverted diffuse-field common transfer function used to normalize DTFs.
#[derive(Clone, Debug, PartialEq)]
pub struct CommonTransferFunction {
    pub sample_rate_hz: u32,
    pub fft_len: usize,
    /// RMS magnitude spectrum C(f) over the non-negative FFT bins.
    pub magnitude: Vec<f32>,
    /// Joint binaural power scale. FRAC_1_SQRT_2 is -3.01 dB and keeps
    /// |D_L|^2 + |D_R|^2 at unity after bilateral normalization.
    pub joint_power_scale: f32,
}

/// Control-plane summary of the CTF inversion guard.  This is derived from
/// the retained magnitude spectrum and contains no FFT storage or provenance
/// that could reach `process_block`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CtfConditioning {
    pub max_magnitude: f32,
    pub min_magnitude: f32,
    pub floor_magnitude: f32,
    pub conditioned_min_magnitude: f32,
    pub dynamic_range_db: f32,
}

impl CtfConditioning {
    pub fn is_valid(self) -> bool {
        self.max_magnitude.is_finite()
            && self.min_magnitude.is_finite()
            && self.floor_magnitude.is_finite()
            && self.conditioned_min_magnitude.is_finite()
            && self.max_magnitude > 0.
            && self.floor_magnitude > 0.
            && self.conditioned_min_magnitude > 0.
            && self.dynamic_range_db.is_finite()
    }
}

impl CommonTransferFunction {
    /// Return the deterministic floor and dynamic range used by DFEQ.
    /// Values below the floor are clipped before inversion in `prepare`.
    pub fn conditioning(&self) -> CtfConditioning {
        let mut min_magnitude = f32::INFINITY;
        let mut max_magnitude = 0.0_f32;
        for &value in &self.magnitude {
            if value.is_finite() && value >= 0. {
                min_magnitude = min_magnitude.min(value);
                max_magnitude = max_magnitude.max(value);
            }
        }
        let floor_magnitude = max_magnitude * CTF_FLOOR_RATIO;
        let conditioned_min_magnitude = min_magnitude.max(floor_magnitude);
        let dynamic_range_db = if max_magnitude > 0. && conditioned_min_magnitude > 0. {
            20. * (max_magnitude / conditioned_min_magnitude).log10()
        } else {
            f32::INFINITY
        };
        CtfConditioning {
            max_magnitude,
            min_magnitude,
            floor_magnitude,
            conditioned_min_magnitude,
            dynamic_range_db,
        }
    }
}

fn invalid(reason: &str) -> BinauralError {
    BinauralError::SofaLoadFailed(reason.into())
}

/// Zero-extend both ends before cubic interpolation. In particular a pulse at
/// sample zero must have the same relative threshold crossing as a late pulse.
fn onset(samples: &[f32], oversampled: &mut Vec<f64>) -> f64 {
    oversampled.clear();
    let mut peak = 0.0_f64;
    let [mut a, mut b, mut c] = [0.0; 3];
    for d in samples.iter().copied().chain([0.0; 3]).map(f64::from) {
        let linear = 0.5 * (c - a);
        let quadratic = a - 2.5 * b + 2.0 * c - 0.5 * d;
        let cubic = 0.5 * (d - a) + 1.5 * (b - c);
        for i in 0..OVERSAMPLE {
            let t = i as f64 / OVERSAMPLE as f64;
            let amplitude = (b + t * (linear + t * (quadratic + t * cubic))).abs();
            peak = peak.max(amplitude);
            oversampled.push(amplitude);
        }
        [a, b, c] = [b, c, d];
    }
    let threshold = 0.1 * peak; // −20 dB relative to this ear's interpolated peak
    let i = oversampled
        .iter()
        .position(|&x| x >= threshold)
        .unwrap_or(0);
    let offset = if i == 0 {
        0.0
    } else {
        (oversampled[i] - threshold) / (oversampled[i] - oversampled[i - 1])
    };
    (i as f64 - offset) / OVERSAMPLE as f64 - 2.0
}

/// Preserve negative DC as a sign outside the real logarithm. With a DC
/// blocker, roundoff in the sum must not randomly invert neighbouring filters.
fn polarity(samples: &[f32]) -> f64 {
    let dc = samples.iter().copied().map(f64::from).sum::<f64>();
    let peak = samples.iter().map(|v| v.abs()).fold(0.0, f32::max);
    if dc.abs() > 1e-3 * f64::from(peak) {
        dc.signum()
    } else {
        samples
            .iter()
            .find(|x| x.abs() >= 0.5 * peak)
            .map_or(1.0, |x| f64::from(x.signum()))
    }
}

struct Analysis {
    forward: Arc<dyn RealToComplex<f64>>,
    inverse: Arc<dyn ComplexToReal<f64>>,
    scratch: Vec<C>,
    time: Vec<f64>,
    bins: Vec<C>,
    left: Vec<C>,
    low_pass_power: Vec<f64>,
    oversampled: Vec<f64>,
}

impl Analysis {
    fn new(taps: usize) -> Self {
        let n = (8 * taps.max(TAPS)).next_power_of_two();
        let mut planner = RealFftPlanner::<f64>::new();
        let forward = planner.plan_fft_forward(n);
        let inverse = planner.plan_fft_inverse(n);
        let scratch = vec![C::default(); forward.get_scratch_len().max(inverse.get_scratch_len())];
        // The same second-order Butterworth is applied to both ears before
        // correlation. Its phase cancels, leaving |B(f)|². Prewarp the 750 Hz
        // corner and include the entire IIR tail, even for very short HRIRs.
        let corner = (PI * 750.0 / 48_000.0).tan();
        let low_pass_power = (0..=n / 2)
            .map(|k| {
                let w = (PI * k as f64 / n as f64).tan() / corner;
                1.0 / (1.0 + w.powi(4))
            })
            .collect();
        Self {
            time: forward.make_input_vec(),
            bins: forward.make_output_vec(),
            left: forward.make_output_vec(),
            forward,
            inverse,
            scratch,
            low_pass_power,
            oversampled: Vec::with_capacity((taps.max(TAPS) + 3) * OVERSAMPLE),
        }
    }

    fn fft(&mut self) -> Result<(), BinauralError> {
        self.forward
            .process_with_scratch(&mut self.time, &mut self.bins, &mut self.scratch)
            .map_err(|_| invalid("HRIR forward transform failed"))
    }

    fn ifft(&mut self) -> Result<(), BinauralError> {
        self.inverse
            .process_with_scratch(&mut self.bins, &mut self.time, &mut self.scratch)
            .map_err(|_| invalid("HRIR inverse transform failed"))
    }

    fn spectrum(&mut self, samples: &[f32]) -> Result<(), BinauralError> {
        for (to, &from) in self.time.iter_mut().zip(samples) {
            *to = f64::from(from);
        }
        self.time[samples.len()..].fill(0.0);
        self.fft()
    }

    /// R−L in samples. Optionally accumulate this direction's contribution
    /// to the common transfer function while the two spectra are available.
    fn delay(
        &mut self,
        left: &[f32],
        right: &[f32],
        diffuse: Option<(&mut [f64], f64)>,
    ) -> Result<f64, BinauralError> {
        let arrival = onset(right, &mut self.oversampled) - onset(left, &mut self.oversampled);
        self.spectrum(left)?;
        std::mem::swap(&mut self.left, &mut self.bins);
        self.spectrum(right)?;
        if let Some((power, weight)) = diffuse {
            for ((p, l), r) in power.iter_mut().zip(&self.left).zip(&self.bins) {
                *p += weight * (l.norm_sqr() + r.norm_sqr());
            }
        }
        let mut energy = [0.0; 2];
        let nyquist = self.bins.len() - 1;
        for (k, ((r, l), &gain)) in self
            .bins
            .iter_mut()
            .zip(&self.left)
            .zip(&self.low_pass_power)
            .enumerate()
        {
            let scale = if k == 0 || k == nyquist {
                gain
            } else {
                2.0 * gain
            };
            energy[0] += scale * l.norm_sqr();
            energy[1] += scale * r.norm_sqr();
            *r *= l.conj() * gain;
        }
        self.ifft()?;
        let (mut i, mut peak) = (0, 0.0);
        for (k, &v) in self.time.iter().enumerate() {
            // Absolute correlation also locates intentionally inverted IRs.
            if v.abs() > peak {
                (i, peak) = (k, v.abs());
            }
        }
        // Weak bass or an incoherent pair cannot give a reliable LF peak.
        // Conversely, pre-ringing can move the first threshold crossing many
        // samples, so never average it into a well-supported correlation.
        if peak <= 0.5 * (energy[0] * energy[1]).sqrt()
            || [left, right].into_iter().zip(energy).any(|(ir, e)| {
                let broadband = ir.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
                e < 1e-5 * self.time.len() as f64 * broadband
            })
        {
            return Ok(arrival);
        }
        let n = self.time.len();
        let before = self.time[(i + n - 1) % n];
        let after = self.time[(i + 1) % n];
        let curvature = before + after - 2.0 * self.time[i];
        let fraction = if curvature == 0.0 {
            0.0
        } else {
            0.5 * (before - after) / curvature
        };
        let lag = if i > n / 2 {
            i as f64 - n as f64
        } else {
            i as f64
        };
        Ok(lag + fraction)
    }

    /// The real cepstrum and causal lifter are linear on log magnitude.
    /// Subtracting log |C| before lifting computes the same minimum-phase
    /// quotient as H_min / C_min, cancelling pure arrival delay analytically.
    fn factor(&mut self, out: &mut [f32; TAPS], sign: f64) -> Result<(), BinauralError> {
        self.ifft()?;
        let n = self.time.len();
        let scale = 1.0 / n as f64;
        self.time[0] *= scale;
        self.time[n / 2] *= scale;
        for x in &mut self.time[1..n / 2] {
            *x *= 2.0 * scale;
        }
        self.time[n / 2 + 1..].fill(0.0);
        self.fft()?;
        for x in &mut self.bins {
            *x = x.exp();
        }
        self.ifft()?;
        for (x, &v) in out.iter_mut().zip(&self.time) {
            *x = (sign * v * scale) as f32;
        }
        Ok(())
    }

    fn kernel(
        &mut self,
        ir: &[f32],
        inverse_ctf: &[f64],
        out: &mut [f32; TAPS],
    ) -> Result<(), BinauralError> {
        let sign = polarity(ir);
        self.spectrum(ir)?;
        for (h, &eq) in self.bins.iter_mut().zip(inverse_ctf) {
            let dtf = (h.norm() * eq).clamp(1e-6, 8.0);
            *h = C::new((dtf * FRAC_1_SQRT_2).ln(), 0.0);
        }
        self.factor(out, sign)?;
        // Smooth only the last eighth of the retained response.
        for (i, sample) in out[TAPS * 7 / 8..].iter_mut().enumerate() {
            *sample *= (0.5 + 0.5 * (PI * (i + 1) as f64 / (TAPS / 8) as f64).cos()) as f32;
        }
        if minimum_phase(out) {
            return Ok(());
        }
        // Truncation can put a deep notch just outside the unit circle.
        // Factor the finite FIR again, preserving its actual magnitude.
        self.spectrum(out)?;
        for h in &mut self.bins {
            *h = C::new(h.norm().max(1e-12).ln(), 0.0);
        }
        self.factor(out, sign)?;
        stabilize(out)
    }
}

/// Infrequent numerical guard for near-unit zeros after FIR truncation.
pub(crate) fn stabilize(out: &mut [f32; TAPS]) -> Result<(), BinauralError> {
    if minimum_phase(out) {
        return Ok(());
    }
    // Residual near-unit zeros at finite FFT resolution move radially
    // inward under h[k] *= r^k. Apply the smallest tested contraction.
    let original = *out;
    let mut contraction = 1e-5;
    while contraction < 0.05 {
        let mut gain = 1.0_f64;
        for (x, &v) in out.iter_mut().zip(&original) {
            *x = (f64::from(v) * gain) as f32;
            gain *= 1.0 - contraction;
        }
        if minimum_phase(out) {
            return Ok(());
        }
        contraction *= 2.0;
    }
    Err(invalid("Unstable minimum-phase DTF after truncation"))
}

/// Schur step-down criterion, applied to the actual quantized coefficients.
pub(crate) fn minimum_phase(fir: &[f32; TAPS]) -> bool {
    let mut a = fir.map(f64::from);
    let mut b = [0.0; TAPS];
    let (mut p, mut q) = (&mut a, &mut b);
    for n in (1..TAPS).rev() {
        let reflection = p[n] / p[0];
        if !reflection.is_finite() || reflection.abs() >= 1.0 {
            return false;
        }
        for i in 0..n {
            q[i] = p[i] - reflection * p[n - i];
        }
        std::mem::swap(&mut p, &mut q);
    }
    true
}

/// Low-frequency delay carried by the prepared FIRs, in 48 kHz samples.
/// Sparse-grid reconstruction interpolates *total* ITD, then removes this
/// contribution once from each synthesized kernel.
pub(crate) fn intrinsic_delay(kernels: &[Kernel]) -> Result<Vec<f32>, BinauralError> {
    let mut analysis = Analysis::new(TAPS);
    kernels
        .iter()
        .map(|k| {
            analysis
                .delay(&k.ears[0], &k.ears[1], None)
                .map(|v| v as f32)
        })
        .collect()
}

pub(crate) fn prepare(
    directions: &[[f32; 3]],
    weights: &[f32],
    ir: &[f32],
    taps: usize,
    delays: &[[f32; 2]],
) -> Result<(Vec<Kernel>, Vec<f32>, CommonTransferFunction), BinauralError> {
    let rows = directions.len();
    if !(1..=8192).contains(&rows)
        || !(1..=4096).contains(&taps)
        || delays.len() != rows
        || weights.len() != rows
        || ir.len() != rows * 2 * taps
        || !directions.iter().flatten().all(|v| v.is_finite())
        || !delays.iter().flatten().all(|v| v.is_finite())
        || !weights.iter().all(|v| v.is_finite() && *v >= 0.0)
        || !ir.iter().all(|v| v.is_finite() && v.abs() < 1e6)
    {
        return Err(invalid(
            "Invalid HRIR, directions, solid angles or Data.Delay",
        ));
    }
    let area = weights.iter().copied().map(f64::from).sum::<f64>();
    if area == 0.0 {
        return Err(invalid("Empty HRIR solid angle"));
    }
    if ir
        .chunks_exact(taps)
        .any(|x| x.iter().all(|v| v.abs() < 1e-12))
    {
        return Err(invalid("Silent HRIR"));
    }

    let mut analysis = Analysis::new(taps);
    let mut common = vec![0.0; analysis.bins.len()];
    let mut measured = Vec::with_capacity(rows);
    for ((pair, &weight), &[l, r]) in ir.chunks_exact(2 * taps).zip(weights).zip(delays) {
        let (left, right) = pair.split_at(taps);
        // Sum w_i (|H_L|² + |H_R|²) / 8π, using the actual area sum to
        // absorb quadrature rounding. Working storage is independent of M.
        let contribution = f64::from(weight) / (2.0 * area);
        let lag = analysis.delay(left, right, Some((&mut common, contribution)))?;
        let delay = lag + (f64::from(r) - f64::from(l));
        if !delay.is_finite() || delay.abs() > MAX_DELAY + 1e-6 {
            return Err(invalid("Implausible HRIR ITD including Data.Delay"));
        }
        measured.push(delay);
    }
    let magnitude = common.iter().map(|power| power.sqrt() as f32).collect();
    let floor = common.iter().copied().fold(0.0, f64::max).sqrt() * f64::from(CTF_FLOOR_RATIO);
    for power in &mut common {
        *power = power.sqrt().max(floor).recip();
    }

    let mut kernels = Vec::with_capacity(rows);
    let mut intrinsic_delays = Vec::with_capacity(rows);
    for (pair, delay) in ir.chunks_exact(2 * taps).zip(measured) {
        let mut kernel = Kernel::default();
        for (ear, response) in kernel.ears.iter_mut().zip(pair.chunks_exact(taps)) {
            analysis.kernel(response, &common, ear)?;
        }
        // Measure both sides of the decomposition with the same LF weighting.
        // This includes any change in differential phase from finite length.
        let inherent = analysis.delay(&kernel.ears[0], &kernel.ears[1], None)?;
        kernel.itd = (delay - inherent) as f32;
        if !kernel.itd.is_finite() || kernel.itd.abs() > MAX_DELAY as f32 {
            return Err(invalid("Implausible residual DTF delay"));
        }
        kernels.push(kernel);
        intrinsic_delays.push(inherent as f32);
    }
    Ok((
        kernels,
        intrinsic_delays,
        CommonTransferFunction {
            sample_rate_hz: crate::SAMPLE_RATE_HZ,
            fft_len: analysis.time.len(),
            magnitude,
            joint_power_scale: FRAC_1_SQRT_2 as f32,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const DIRS: [[f32; 3]; 2] = [[0., 1., 0.], [0., -1., 0.]];

    #[test]
    fn solid_angle_power_preserves_polarity_and_fractional_arrival() {
        // Same source colour but unequal areas, measurement gains and signs.
        let mut ir = [0.0; 4 * 32];
        for (ear, (gain, pos)) in
            ir.chunks_exact_mut(32)
                .zip([(-0.75, 0), (0.25, 13), (0.125, 19), (-0.5, 2)])
        {
            ear[pos] = gain;
            ear[pos + 1] = -0.25 * gain;
        }
        let area = [PI as f32, (3.0 * PI) as f32];
        let delay = [[48., 49.375], [9.125, 9.]];
        let (kernels, _, _) = prepare(&DIRS, &area, &ir, 32, &delay).unwrap();
        let norm =
            (0.25_f32 * (0.75 * 0.75 + 0.25 * 0.25) + 0.75 * (0.125 * 0.125 + 0.5 * 0.5)).sqrt();
        for ((k, lag), levels) in kernels
            .iter()
            .zip([14.375, -17.125])
            .zip([[-0.75, 0.25], [0.125, -0.5]])
        {
            assert!((k.itd - lag).abs() < 1e-5);
            for (fir, level) in k.ears.iter().zip(levels) {
                assert!((fir[0] - level / norm).abs() < 1e-6);
                assert!(fir[1..].iter().all(|v| v.abs() < 1e-6));
            }
        }
    }

    #[test]
    fn common_transfer_function_exposes_uninverted_rms_power() {
        let taps = 32;
        let mut ir = [0.0_f32; 4 * 32];
        ir[0] = 0.75;
        ir[taps + 1] = 0.5;
        ir[2 * taps + 2] = 0.25;
        ir[3 * taps + 3] = 0.125;
        let weights = [1.0_f32, 3.0];
        let (kernels, _, ctf) = prepare(&DIRS, &weights, &ir, taps, &[[0., 0.], [0., 0.]]).unwrap();
        assert_eq!(kernels.len(), 2);
        assert_eq!(ctf.sample_rate_hz, crate::SAMPLE_RATE_HZ);
        assert_eq!(ctf.fft_len, ctf.magnitude.len().saturating_sub(1) * 2);
        assert_eq!(ctf.joint_power_scale, FRAC_1_SQRT_2 as f32);
        let expected_dc = ((weights[0] as f64 * (0.75_f64.powi(2) + 0.5_f64.powi(2))
            + weights[1] as f64 * (0.25_f64.powi(2) + 0.125_f64.powi(2)))
            / (2.0 * f64::from(weights[0] + weights[1])))
        .sqrt() as f32;
        assert!((ctf.magnitude[0] - expected_dc).abs() < 1e-6);
        let conditioning = ctf.conditioning();
        assert!(conditioning.is_valid());
        assert_eq!(
            conditioning.floor_magnitude,
            conditioning.max_magnitude * CTF_FLOOR_RATIO
        );
        assert!(conditioning.conditioned_min_magnitude >= conditioning.floor_magnitude);
    }

    #[test]
    fn common_transfer_function_matches_independent_quadrature_at_every_bin() {
        let taps = 32;
        let weights = [1.0_f32, 3.0];
        let mut ir = [0.0_f32; 4 * 32];
        for (index, sample) in ir.iter_mut().enumerate() {
            let n = (index % taps) as f32;
            *sample = (0.07 * n + 0.13 * (index / taps) as f32).sin() * (1.0 + 0.01 * n);
        }
        let (_, _, ctf) = prepare(&DIRS, &weights, &ir, taps, &[[0., 0.], [0., 0.]]).unwrap();
        let area = f64::from(weights.iter().sum::<f32>());
        assert_eq!(ctf.magnitude.len(), ctf.fft_len / 2 + 1);
        for (k, &magnitude) in ctf.magnitude.iter().enumerate() {
            let omega = 2.0 * PI * k as f64 / ctf.fft_len as f64;
            let power = ir
                .chunks_exact(2 * taps)
                .zip(weights)
                .map(|(pair, weight)| {
                    let response = |samples: &[f32]| {
                        samples
                            .iter()
                            .enumerate()
                            .map(|(n, &value)| C::from_polar(f64::from(value), -omega * n as f64))
                            .sum::<C>()
                            .norm_sqr()
                    };
                    f64::from(weight) * (response(&pair[..taps]) + response(&pair[taps..]))
                })
                .sum::<f64>()
                / (2.0 * area);
            assert!((magnitude - power.sqrt() as f32).abs() < 1e-5, "bin {k}");
        }
    }

    #[test]
    fn dispersive_ears_count_minimum_phase_delay_once() {
        // Complementary two-tap filters have constant joint power. Their
        // phase delay is frequency dependent, even at low frequencies.
        let mut ir = [0.0; 64];
        ir[3..5].copy_from_slice(&[1., -0.75]);
        ir[48..50].copy_from_slice(&[1., 0.75]);
        let kernel = prepare(&DIRS[..1], &[1.0], &ir, 32, &[[0.5, 0.875]])
            .unwrap()
            .0[0];
        assert!((kernel.itd - 13.375).abs() < 1e-5);
        for hz in [31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500.] {
            let omega = TAU * hz / 48_000.0;
            let response = |samples: &[f32]| -> C {
                samples
                    .iter()
                    .enumerate()
                    .map(|(i, &v)| C::from_polar(f64::from(v), -omega * i as f64))
                    .sum()
            };
            let raw = response(&ir[..32]) / response(&ir[32..]) * C::from_polar(1.0, omega * 0.375);
            let rendered = response(&kernel.ears[0]) / response(&kernel.ears[1])
                * C::from_polar(1.0, omega * f64::from(kernel.itd));
            let ratio = rendered / raw;
            assert!(ratio.arg().abs() / omega < 1e-4, "{hz} Hz");
            assert!((ratio.norm() - 1.0).abs() < 1e-6, "{hz} Hz");
        }
    }

    #[test]
    fn interpolated_onset_and_low_pass_recover_subsample_lags() {
        let pulse = |t: f64, gain: f64| {
            std::array::from_fn::<_, 64, _>(|i| {
                (gain * (-0.5 * ((i as f64 - t) / 2.5).powi(2)).exp()) as f32
            })
        };
        let left = pulse(24.0, 1.0);
        let mut right = pulse(38.375, 0.5);
        let mut tmp = Vec::new();
        let arrival = onset(&right, &mut tmp) - onset(&left, &mut tmp);
        assert!((arrival - 14.375).abs() < 0.03);
        // A high-frequency precursor easily fools a broadband threshold.
        right[2..7].copy_from_slice(&[0.025, -0.1, 0.15, -0.1, 0.025]);
        assert!(onset(&right, &mut tmp) < onset(&left, &mut tmp));
        let mut analysis = Analysis::new(64);
        let lag = analysis.delay(&left, &right, None).unwrap();
        assert!((lag - 14.375).abs() < 0.002);
        let mirrored = analysis.delay(&right, &left, None).unwrap();
        assert!((lag + mirrored).abs() < 1e-8);
    }

    #[test]
    fn deep_notch_filters_are_checked_after_quantisation() {
        let mut f = [0.0; TAPS];
        f[..3].copy_from_slice(&[1., -1.5, 0.5625]); // repeated root at 0.75
        assert!(minimum_phase(&f));
        f[..3].copy_from_slice(&[1., -1.75, 0.625]); // 1.25 and 0.5
        assert!(!minimum_phase(&f));
        f[..3].copy_from_slice(&[1., -1., 0.]);
        assert!(!minimum_phase(&f));
    }

    #[test]
    fn invalid_dimensions_silence_and_implausible_delays_fail_closed() {
        let invalid = |weights: &[f32], ir: &[f32], taps, delay| {
            assert!(matches!(
                prepare(&DIRS[..1], weights, ir, taps, &[delay]).map(|(k, _, _)| k),
                Err(BinauralError::SofaLoadFailed(_))
            ));
        };
        invalid(&[1.], &[], 0, [0., 0.]);
        invalid(&[1.], &[1.], 1, [0., 0.]);
        invalid(&[1.], &[1., 0.], 1, [0., 0.]);
        invalid(&[1.], &[1., f32::NAN], 1, [0., 0.]);
        invalid(&[0.], &[1., 1.], 1, [0., 0.]);
        invalid(&[-1.], &[1., 1.], 1, [0., 0.]);
        invalid(&[1.], &[1., 1.], 1, [0., f32::INFINITY]);
        invalid(&[1.], &[1., 1.], 1, [8., 73.]);
    }
}
