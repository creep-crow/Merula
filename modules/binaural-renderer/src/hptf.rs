//! Control thread only. Real cepstrum with a causal lifter.
use rustfft::{FftPlanner, num_complex::Complex32 as C};
use std::f64::consts::PI;
use std::fmt;
pub mod fir_finalize;
pub mod fr_compile;
pub mod l1_personal;
pub use fir_finalize::*;
pub use fr_compile::*;
pub use l1_personal::*;

const ANCHOR_HZ: f32 = 1_000.;
const ANCHOR_TOLERANCE_HZ: f32 = 1.;
const MIN_FREQUENCY_HZ: f32 = 20.;
const MAX_FREQUENCY_HZ: f32 = 20_000.;

/// A measured magnitude response in dB. Frequencies may be irregularly
/// spaced, but must be strictly increasing. The values are magnitudes at the
/// same reference plane, not phase or complex transfer-function samples.
#[derive(Clone, Debug, PartialEq)]
pub struct FrequencyResponse {
    pub frequencies_hz: Vec<f32>,
    pub db: Vec<f32>,
}

impl FrequencyResponse {
    pub fn new(frequencies_hz: Vec<f32>, db: Vec<f32>) -> Result<Self, CalibrationError> {
        if frequencies_hz.len() != db.len() || frequencies_hz.len() < 2 {
            return Err(CalibrationError::MismatchedGrid);
        }
        if frequencies_hz.iter().any(|f| !f.is_finite() || *f <= 0.)
            || db.iter().any(|v| !v.is_finite())
        {
            return Err(CalibrationError::NonFinite);
        }
        if frequencies_hz.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(CalibrationError::NonMonotonicGrid);
        }
        Ok(Self { frequencies_hz, db })
    }

    fn anchor(&self) -> Result<f32, CalibrationError> {
        if self
            .frequencies_hz
            .iter()
            .any(|f| (*f - ANCHOR_HZ).abs() <= ANCHOR_TOLERANCE_HZ)
        {
            Ok(self.sample(ANCHOR_HZ))
        } else {
            Err(CalibrationError::MissingAnchor)
        }
    }

    fn sample(&self, hz: f32) -> f32 {
        debug_assert!(hz > 0.);
        if hz <= self.frequencies_hz[0] {
            return self.db[0];
        }
        if hz >= *self.frequencies_hz.last().unwrap() {
            return *self.db.last().unwrap();
        }
        let hi = self.frequencies_hz.partition_point(|f| *f < hz);
        let lo = hi - 1;
        let x0 = self.frequencies_hz[lo].ln();
        let x1 = self.frequencies_hz[hi].ln();
        let t = (hz.ln() - x0) / (x1 - x0);
        self.db[lo] + (self.db[hi] - self.db[lo]) * t
    }

    fn validate_band(&self) -> Result<(), CalibrationError> {
        if self.frequencies_hz[0] > MIN_FREQUENCY_HZ
            || *self.frequencies_hz.last().unwrap() < MAX_FREQUENCY_HZ
        {
            return Err(CalibrationError::InsufficientBand);
        }
        Ok(())
    }
}

/// One directional pair from a 5128 SOFA file. `weight` is the spherical
/// Voronoi solid angle in steradians. The two responses use magnitude dB.
#[derive(Clone, Debug, PartialEq)]
pub struct SofaDirectionResponse {
    pub weight: f32,
    pub left: FrequencyResponse,
    pub right: FrequencyResponse,
}

/// P3.1 inputs. `sofa` may be omitted for the documented two-curve fallback
/// using only the 5128 headphone response and a compatible 5128 DF response.
#[derive(Clone, Debug)]
pub struct Hptf5128Input {
    pub headphone: FrequencyResponse,
    pub diffuse_field: FrequencyResponse,
    pub sofa: Option<Vec<SofaDirectionResponse>>,
    /// Some exports store the inverse DF compensation. Such a curve is
    /// explicitly negated before it is used as the positive DF response.
    pub diffuse_field_is_inverse_compensation: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationOptions {
    pub max_boost_db: f32,
    pub max_slope_db_per_octave: f32,
    pub smooth_narrow_octaves: f32,
    pub smooth_wide_octaves: f32,
}

impl Default for CalibrationOptions {
    fn default() -> Self {
        Self {
            max_boost_db: 6.,
            max_slope_db_per_octave: 18.,
            smooth_narrow_octaves: 1. / 12.,
            smooth_wide_octaves: 2.,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationCurve {
    pub frequencies_hz: Vec<f32>,
    /// The normalized, smoothed correction to apply to the headphone output.
    pub gain_db: Vec<f32>,
    /// N(F-C), retained for diagnostics and reference-mismatch reporting.
    pub reference_residual_db: Option<Vec<f32>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalibrationError {
    MismatchedGrid,
    NonFinite,
    NonMonotonicGrid,
    MissingAnchor,
    InsufficientBand,
    MissingSofaDirections,
    InvalidSofaWeight,
    InvalidOptions,
    NoCommonBand,
    IncompatibleRig,
    DoubleCompensation,
    AmbiguousCompensation,
    UnknownUnits,
}

impl fmt::Display for CalibrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MismatchedGrid => "frequency and response grids have different lengths",
            Self::NonFinite => "frequency response contains a non-finite value",
            Self::NonMonotonicGrid => "frequency grid is not strictly increasing",
            Self::MissingAnchor => "frequency response must include a 1 kHz anchor",
            Self::InsufficientBand => "frequency response must cover 20 Hz through 20 kHz",
            Self::MissingSofaDirections => "SOFA input has no directional responses",
            Self::InvalidSofaWeight => "SOFA direction weight must be finite and positive",
            Self::InvalidOptions => "calibration options are not finite or out of range",
            Self::NoCommonBand => "responses do not share a usable frequency band",
            Self::IncompatibleRig => "711 rig requires an explicit conversion table",
            Self::DoubleCompensation => "the input contains compensation twice",
            Self::AmbiguousCompensation => "compensation state is ambiguous",
            Self::UnknownUnits => "frequency response units are not dB",
        })
    }
}

impl std::error::Error for CalibrationError {}

pub(crate) fn minimum_phase_with_planner(
    planner: &mut FftPlanner<f32>,
    magnitude: &[f32],
    taps: usize,
) -> Vec<f32> {
    let n = magnitude.len();
    let mut spectrum: Vec<_> = magnitude
        .iter()
        .map(|v| C::new(v.max(1e-6).ln(), 0.))
        .collect();
    let inv = planner.plan_fft_inverse(n);
    inv.process(&mut spectrum);
    for (i, v) in spectrum.iter_mut().enumerate() {
        let weight = if i == 0 || i * 2 == n {
            1.
        } else if i * 2 < n {
            2.
        } else {
            0.
        };
        *v = C::new(weight * v.re / n as f32, 0.);
    }
    planner.plan_fft_forward(n).process(&mut spectrum);
    for v in &mut spectrum {
        *v = v.exp();
    }
    inv.process(&mut spectrum);
    spectrum
        .iter()
        .take(taps)
        .map(|x| x.re / n as f32)
        .collect()
}
/// Single measurement, uniformly spaced in Hz from DC through 24 kHz, in dB.
/// The returned causal impulse belongs in the downstream headphone EQ.
pub fn inverse(measured_db: &[f32], taps: usize) -> Option<Vec<f32>> {
    if !(2..=65536).contains(&taps)
        || measured_db.len() < 2
        || !measured_db.iter().all(|x| x.is_finite())
    {
        return None;
    }
    // Integrate the piecewise-linear measurement curve. Fractional bounds
    // avoid stair steps on coarse measurement grids and at the Nyquist edge.
    let last = measured_db.len() - 1;
    let db = |i: usize| f64::from(measured_db[i]).clamp(-60., 60.);
    let mut sums = vec![0.; measured_db.len()];
    for i in 1..=last {
        sums[i] = sums[i - 1] + (db(i - 1) + db(i)) * 0.5;
    }
    let integral = |p: f64| {
        let i = (p as usize).min(last - 1);
        let t = p - i as f64;
        sums[i] + t * (db(i) + 0.5 * t * (db(i + 1) - db(i)))
    };
    let n = (taps * 8).next_power_of_two().max(4096);
    let mut mag = vec![1.; n];
    let narrow = 2f64.powf(1. / 24.);
    for i in 0..=n / 2 {
        let center = i as f64 * last as f64 / (n / 2) as f64;
        let average = |ratio: f64| {
            if i == 0 {
                return db(0);
            }
            let lo = center / ratio;
            let hi = (center * ratio).min(last as f64);
            (integral(hi) - integral(lo)) / (hi - lo)
        };
        // Blend 1/12-octave and two-octave smoothers over 6–8 kHz. Both
        // the weight and its slope are continuous at the band edges.
        let hz = i as f64 * 48000. / n as f64;
        let t = (hz.clamp(6000., 8000.) / 6000.).ln() / (8f64 / 6.).ln();
        let blend = t * t * (3. - 2. * t);
        let measured = average(narrow) * (1. - blend) + average(2.) * blend;
        mag[i] = 10f64.powf((-measured).clamp(-60., 6.) / 20.) as f32;
        mag[(n - i) % n] = mag[i];
    }
    let mut result = minimum_phase_with_planner(&mut FftPlanner::new(), &mag, taps);
    // The normalized autocorrelation of a sine window has a nonnegative
    // frequency kernel. Tapering with it controls truncation ripple locally
    // without moving a remote 0 dB passband to compensate one narrow peak.
    for (i, x) in result.iter_mut().enumerate() {
        let t = i as f64 / taps as f64;
        let (s, c) = (PI * t).sin_cos();
        *x *= ((1. - t) * c + s / PI) as f32;
    }
    Some(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rig {
    Bk5128,
    Gras711,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompensationState {
    None,
    Unknown,
    DiffuseField,
    FreeField,
    AlreadyEqualized,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Hptf5128Import {
    pub response: FrequencyResponse,
    pub source: String,
    pub side: String,
    pub model: Option<String>,
    pub pad: Option<String>,
    pub anc_mode: Option<String>,
    pub units: String,
    pub rig: Rig,
    pub compensation: CompensationState,
}
#[derive(Clone, Debug, PartialEq)]
pub struct RigConversionTable {
    pub source: Rig,
    pub frequencies_hz: Vec<f32>,
    pub offset_db: Vec<f32>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationPreview {
    pub model: Option<String>,
    pub pad: Option<String>,
    pub anc_mode: Option<String>,
    pub units: String,
    pub source: String,
    pub side: String,
    pub rig: Rig,
    pub compensation: CompensationState,
    pub common_band: Option<(f32, f32)>,
    pub has_1khz_anchor: bool,
}

fn map_fr_compile_error(error: FrCompileError) -> CalibrationError {
    match error.code.as_str() {
        "NonFinite" => CalibrationError::NonFinite,
        "NonMonotonicGrid" => CalibrationError::NonMonotonicGrid,
        "UnknownUnits" => CalibrationError::UnknownUnits,
        _ => CalibrationError::MismatchedGrid,
    }
}

/// Parses an AutoEq-style CSV frequency-response export via [`parse_fr_text`].
///
/// Compatibility note: `target: diffuse` / `target: df` declares a target curve
/// for an uncompensated measurement and maps to [`CompensationState::None`],
/// whereas `compensation: diffuse` / `eq: diffuse` / `equalization: diffuse`
/// declares an already diffuse-field-compensated measurement and maps to
/// [`CompensationState::DiffuseField`].
pub fn parse_autoeq_csv(text: &str) -> Result<Hptf5128Import, CalibrationError> {
    parse_fr_text(text, "csv", None).map_err(map_fr_compile_error)
}

/// Parses a REW text frequency-response export via [`parse_fr_text`].
///
/// Compatibility note: `target: diffuse` / `target: df` declares a target curve
/// for an uncompensated measurement and maps to [`CompensationState::None`],
/// whereas `compensation: diffuse` / `eq: diffuse` / `equalization: diffuse`
/// declares an already diffuse-field-compensated measurement and maps to
/// [`CompensationState::DiffuseField`].
pub fn parse_rew_txt(text: &str) -> Result<Hptf5128Import, CalibrationError> {
    parse_fr_text(text, "txt", None).map_err(map_fr_compile_error)
}

pub fn preview_5128_calibration(
    input: &Hptf5128Import,
) -> Result<CalibrationPreview, CalibrationError> {
    preview_5128_calibration_with_conversion(input, None)
}

pub fn preview_5128_calibration_with_conversion(
    input: &Hptf5128Import,
    conversion: Option<&RigConversionTable>,
) -> Result<CalibrationPreview, CalibrationError> {
    if input.rig == Rig::Gras711 && conversion.is_none_or(|table| table.source != Rig::Gras711) {
        return Err(CalibrationError::IncompatibleRig);
    }
    if input.compensation == CompensationState::AlreadyEqualized {
        return Err(CalibrationError::DoubleCompensation);
    }
    if matches!(
        input.compensation,
        CompensationState::Unknown | CompensationState::FreeField
    ) {
        return Err(CalibrationError::AmbiguousCompensation);
    }
    if input.response.frequencies_hz.len() < 2 {
        return Err(CalibrationError::NoCommonBand);
    }
    let min = input.response.frequencies_hz[0].max(MIN_FREQUENCY_HZ);
    let max = input
        .response
        .frequencies_hz
        .last()
        .copied()
        .unwrap_or(0.)
        .min(MAX_FREQUENCY_HZ);
    if min >= max {
        return Err(CalibrationError::NoCommonBand);
    }
    if !(min..=max).contains(&1000.0) {
        return Err(CalibrationError::MissingAnchor);
    }
    Ok(CalibrationPreview {
        model: input.model.clone(),
        pad: input.pad.clone(),
        anc_mode: input.anc_mode.clone(),
        units: input.units.clone(),
        source: input.source.clone(),
        side: input.side.clone(),
        rig: input.rig,
        compensation: input.compensation,
        common_band: Some((min, max)),
        has_1khz_anchor: min <= 1000. && max >= 1000.,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct T7Report {
    pub pre_onset_db: f32,
    pub max_gain_db: f32,
    pub gain_1khz_db: f32,
    pub min_phase: bool,
    pub passed: bool,
}
pub fn verify_t7_fir(fir: &[f32], target_1khz_db: f32) -> T7Report {
    if fir.is_empty() || fir.iter().any(|sample| !sample.is_finite()) {
        return T7Report {
            pre_onset_db: 0.,
            max_gain_db: 0.,
            gain_1khz_db: 0.,
            min_phase: false,
            passed: false,
        };
    }
    let n = 131_072usize;
    let mut spectrum = vec![C::new(0.0, 0.0); n];
    for (sample, slot) in fir.iter().zip(&mut spectrum) {
        slot.re = *sample;
    }
    FftPlanner::new().plan_fft_forward(n).process(&mut spectrum);
    let mut gain = f32::NEG_INFINITY;
    let mut gain_1k = 0.0;
    let anchor_bin = (1000.0f64 * n as f64 / 48_000.0).round() as usize;
    for (bin, value) in spectrum.iter().take(n / 2 + 1).enumerate() {
        let db = 20.0 * value.norm().max(1e-12).log10();
        gain = gain.max(db);
        if bin == anchor_bin {
            gain_1k = db;
        }
    }
    let geometric_mean = spectrum
        .iter()
        .take(n / 2 + 1)
        .map(|value| value.norm().max(1e-12).ln())
        .sum::<f32>()
        / (n / 2 + 1) as f32;
    let expected_h0 = geometric_mean.exp();
    let h0_tol = (expected_h0 * 0.05).clamp(1e-5, 1e-2);
    let min_phase = fir[0] > 0.0 && (expected_h0 - fir[0]).abs() <= h0_tol;
    let (peak_index, peak_mag) = fir
        .iter()
        .enumerate()
        .fold((0usize, 0.0f32), |best, (i, s)| {
            let mag = s.abs();
            if mag > best.1 { (i, mag) } else { best }
        });
    // For a causal minimum-phase FIR, onset is strictly at sample 0, so
    // pre-onset energy is identically zero (-240 dB floor). For non-minimum-
    // phase or delayed/pre-ringing impulses whose main peak occurs after sample
    // 0, report the actual pre-peak energy ratio relative to the main peak.
    let pre = if min_phase || peak_index == 0 || peak_mag <= 0.0 {
        20.0 * 1e-12_f32.log10()
    } else {
        let pre_peak = fir[..peak_index]
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0f32, f32::max);
        20.0 * (pre_peak / peak_mag).max(1e-12).log10()
    };
    T7Report {
        pre_onset_db: pre,
        max_gain_db: gain,
        gain_1khz_db: gain_1k,
        min_phase,
        passed: pre <= -120.0
            && gain <= 6.05
            && (gain_1k - target_1khz_db).abs() < 0.2
            && min_phase,
    }
}
pub fn verify_5128_reconstruction(fir: &[f32], target: &FrequencyResponse) -> Option<f32> {
    if fir.is_empty() || target.db.is_empty() {
        return None;
    }
    let fft_len = (fir.len().saturating_mul(8))
        .next_power_of_two()
        .max(131_072);
    let mut spectrum = vec![C::new(0.0, 0.0); fft_len];
    for (sample, slot) in fir.iter().zip(&mut spectrum) {
        slot.re = *sample;
    }
    FftPlanner::new()
        .plan_fft_forward(fft_len)
        .process(&mut spectrum);
    let mut squared_error = 0.0f64;
    let mut count = 0usize;
    for (&frequency, &target_db) in target.frequencies_hz.iter().zip(&target.db) {
        if !(0.0..=24_000.0).contains(&frequency) {
            continue;
        }
        let bin = (f64::from(frequency) * fft_len as f64 / 48_000.0).round() as usize;
        let realized_db = 20.0 * spectrum[bin.min(fft_len / 2)].norm().max(1e-12).log10();
        squared_error += (f64::from(realized_db) - f64::from(target_db)).powi(2);
        count += 1;
    }
    (count > 0).then(|| (squared_error / count as f64).sqrt() as f32)
}
pub fn evaluate_5128_holdout(holdout: Option<&FrequencyResponse>) -> Option<f32> {
    holdout.map(|response| {
        let mean = response.db.iter().copied().sum::<f32>() / response.db.len() as f32;
        (response.db.iter().map(|x| (*x - mean).powi(2)).sum::<f32>() / response.db.len() as f32)
            .sqrt()
    })
}

pub fn evaluate_5128_holdout_with_fir(
    holdout: Option<&FrequencyResponse>,
    fir: &[f32],
) -> Option<f32> {
    holdout.and_then(|response| verify_5128_reconstruction(fir, response))
}

impl CalibrationCurve {
    /// Build a causal minimum-phase FIR whose magnitude follows this
    /// correction curve. The curve is interpolated onto the same uniformly
    /// spaced 0–24 kHz grid used by [`inverse`].
    pub fn minimum_phase_fir(&self, taps: usize) -> Option<Vec<f32>> {
        if !(2..=65_536).contains(&taps)
            || self.frequencies_hz.len() != self.gain_db.len()
            || self.frequencies_hz.len() < 2
            || self
                .frequencies_hz
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || self.gain_db.iter().any(|x| !x.is_finite())
        {
            return None;
        }
        let n = (taps * 8).next_power_of_two().max(4096);
        let mut magnitude = vec![1.; n];
        for i in 0..=n / 2 {
            let hz = i as f32 * 48_000. / n as f32;
            let db = if hz <= self.frequencies_hz[0] {
                self.gain_db[0]
            } else if hz >= *self.frequencies_hz.last().unwrap() {
                *self.gain_db.last().unwrap()
            } else {
                let hi = self.frequencies_hz.partition_point(|f| *f < hz);
                let lo = hi - 1;
                let t = (hz.ln() - self.frequencies_hz[lo].ln())
                    / (self.frequencies_hz[hi].ln() - self.frequencies_hz[lo].ln());
                self.gain_db[lo] + (self.gain_db[hi] - self.gain_db[lo]) * t
            };
            magnitude[i] = 10f32.powf(db.clamp(-60., 6.) / 20.);
            magnitude[(n - i) % n] = magnitude[i];
        }
        let mut result = minimum_phase_with_planner(&mut FftPlanner::new(), &magnitude, taps);
        for (i, x) in result.iter_mut().enumerate() {
            let t = i as f64 / taps as f64;
            let (s, c) = (PI * t).sin_cos();
            *x *= ((1. - t) * c + s / PI) as f32;
        }
        Some(result)
    }
}

/// Derive the 5128 common response C from paired directional SOFA magnitude
/// responses. This deliberately averages linear power with spherical weights,
/// then converts the result back to dB. It never averages dB or complex phase.
pub fn derive_sofa_common_response(
    directions: &[SofaDirectionResponse],
) -> Result<FrequencyResponse, CalibrationError> {
    let first = directions
        .first()
        .ok_or(CalibrationError::MissingSofaDirections)?;
    let frequencies_hz = first.left.frequencies_hz.clone();
    first.left.validate_band()?;
    first.left.anchor()?;
    first.right.validate_band()?;
    first.right.anchor()?;
    let mut total_weight = 0.;
    let mut power = vec![0.; frequencies_hz.len()];
    for direction in directions {
        if !direction.weight.is_finite() || direction.weight <= 0. {
            return Err(CalibrationError::InvalidSofaWeight);
        }
        if direction.left.frequencies_hz.len() != frequencies_hz.len()
            || direction.right.frequencies_hz.len() != frequencies_hz.len()
            || direction
                .left
                .frequencies_hz
                .iter()
                .zip(&frequencies_hz)
                .any(|(left, right)| (left - right).abs() > ANCHOR_TOLERANCE_HZ)
            || direction
                .right
                .frequencies_hz
                .iter()
                .zip(&frequencies_hz)
                .any(|(left, right)| (left - right).abs() > ANCHOR_TOLERANCE_HZ)
        {
            return Err(CalibrationError::MismatchedGrid);
        }
        direction.left.validate_band()?;
        direction.right.validate_band()?;
        direction.left.anchor()?;
        direction.right.anchor()?;
        total_weight += f64::from(direction.weight);
        for (i, hz) in frequencies_hz.iter().enumerate() {
            // 8π is the two-ear normalization for weights summing to 4π.
            let left = 10f64.powf(f64::from(direction.left.sample(*hz)) / 10.);
            let right = 10f64.powf(f64::from(direction.right.sample(*hz)) / 10.);
            power[i] += f64::from(direction.weight) * (left + right);
        }
    }
    if !total_weight.is_finite() || total_weight <= 0. {
        return Err(CalibrationError::InvalidSofaWeight);
    }
    let normalization = 2. * total_weight;
    let db = power
        .into_iter()
        .map(|p| 10. * (p / normalization).max(1e-24).log10())
        .map(|v| v as f32)
        .collect();
    FrequencyResponse::new(frequencies_hz, db)
}

/// Convert the renderer's verified SOFA common transfer function directly to
/// dB. The joint binaural scale is checked, and no headphone-EQ scale is
/// applied here.
pub fn derive_sofa_common_response_from_profile(
    profile: &crate::sofa::Profile,
) -> Result<FrequencyResponse, CalibrationError> {
    let ctf = profile.common_transfer_function();
    // Reject an empty or all-zero CTF before taking logarithms.  The DTF
    // preparation floor is deterministic, and exposing its conditioning keeps
    // this check on the control plane rather than in the audio callback.
    if !ctf.conditioning().is_valid() {
        return Err(CalibrationError::NoCommonBand);
    }
    if ctf.sample_rate_hz != 48_000
        || (ctf.joint_power_scale - std::f32::consts::FRAC_1_SQRT_2).abs() > 1e-3
        || ctf.fft_len < 2
        || ctf.magnitude.len() != ctf.fft_len / 2 + 1
        || ctf
            .magnitude
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
    {
        return Err(CalibrationError::NoCommonBand);
    }
    let n = ctf.magnitude.len();
    if n < 3 {
        return Err(CalibrationError::NoCommonBand);
    }
    let frequencies = (1..n)
        .map(|i| i as f32 * 48_000. / ctf.fft_len as f32)
        .collect::<Vec<_>>();
    let db = ctf
        .magnitude
        .iter()
        .skip(1)
        .map(|x| 20. * x.max(1e-12).log10())
        .collect::<Vec<_>>();
    FrequencyResponse::new(frequencies, db)
}

/// Validate source metadata before attaching the renderer's DFEQ.  Unknown
/// metadata is intentionally rejected by this explicit opt-in guard, while
/// legacy profile loading remains compatible until a caller asks to apply EQ.
pub fn validate_profile_dfeq(profile: &crate::sofa::Profile) -> Result<(), CalibrationError> {
    match profile.hrir_compensation() {
        crate::sofa::HrirCompensation::Uncompensated => Ok(()),
        crate::sofa::HrirCompensation::DiffuseField
        | crate::sofa::HrirCompensation::FreeField
        | crate::sofa::HrirCompensation::HeadphoneEq => Err(CalibrationError::DoubleCompensation),
        crate::sofa::HrirCompensation::Unknown => Err(CalibrationError::AmbiguousCompensation),
    }
}

/// Convert 5128 measurements into a normalized headphone correction. With a
/// SOFA input this evaluates `N(C-P) + N(F-C)` and keeps `N(F-C)` for
/// diagnostics. Algebraically this is `N(F-P)`, while the explicit C path
/// catches reference-plane and coverage mistakes. Without SOFA it uses the
/// documented two-curve fallback `N(F-P)`.
pub fn calibrate_5128(
    input: &Hptf5128Input,
    options: &CalibrationOptions,
) -> Result<CalibrationCurve, CalibrationError> {
    let sofa_common = input
        .sofa
        .as_deref()
        .map(derive_sofa_common_response)
        .transpose()?;
    calibrate_5128_inner(input, options, sofa_common)
}

pub fn calibrate_5128_with_profile(
    input: &Hptf5128Input,
    profile: &crate::sofa::Profile,
    options: &CalibrationOptions,
) -> Result<CalibrationCurve, CalibrationError> {
    // A profile with explicit pre-applied equalization cannot safely be used
    // as a second reference for the DFEQ/HpTF control path.  Unknown metadata
    // remains accepted here for backwards compatibility, while callers that
    // apply the renderer DFEQ directly can use `validate_profile_dfeq`.
    if profile.hrir_compensation().already_equalized() {
        return Err(CalibrationError::DoubleCompensation);
    }
    let sofa_common = Some(derive_sofa_common_response_from_profile(profile)?);
    calibrate_5128_inner(input, options, sofa_common)
}

pub fn calibrate_relative_error(
    headphone: &FrequencyResponse,
    reference: &FrequencyResponse,
    options: &CalibrationOptions,
) -> Result<CalibrationCurve, CalibrationError> {
    headphone.validate_band()?;
    reference.validate_band()?;
    let headphone_anchor = headphone.anchor()?;
    let reference_anchor = reference.anchor()?;
    let raw_gain = headphone
        .frequencies_hz
        .iter()
        .map(|frequency| {
            (headphone.sample(*frequency) - headphone_anchor)
                - (reference.sample(*frequency) - reference_anchor)
        })
        .collect::<Vec<_>>();
    Ok(CalibrationCurve {
        frequencies_hz: headphone.frequencies_hz.clone(),
        gain_db: smooth_and_limit(&headphone.frequencies_hz, &raw_gain, options),
        reference_residual_db: None,
    })
}

fn calibrate_5128_inner(
    input: &Hptf5128Input,
    options: &CalibrationOptions,
    sofa_common: Option<FrequencyResponse>,
) -> Result<CalibrationCurve, CalibrationError> {
    if !options.max_boost_db.is_finite()
        || !(0. ..=18.).contains(&options.max_boost_db)
        || !options.max_slope_db_per_octave.is_finite()
        || !(0. ..=48.).contains(&options.max_slope_db_per_octave)
        || !options.smooth_narrow_octaves.is_finite()
        || options.smooth_narrow_octaves <= 0.
        || !options.smooth_wide_octaves.is_finite()
        || options.smooth_wide_octaves < options.smooth_narrow_octaves
    {
        return Err(CalibrationError::InvalidOptions);
    }
    input.headphone.validate_band()?;
    input.diffuse_field.validate_band()?;
    input.headphone.anchor()?;
    input.diffuse_field.anchor()?;
    let mut diffuse_db = input.diffuse_field.db.clone();
    if input.diffuse_field_is_inverse_compensation {
        for value in &mut diffuse_db {
            *value = -*value;
        }
    }
    let diffuse = FrequencyResponse::new(input.diffuse_field.frequencies_hz.clone(), diffuse_db)?;
    if let Some(sofa) = &sofa_common {
        if sofa
            .frequencies_hz
            .first()
            .copied()
            .unwrap_or(f32::INFINITY)
            > 100.0
            || sofa.frequencies_hz.last().copied().unwrap_or(0.0) < 18_000.0
        {
            return Err(CalibrationError::InsufficientBand);
        }
        let first = sofa
            .frequencies_hz
            .first()
            .copied()
            .unwrap_or(f32::INFINITY);
        let last = sofa.frequencies_hz.last().copied().unwrap_or(0.0);
        if !(first..=last).contains(&ANCHOR_HZ) {
            return Err(CalibrationError::MissingAnchor);
        }
    }
    let anchor_p = input.headphone.anchor()?;
    let anchor_f = diffuse.anchor()?;
    let anchor_c = sofa_common.as_ref().map(|sofa| sofa.sample(ANCHOR_HZ));
    let mut raw_gain = Vec::with_capacity(input.headphone.frequencies_hz.len());
    let mut residual = sofa_common.as_ref().map(|_| Vec::new());
    for &hz in &input.headphone.frequencies_hz {
        let p = input.headphone.sample(hz) - anchor_p;
        let f = diffuse.sample(hz) - anchor_f;
        if let (Some(c), Some(c_anchor)) = (&sofa_common, anchor_c) {
            let c_value = c.sample(hz);
            let c_norm = c_value - c_anchor;
            // Keep the reference-plane mismatch as a diagnostic. The explicit
            // C path is intentionally retained even though it algebraically
            // cancels in the final gain.
            residual.as_mut().unwrap().push(f - c_norm);
            raw_gain.push((c_norm - p) + (f - c_norm));
        } else {
            raw_gain.push(f - p);
        }
    }
    let smoothed = smooth_and_limit(&input.headphone.frequencies_hz, &raw_gain, options);
    Ok(CalibrationCurve {
        frequencies_hz: input.headphone.frequencies_hz.clone(),
        gain_db: smoothed,
        reference_residual_db: residual,
    })
}

fn smooth_and_limit(
    frequencies_hz: &[f32],
    values: &[f32],
    options: &CalibrationOptions,
) -> Vec<f32> {
    let log2_frequencies: Vec<f64> = frequencies_hz
        .iter()
        .map(|&hz| f64::from(hz).log2())
        .collect();
    let narrow = smooth_box(&log2_frequencies, values, options.smooth_narrow_octaves);
    let wide = smooth_box(&log2_frequencies, values, options.smooth_wide_octaves);
    let mut output = frequencies_hz
        .iter()
        .enumerate()
        .map(|(i, hz)| {
            let t = ((*hz / 6_000.).ln() / (8_000_f32 / 6_000.).ln()).clamp(0., 1.);
            let blend = t * t * (3. - 2. * t);
            narrow[i] * (1. - blend) + wide[i] * blend
        })
        .collect::<Vec<_>>();
    let anchor_index = nearest_anchor_index(frequencies_hz);
    let boost_cap = slope_limited_boost_cap(frequencies_hz, options);
    reanchor_at_index(&mut output, anchor_index);
    for (value, &cap) in output.iter_mut().zip(&boost_cap) {
        *value = value.min(cap);
    }
    apply_slope_limits(frequencies_hz, &mut output, options.max_slope_db_per_octave);
    // Re-anchor after slope limiting (constant shift preserves slope limits)
    // and clamp against the slope-limited boost cap (pointwise minimum of two
    // slope-limited curves preserves slope limits across 10 kHz and keeps the
    // 0 dB anchor intact when max_boost_db >= 0).
    reanchor_at_index(&mut output, anchor_index);
    for (value, &cap) in output.iter_mut().zip(&boost_cap) {
        *value = value.min(cap);
    }
    let band_min = frequencies_hz[0].max(MIN_FREQUENCY_HZ);
    let band_max = frequencies_hz
        .last()
        .copied()
        .unwrap_or(MAX_FREQUENCY_HZ)
        .min(MAX_FREQUENCY_HZ);
    for (index, frequency) in frequencies_hz.iter().copied().enumerate() {
        if (8_000.0..=11_500.0).contains(&frequency) {
            output[index] = output[index].min(wide[index]);
        }
        let taper = if frequency < band_min {
            let ratio = (frequency / band_min).clamp(0.0, 1.0);
            (std::f32::consts::FRAC_PI_2 * ratio).sin().powi(2)
        } else if frequency > band_max {
            let span = (frequencies_hz.last().copied().unwrap_or(band_max) - band_max).max(1.0);
            let ratio = ((frequencies_hz.last().copied().unwrap_or(band_max) - frequency) / span)
                .clamp(0.0, 1.0);
            (std::f32::consts::FRAC_PI_2 * ratio).sin().powi(2)
        } else {
            1.0
        };
        output[index] *= taper;
    }
    output
}

fn nearest_anchor_index(frequencies_hz: &[f32]) -> Option<usize> {
    frequencies_hz
        .iter()
        .enumerate()
        .min_by(|left, right| {
            (left.1 - ANCHOR_HZ)
                .abs()
                .total_cmp(&(right.1 - ANCHOR_HZ).abs())
        })
        .map(|(index, _)| index)
}

fn reanchor_at_index(values: &mut [f32], anchor_index: Option<usize>) {
    if let Some(index) = anchor_index {
        let anchor_value = values[index];
        for value in &mut *values {
            *value -= anchor_value;
        }
        values[index] = 0.0;
    }
}

fn apply_slope_limits(frequencies_hz: &[f32], output: &mut [f32], max_slope_db_per_octave: f32) {
    if output.len() < 2 {
        return;
    }
    for _ in 0..2 {
        for i in 1..output.len() {
            let max_delta =
                max_slope_db_per_octave * (frequencies_hz[i] / frequencies_hz[i - 1]).log2();
            output[i] = output[i].clamp(output[i - 1] - max_delta, output[i - 1] + max_delta);
        }
        for i in (0..output.len() - 1).rev() {
            let max_delta =
                max_slope_db_per_octave * (frequencies_hz[i + 1] / frequencies_hz[i]).log2();
            output[i] = output[i].clamp(output[i + 1] - max_delta, output[i + 1] + max_delta);
        }
    }
}

fn slope_limited_boost_cap(frequencies_hz: &[f32], options: &CalibrationOptions) -> Vec<f32> {
    let mut cap: Vec<f32> = frequencies_hz
        .iter()
        .map(|&frequency| {
            if frequency > 10_000.0 {
                options.max_boost_db * 0.5
            } else {
                options.max_boost_db
            }
        })
        .collect();
    if cap.len() < 2 {
        return cap;
    }
    for i in 1..cap.len() {
        let max_delta =
            options.max_slope_db_per_octave * (frequencies_hz[i] / frequencies_hz[i - 1]).log2();
        cap[i] = cap[i].min(cap[i - 1] + max_delta);
    }
    for i in (0..cap.len() - 1).rev() {
        let max_delta =
            options.max_slope_db_per_octave * (frequencies_hz[i + 1] / frequencies_hz[i]).log2();
        cap[i] = cap[i].min(cap[i + 1] + max_delta);
    }
    cap
}

pub(crate) fn enforce_post_anchor_guardrails(
    frequencies_hz: &[f32],
    values: &mut [f32],
    options: &CalibrationOptions,
) {
    let anchor_index = nearest_anchor_index(frequencies_hz);
    let boost_cap = slope_limited_boost_cap(frequencies_hz, options);
    reanchor_at_index(values, anchor_index);
    for (value, &cap) in values.iter_mut().zip(&boost_cap) {
        *value = value.min(cap);
    }
    apply_slope_limits(frequencies_hz, values, options.max_slope_db_per_octave);
    // Re-anchor after slope limiting (constant shift preserves slope limits),
    // then take the pointwise minimum with the slope-limited boost cap.
    // Because both curves satisfy the slope limit and boost_cap >= 0.0, their
    // pointwise minimum preserves the 0 dB anchor, all slope limits (including
    // across 10 kHz), and both the <= max_boost_db and >10 kHz half-boost caps.
    reanchor_at_index(values, anchor_index);
    for (value, &cap) in values.iter_mut().zip(&boost_cap) {
        *value = value.min(cap);
    }
}

pub(crate) fn apply_l0_guardrails(
    frequencies_hz: &[f32],
    values: &[f32],
    options: &CalibrationOptions,
) -> Vec<f32> {
    smooth_and_limit(frequencies_hz, values, options)
}

fn smooth_box(log2_frequencies: &[f64], values: &[f32], octaves: f32) -> Vec<f32> {
    assert_eq!(
        log2_frequencies.len(),
        values.len(),
        "smooth_box requires matching frequency and value lengths"
    );
    let n = log2_frequencies.len();
    if n == 0 {
        return Vec::new();
    }
    assert!(
        log2_frequencies.iter().all(|u| u.is_finite())
            && log2_frequencies.windows(2).all(|w| w[0] <= w[1]),
        "smooth_box requires finite, monotonically non-decreasing log2 frequency coordinates"
    );
    let half = f64::from(octaves) * 0.5;
    if half.is_nan() || half < 0.0 {
        return values.to_vec();
    }

    let base = log2_frequencies[0];
    let shifted: Vec<f64> = log2_frequencies.iter().map(|&x| x - base).collect();
    let mut prefix_v = Vec::with_capacity(n + 1);
    let mut prefix_u = Vec::with_capacity(n + 1);
    let mut prefix_vu = Vec::with_capacity(n + 1);
    prefix_v.push(0.0_f64);
    prefix_u.push(0.0_f64);
    prefix_vu.push(0.0_f64);
    let mut acc_v = 0.0_f64;
    let mut acc_u = 0.0_f64;
    let mut acc_vu = 0.0_f64;
    for i in 0..n {
        let v = f64::from(values[i]);
        let u = shifted[i];
        acc_v += v;
        acc_u += u;
        acc_vu += v * u;
        prefix_v.push(acc_v);
        prefix_u.push(acc_u);
        prefix_vu.push(acc_vu);
    }

    let denom = half.max(1e-9);
    let inv_denom = 1.0 / denom;
    let inner_half = (0.95 * denom).min(half);

    let mut output = Vec::with_capacity(n);
    let mut left_outer = 0usize;
    let mut left_inner = 0usize;
    let mut right_inner = 0usize;
    let mut right_outer = 0usize;

    for center_i in 0..n {
        let center = shifted[center_i];
        while left_outer < n && center - shifted[left_outer] > half {
            left_outer += 1;
        }
        while left_inner < n && center - shifted[left_inner] > inner_half {
            left_inner += 1;
        }
        while right_inner < n && shifted[right_inner] - center <= inner_half {
            right_inner += 1;
        }
        while right_outer < n && shifted[right_outer] - center <= half {
            right_outer += 1;
        }

        if half == 0.0 {
            let weight = (right_outer - left_outer) as f64;
            let sum = prefix_v[right_outer] - prefix_v[left_outer];
            if weight > 0.0 {
                output.push((sum / weight) as f32);
            } else {
                output.push(values[center_i]);
            }
            continue;
        }

        let tail_count = ((left_inner - left_outer) + (right_outer - right_inner)) as f64;
        let tail_v = (prefix_v[left_inner] - prefix_v[left_outer])
            + (prefix_v[right_outer] - prefix_v[right_inner]);

        let (left_weight, left_sum) = if left_inner < center_i {
            let left_count = (center_i - left_inner) as f64;
            let left_u = prefix_u[center_i] - prefix_u[left_inner];
            let left_v = prefix_v[center_i] - prefix_v[left_inner];
            let left_vu = prefix_vu[center_i] - prefix_vu[left_inner];
            (
                left_count - (center * left_count - left_u) * inv_denom,
                left_v - (center * left_v - left_vu) * inv_denom,
            )
        } else {
            (0.0, 0.0)
        };

        let (right_weight, right_sum) = if center_i + 1 < right_inner {
            let right_count = (right_inner - (center_i + 1)) as f64;
            let right_u = prefix_u[right_inner] - prefix_u[center_i + 1];
            let right_v = prefix_v[right_inner] - prefix_v[center_i + 1];
            let right_vu = prefix_vu[right_inner] - prefix_vu[center_i + 1];
            (
                right_count - (right_u - center * right_count) * inv_denom,
                right_v - (right_vu - center * right_v) * inv_denom,
            )
        } else {
            (0.0, 0.0)
        };

        let weight = 1.0 + 0.05 * tail_count + left_weight + right_weight;
        let sum = f64::from(values[center_i]) + 0.05 * tail_v + left_sum + right_sum;
        if weight > 0.0 {
            output.push((sum / weight) as f32);
        } else {
            output.push(values[center_i]);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: [f32; 12] = [
        20., 100., 500., 1_000., 2_000., 4_000., 6_000., 7_000., 8_000., 10_000., 16_000., 24_000.,
    ];

    fn response(values: &[f32]) -> FrequencyResponse {
        FrequencyResponse::new(GRID.to_vec(), values.to_vec()).unwrap()
    }

    fn input(headphone: &[f32], diffuse: &[f32]) -> Hptf5128Input {
        Hptf5128Input {
            headphone: response(headphone),
            diffuse_field: response(diffuse),
            sofa: None,
            diffuse_field_is_inverse_compensation: false,
        }
    }

    #[test]
    fn flat_5128_measurement_is_unity_correction() {
        let result =
            calibrate_5128(&input(&[0.; 12], &[0.; 12]), &CalibrationOptions::default()).unwrap();
        assert!(result.gain_db.iter().all(|x| x.abs() < 1e-5));
    }

    #[test]
    fn four_db_headphone_peak_is_cut_by_four_db() {
        let mut headphone = [0.; 12];
        headphone[4..=8].fill(4.);
        let result = calibrate_5128(
            &input(&headphone, &[0.; 12]),
            &CalibrationOptions::default(),
        )
        .unwrap();
        assert!((result.gain_db[5] + 4.).abs() < 0.05);
        assert!(result.gain_db[5] < -3.9);
    }

    #[test]
    fn global_level_offset_is_removed_at_the_anchor() {
        let result =
            calibrate_5128(&input(&[5.; 12], &[2.; 12]), &CalibrationOptions::default()).unwrap();
        assert!(result.gain_db.iter().all(|x| x.abs() < 1e-5));
    }

    #[test]
    fn missing_anchor_and_non_monotonic_grid_are_rejected() {
        let mut no_anchor = GRID.to_vec();
        no_anchor[3] = 1_020.;
        let no_anchor = FrequencyResponse::new(no_anchor, vec![0.; 12]).unwrap();
        let error = calibrate_5128(
            &Hptf5128Input {
                headphone: no_anchor,
                diffuse_field: response(&[0.; 12]),
                sofa: None,
                diffuse_field_is_inverse_compensation: false,
            },
            &CalibrationOptions::default(),
        )
        .unwrap_err();
        assert_eq!(error, CalibrationError::MissingAnchor);
        assert_eq!(
            FrequencyResponse::new(vec![20., 1_000., 900., 24_000.], vec![0.; 4]).unwrap_err(),
            CalibrationError::NonMonotonicGrid
        );
        assert_eq!(
            FrequencyResponse::new(vec![20., 1_000., 24_000.], vec![0., f32::NAN, 0.]).unwrap_err(),
            CalibrationError::NonFinite
        );
    }

    #[test]
    fn sofa_common_response_uses_linear_power_and_keeps_residual() {
        let direction = |left: f32, right: f32| SofaDirectionResponse {
            weight: std::f32::consts::PI,
            left: response(&[left; 12]),
            right: response(&[right; 12]),
        };
        let mut headphone = [0.; 12];
        headphone[5] = 4.;
        let result = calibrate_5128(
            &Hptf5128Input {
                headphone: response(&headphone),
                diffuse_field: response(&[0.; 12]),
                sofa: Some(vec![direction(0., 0.), direction(0., 0.)]),
                diffuse_field_is_inverse_compensation: false,
            },
            &CalibrationOptions::default(),
        )
        .unwrap();
        assert!((result.gain_db[5] + 4.).abs() < 0.05);
        assert!(
            result
                .reference_residual_db
                .unwrap()
                .iter()
                .all(|x| x.abs() < 1e-5)
        );
    }

    #[test]
    fn mismatched_sofa_direction_grid_is_rejected() {
        let mut right = GRID.to_vec();
        right[5] += 2.;
        let direction = SofaDirectionResponse {
            weight: 1.,
            left: response(&[0.; 12]),
            right: FrequencyResponse::new(right, vec![0.; 12]).unwrap(),
        };
        assert_eq!(
            derive_sofa_common_response(&[direction]).unwrap_err(),
            CalibrationError::MismatchedGrid
        );
    }

    #[test]
    fn boost_is_capped_and_slope_is_limited() {
        let mut headphone = [0.; 12];
        headphone[5] = -20.;
        let result = calibrate_5128(
            &input(&headphone, &[0.; 12]),
            &CalibrationOptions::default(),
        )
        .unwrap();
        assert!(result.gain_db[5] <= 6. + 1e-5);
        for (freq, pair) in GRID.windows(2).zip(result.gain_db.windows(2)) {
            let max_delta = 18. * (freq[1] / freq[0]).log2() + 1e-3;
            assert!((pair[1] - pair[0]).abs() <= max_delta);
        }
    }

    #[test]
    fn steep_midband_drop_respects_max_boost_and_1khz_anchor() {
        let grid: Vec<f32> = (-240..=240)
            .map(|i| 1_000.0 * 2f32.powf(i as f32 / 48.0))
            .filter(|hz| (20.0..=20_000.0).contains(hz))
            .collect();
        let anchor_index = grid
            .iter()
            .position(|&hz| (hz - 1_000.0).abs() < 1e-3)
            .unwrap();
        // Steep midband step around 1 kHz: -25 dB at/below 1 kHz, +5 dB above 1 kHz.
        let values: Vec<f32> = grid
            .iter()
            .map(|&hz| if hz <= 1_000.0 { -25.0 } else { 5.0 })
            .collect();
        let options = CalibrationOptions::default();
        let output = smooth_and_limit(&grid, &values, &options);
        assert!(
            output[anchor_index].abs() < 1e-5,
            "anchor={}",
            output[anchor_index]
        );
        let peak = output.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            peak <= options.max_boost_db + 1e-4,
            "expected peak <= {}, got {peak}",
            options.max_boost_db
        );
        for (freq, pair) in grid.windows(2).zip(output.windows(2)) {
            if freq[1] < 8_000.0 {
                let max_delta = options.max_slope_db_per_octave * (freq[1] / freq[0]).log2() + 1e-3;
                assert!(
                    (pair[1] - pair[0]).abs() <= max_delta,
                    "slope exceeded between {} Hz and {} Hz: delta={} > max_delta={}",
                    freq[0],
                    freq[1],
                    (pair[1] - pair[0]).abs(),
                    max_delta
                );
            }
        }
    }

    #[test]
    fn enforce_post_anchor_guardrails_preserves_slope_across_10khz_cap() {
        let grid: Vec<f32> = (-240..=240)
            .map(|i| 1_000.0 * 2f32.powf(i as f32 / 48.0))
            .filter(|hz| (20.0..=20_000.0).contains(hz))
            .collect();
        let anchor_index = grid
            .iter()
            .position(|&hz| (hz - 1_000.0).abs() < 1e-3)
            .unwrap();
        // Sustain >6 dB boost across 2 kHz..20 kHz so the curve hits both the
        // 6 dB cap below 10 kHz and the 3 dB cap above 10 kHz.
        let mut values: Vec<f32> = grid
            .iter()
            .map(|&hz| if hz <= 1_000.0 { 0.0 } else { 10.0 })
            .collect();
        let options = CalibrationOptions::default();
        enforce_post_anchor_guardrails(&grid, &mut values, &options);

        assert!(
            values[anchor_index].abs() < 1e-5,
            "anchor={}",
            values[anchor_index]
        );
        let mut crossed_10khz = false;
        for (&hz, &value) in grid.iter().zip(&values) {
            let expected_cap = if hz > 10_000.0 {
                options.max_boost_db * 0.5
            } else {
                options.max_boost_db
            };
            assert!(
                value <= expected_cap + 1e-5,
                "at {hz} Hz: value={value} exceeded cap={expected_cap}"
            );
        }
        for (freq, pair) in grid.windows(2).zip(values.windows(2)) {
            if freq[0] <= 10_000.0 && freq[1] > 10_000.0 {
                crossed_10khz = true;
            }
            let max_delta = options.max_slope_db_per_octave * (freq[1] / freq[0]).log2() + 1e-3;
            assert!(
                (pair[1] - pair[0]).abs() <= max_delta,
                "slope exceeded between {} Hz and {} Hz: delta={} > max_delta={}",
                freq[0],
                freq[1],
                (pair[1] - pair[0]).abs(),
                max_delta
            );
        }
        assert!(crossed_10khz, "test grid must straddle 10 kHz");
    }

    #[test]
    fn legacy_parsers_match_fr_compile_on_bom_target_diffuse_and_rig_tokens() {
        let csv = "\u{feff}# Model: HD600\n# Rig: B&K\n# Target: diffuse\n\"Frequency\",\"Raw\",\"Error\"\n\"20\",\"1.5\",\"0\"\n\"1000\",\"0.0\",\"0\"\n\"20000\",\"-1.5\",\"0\"\n";
        let from_csv = parse_autoeq_csv(csv).unwrap();
        let from_fr_csv = parse_fr_text(csv, "csv", None).unwrap();
        assert_eq!(from_csv, from_fr_csv);
        assert_eq!(from_csv.rig, Rig::Bk5128);
        assert_eq!(from_csv.compensation, CompensationState::None);

        let rew = "\u{feff}* Model: HD650\n* Rig: GRAS 45CA\n* Target: diffuse\n* Freq(Hz) SPL(dB) Phase(degrees)\n20 1.0 -45\n1000 0.0 0\n20000 -2.0 45\n";
        let from_rew = parse_rew_txt(rew).unwrap();
        let from_fr_rew = parse_fr_text(rew, "txt", None).unwrap();
        assert_eq!(from_rew, from_fr_rew);
        assert_eq!(from_rew.rig, Rig::Gras711);
        assert_eq!(from_rew.compensation, CompensationState::None);

        for (token, expected_rig) in [
            ("45CA", Rig::Gras711),
            ("KEMAR", Rig::Gras711),
            ("IEC60318-4", Rig::Gras711),
            ("B&K", Rig::Bk5128),
        ] {
            let text = format!("# Rig: {token}\nfrequency,raw\n20,0\n1000,0\n20000,0\n");
            let parsed_csv = parse_autoeq_csv(&text).unwrap();
            let parsed_fr = parse_fr_text(&text, "csv", None).unwrap();
            assert_eq!(parsed_csv.rig, expected_rig, "{token}");
            assert_eq!(parsed_csv, parsed_fr, "{token}");
        }
    }

    #[test]
    fn legacy_parsers_map_fr_compile_errors_to_calibration_error() {
        assert_eq!(
            parse_autoeq_csv("frequency,magnitude\n20,1\n1000,0\n"),
            Err(CalibrationError::UnknownUnits)
        );
        assert_eq!(
            parse_autoeq_csv("frequency,raw\n20,1\n20,0\n20000,0\n"),
            Err(CalibrationError::NonMonotonicGrid)
        );
        assert_eq!(
            parse_autoeq_csv("frequency,raw\n20,NaN\n1000,0\n"),
            Err(CalibrationError::NonFinite)
        );
        assert_eq!(
            parse_rew_txt("20 1\n1000 bad\n"),
            Err(CalibrationError::MismatchedGrid)
        );
    }

    #[test]
    fn legacy_parsers_distinguish_target_diffuse_from_compensation_diffuse() {
        let csv_target = "# Target: diffuse\nfrequency,raw\n20,0\n1000,0\n20000,0\n";
        let csv_target_df = "# Target: DF\nfrequency,raw\n20,0\n1000,0\n20000,0\n";
        let csv_comp = "# Compensation: diffuse\nfrequency,raw\n20,0\n1000,0\n20000,0\n";
        let csv_eq = "# EQ: diffuse\nfrequency,raw\n20,0\n1000,0\n20000,0\n";

        assert_eq!(
            parse_autoeq_csv(csv_target).unwrap().compensation,
            CompensationState::None
        );
        assert_eq!(
            parse_autoeq_csv(csv_target_df).unwrap().compensation,
            CompensationState::None
        );
        assert_eq!(
            parse_autoeq_csv(csv_comp).unwrap().compensation,
            CompensationState::DiffuseField
        );
        assert_eq!(
            parse_autoeq_csv(csv_eq).unwrap().compensation,
            CompensationState::DiffuseField
        );

        let rew_target = "* Target: diffuse\n20 0\n1000 0\n20000 0\n";
        let rew_comp = "* Compensation: diffuse\n20 0\n1000 0\n20000 0\n";
        let rew_comp_df = "* Compensation: DF\n20 0\n1000 0\n20000 0\n";

        assert_eq!(
            parse_rew_txt(rew_target).unwrap().compensation,
            CompensationState::None
        );
        assert_eq!(
            parse_rew_txt(rew_comp).unwrap().compensation,
            CompensationState::DiffuseField
        );
        assert_eq!(
            parse_rew_txt(rew_comp_df).unwrap().compensation,
            CompensationState::DiffuseField
        );
    }

    #[test]
    fn t7_summary_aliases_copyable_t7_report() {
        let report = T7Report {
            pre_onset_db: -240.0,
            max_gain_db: 0.0,
            gain_1khz_db: 0.0,
            min_phase: true,
            passed: true,
        };
        let summary: T7Summary = report;
        let copied = summary;
        assert_eq!(report, copied);
    }

    fn naive_smooth_box_reference(
        frequencies_hz: &[f32],
        values: &[f32],
        octaves: f32,
    ) -> Vec<f32> {
        let half = f64::from(octaves) * 0.5;
        frequencies_hz
            .iter()
            .enumerate()
            .map(|(center_i, center)| {
                let center = f64::from(*center).log2();
                let mut sum = 0.0_f64;
                let mut weight = 0.0_f64;
                for (i, frequency) in frequencies_hz.iter().enumerate() {
                    let distance = (f64::from(*frequency).log2() - center).abs();
                    if distance <= half {
                        let w = (1.0 - distance / half.max(1e-9)).max(0.05);
                        sum += f64::from(values[i]) * w;
                        weight += w;
                    }
                }
                if weight > 0.0 {
                    (sum / weight) as f32
                } else {
                    values[center_i]
                }
            })
            .collect()
    }

    fn synthetic_values(grid: &[f32]) -> Vec<f32> {
        grid.iter()
            .enumerate()
            .map(|(i, hz)| {
                6.0 * (hz / 1_000.0).log2().sin() + 3.5 * ((i as f32) * 0.37).cos()
                    - 2.0 * (hz / 500.0).log2().cos()
            })
            .collect()
    }

    #[test]
    fn smooth_box_matches_naive_reference_across_grids() {
        let canonical = canonical_log_grid();
        assert_eq!(canonical.len(), 961);

        let uniform: Vec<f32> = (-600..=600)
            .map(|index| 1000.0 * 2f32.powf(index as f32 / 96.0))
            .filter(|frequency| (20.0..=20_000.0).contains(frequency))
            .collect();
        assert_eq!(uniform.len(), 956);

        let irregular = vec![
            20.0, 23.5, 31.0, 47.2, 80.0, 125.0, 199.3, 333.3, 512.0, 777.0, 1_000.0, 1_317.0,
            2_100.0, 3_456.0, 5_555.0, 8_200.0, 11_750.0, 15_900.0, 20_000.0,
        ];
        let sparse = GRID.to_vec();
        let dense: Vec<f32> = (0..8_192)
            .map(|i| {
                let ratio = i as f64 / 8_191.0;
                (20.0_f64 * (20_000.0_f64 / 20.0_f64).powf(ratio)) as f32
            })
            .collect();

        for (label, grid) in [
            ("canonical_961", canonical),
            ("uniform_956", uniform),
            ("irregular", irregular),
            ("sparse_12", sparse),
            ("dense_8192", dense),
        ] {
            let values = synthetic_values(&grid);
            let log2_freqs: Vec<f64> = grid.iter().map(|&hz| f64::from(hz).log2()).collect();
            for octaves in [1.0 / 12.0, 0.25, 2.0] {
                let expected = naive_smooth_box_reference(&grid, &values, octaves);
                let actual = smooth_box(&log2_freqs, &values, octaves);
                assert_eq!(actual.len(), expected.len(), "{label} oct={octaves}");
                let max_diff = actual
                    .iter()
                    .zip(&expected)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0_f32, f32::max);
                assert!(
                    max_diff <= 1e-5,
                    "{label} oct={octaves} max_diff={max_diff} exceeded 1e-5 dB"
                );
            }
        }
    }

    #[test]
    fn smooth_box_preserves_boundary_cases() {
        // Empty slice.
        assert!(smooth_box(&[], &[], 2.0).is_empty());

        // Single-point window.
        let single_log2 = [1_000.0_f64.log2()];
        assert_eq!(smooth_box(&single_log2, &[3.25], 2.0), vec![3.25]);
        assert_eq!(smooth_box(&single_log2, &[3.25], 0.0), vec![3.25]);

        // Zero-octave window on strictly increasing grid returns original values.
        let log2_grid: Vec<f64> = GRID.iter().map(|&hz| f64::from(hz).log2()).collect();
        let values = synthetic_values(&GRID);
        let zero_out = smooth_box(&log2_grid, &values, 0.0);
        for (a, b) in zero_out.iter().zip(&values) {
            assert!((a - b).abs() <= 1e-6);
        }

        // Negative-octave window falls back to values[center_i].
        assert_eq!(smooth_box(&log2_grid, &values, -0.5), values);
    }

    #[test]
    #[should_panic(expected = "monotonically non-decreasing")]
    fn smooth_box_guards_against_non_monotonic_inputs() {
        let bad = [100.0_f64.log2(), 1_000.0_f64.log2(), 500.0_f64.log2()];
        let _ = smooth_box(&bad, &[0.0, 1.0, 2.0], 1.0);
    }
}
