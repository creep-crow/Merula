//! Personal five-reseating headphone transfer-function calibration.
//!
//! This module is deliberately independent from the renderer.  It performs
//! validation, robust statistics and FIR staging on the control thread.  The
//! renderer only receives an already committed FIR.
use super::{
    CalibrationOptions, FirFinalizeError, FrequencyResponse, T7Report, apply_l0_guardrails,
    finalize_minimum_phase_firs,
};
use std::fmt;

/// Five measurements of one ear, taken after independent reseatings.
#[derive(Clone, Debug)]
pub struct PersonalHpIrInput {
    pub left: Vec<FrequencyResponse>,
    pub right: Vec<FrequencyResponse>,
}

impl PersonalHpIrInput {
    pub fn new(left: Vec<FrequencyResponse>, right: Vec<FrequencyResponse>) -> Self {
        Self { left, right }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonalSensitivity {
    Conservative,
    Nominal,
    Sensitive,
}
impl PersonalSensitivity {
    pub const fn k(self) -> f32 {
        match self {
            Self::Conservative => 0.5,
            Self::Nominal => 1.0,
            Self::Sensitive => 1.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PersonalL1Options {
    /// Upper-envelope multiplier.  The supported values are 0.5, 1.0 and 1.5.
    pub sensitivity_k: f32,
    /// Norcross regularization coefficient.
    pub beta: f32,
    /// Number of taps in the minimum-phase FIR.
    pub taps: usize,
    /// Sigma contribution to the Gómez Bolaños error term.
    pub sigma_weight: f32,
}
impl Default for PersonalL1Options {
    fn default() -> Self {
        Self {
            sensitivity_k: 1.0,
            beta: 0.2,
            taps: 2048,
            sigma_weight: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersonalCalibrationError {
    NeedFiveReseatings,
    MismatchedGrid,
    NonFinite,
    MissingAnchor,
    IdenticalReseatings,
    InvalidOptions,
    FftDesignFailed,
    T7GateFailed,
}
impl fmt::Display for PersonalCalibrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NeedFiveReseatings => "exactly five reseatings are required per ear",
            Self::MismatchedGrid => "reseatings must share one frequency grid",
            Self::NonFinite => "personal response contains a non-finite value",
            Self::MissingAnchor => "personal response must include a 1 kHz anchor",
            Self::IdenticalReseatings => "reseatings are copied or have insufficient variance",
            Self::InvalidOptions => "personal calibration options are invalid",
            Self::FftDesignFailed => "minimum-phase FIR design failed",
            Self::T7GateFailed => {
                "minimum-phase FIR failed the T7 pre-onset, gain, anchor, or phase gate"
            }
        })
    }
}
impl std::error::Error for PersonalCalibrationError {}

/// A resulting L1 calibration.  `left` and `right` are causal minimum-phase
/// FIRs.  The response vectors are retained for audit and LOO reports.
#[derive(Clone, Debug)]
pub struct PersonalL1Calibration {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub left_target: FrequencyResponse,
    pub right_target: FrequencyResponse,
    pub preamp_db: f32,
    pub t7_left: T7Report,
    pub t7_right: T7Report,
    pub seal_leak_left: bool,
    pub seal_leak_right: bool,
    pub options: PersonalL1Options,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PersonalLooReport {
    pub left_rms_db: [f32; 5],
    pub right_rms_db: [f32; 5],
    pub mean_left_rms_db: f32,
    pub mean_right_rms_db: f32,
}

/// The active calibration mode.  A session owns at most one of these modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalibrationSession {
    #[default]
    Bypass,
    Model5128,
    PersonalL1,
}

/// Transactional mode holder used by control code.  `stage` does not alter
/// `active`; `commit` is the only operation that makes a staged mode visible.
#[derive(Clone, Debug, Default)]
pub struct CalibrationTransaction {
    active: CalibrationSession,
    staged: Option<CalibrationSession>,
    active_fir: Option<Vec<f32>>,
    staged_fir: Option<Vec<f32>>,
}
impl CalibrationTransaction {
    pub fn new(active: CalibrationSession) -> Self {
        Self {
            active,
            staged: None,
            active_fir: None,
            staged_fir: None,
        }
    }
    pub fn active(&self) -> CalibrationSession {
        self.active
    }
    pub fn stage(&mut self, mode: CalibrationSession) {
        self.staged = Some(mode);
        self.staged_fir = None;
    }
    pub fn stage_with_fir(&mut self, mode: CalibrationSession, fir: Vec<f32>) {
        self.staged = Some(mode);
        self.staged_fir = Some(fir);
    }
    pub fn active_fir(&self) -> Option<&[f32]> {
        self.active_fir.as_deref()
    }
    pub fn cancel(&mut self) {
        self.staged = None;
        self.staged_fir = None;
    }
    pub fn commit(&mut self) -> CalibrationSession {
        if let Some(mode) = self.staged.take() {
            self.active = mode;
            self.active_fir = self.staged_fir.take();
        }
        self.active
    }
    pub fn apply<F>(
        &mut self,
        mode: CalibrationSession,
        operation: F,
    ) -> Result<CalibrationSession, String>
    where
        F: FnOnce() -> Result<(), String>,
    {
        let previous = self.active;
        let previous_fir = self.active_fir.clone();
        self.stage(mode);
        match operation() {
            Ok(()) => Ok(self.commit()),
            Err(error) => {
                self.active = previous;
                self.active_fir = previous_fir;
                self.cancel();
                Err(error)
            }
        }
    }
}

fn aligned(curve: &FrequencyResponse) -> Result<Vec<f32>, PersonalCalibrationError> {
    if curve.frequencies_hz.len() < 2
        || curve.frequencies_hz.len() != curve.db.len()
        || curve.db.iter().any(|x| !x.is_finite())
    {
        return Err(PersonalCalibrationError::NonFinite);
    }
    if !curve
        .frequencies_hz
        .iter()
        .all(|x| x.is_finite() && *x > 0.)
        || curve.frequencies_hz.windows(2).any(|w| w[0] >= w[1])
    {
        return Err(PersonalCalibrationError::MismatchedGrid);
    }
    let first = curve.frequencies_hz[0];
    let last = *curve.frequencies_hz.last().unwrap();
    if !(first..=last).contains(&1000.0) {
        return Err(PersonalCalibrationError::MissingAnchor);
    }
    let offset = curve.sample(1000.0);
    Ok(curve.db.iter().map(|x| x - offset).collect())
}

type ResampledEar = (Vec<f32>, Vec<Vec<f32>>, bool);

fn validate_side(curves: &[FrequencyResponse]) -> Result<ResampledEar, PersonalCalibrationError> {
    if curves.len() != 5 {
        return Err(PersonalCalibrationError::NeedFiveReseatings);
    }
    let grid = curves[0].frequencies_hz.clone();
    let rows: Vec<Vec<f32>> = curves.iter().map(aligned).collect::<Result<_, _>>()?;
    if curves.iter().any(|c| c.frequencies_hz != grid) {
        return Err(PersonalCalibrationError::MismatchedGrid);
    }
    let mut sigma_sq = 0.0_f32;
    for i in 0..rows[0].len() {
        let mean = rows.iter().map(|row| row[i]).sum::<f32>() / 5.0;
        let sigma = (rows.iter().map(|row| (row[i] - mean).powi(2)).sum::<f32>() / 4.0).sqrt();
        sigma_sq += sigma * sigma;
    }
    let mean_sigma = (sigma_sq / rows[0].len() as f32).sqrt();
    if mean_sigma < 0.05 {
        return Err(PersonalCalibrationError::IdenticalReseatings);
    }
    let leak = seal_leak(&rows, &grid);
    Ok((grid, rows, leak))
}

fn seal_leak(rows: &[Vec<f32>], grid: &[f32]) -> bool {
    let mut count = 0;
    for (i, &hz) in grid.iter().enumerate() {
        if (40.0..=150.0).contains(&hz) {
            let mut values: Vec<f32> = rows.iter().map(|r| r[i]).collect();
            values.sort_by(f32::total_cmp);
            let median = values[2];
            if rows.iter().any(|r| r[i] < median - 6.) {
                count += 1;
            }
        }
    }
    count > 0
}

fn target(grid: &[f32], rows: &[Vec<f32>], options: PersonalL1Options) -> Vec<f32> {
    if grid.is_empty() {
        return Vec::new();
    }
    assert!(
        grid.iter().all(|f| f.is_finite() && *f > 0.0) && grid.windows(2).all(|w| w[0] <= w[1]),
        "l1_personal::target requires finite, positive, monotonically non-decreasing frequencies"
    );
    let k = options.sensitivity_k;
    let mut means = vec![0.0f32; grid.len()];
    let mut sigmas = vec![0.0f32; grid.len()];
    for index in 0..grid.len() {
        means[index] = rows.iter().map(|row| row[index]).sum::<f32>() / rows.len() as f32;
        sigmas[index] = (rows
            .iter()
            .map(|row| (row[index] - means[index]).powi(2))
            .sum::<f32>()
            / (rows.len() - 1) as f32)
            .sqrt();
    }
    let envelopes: Vec<f32> = means
        .iter()
        .zip(&sigmas)
        .map(|(mean, sigma)| mean + k * sigma)
        .collect();
    let mut prefix_envelopes = Vec::with_capacity(grid.len() + 1);
    prefix_envelopes.push(0.0_f64);
    let mut acc = 0.0_f64;
    for &envelope in &envelopes {
        acc += f64::from(envelope);
        prefix_envelopes.push(acc);
    }

    const HALF_OCTAVE_RADIUS: f32 = 0.25;
    let mut left = 0usize;
    let mut right = 0usize;
    let mut output = Vec::with_capacity(grid.len());
    for (i, &center_hz) in grid.iter().enumerate() {
        while left < i && (grid[left] / center_hz).log2().abs() > HALF_OCTAVE_RADIUS {
            left += 1;
        }
        if right < i {
            right = i;
        }
        while right < grid.len() && (grid[right] / center_hz).log2().abs() <= HALF_OCTAVE_RADIUS {
            right += 1;
        }
        // A one-half octave moving average is the specified smooth E_1/2.
        let count = (right - left).max(1) as f64;
        let smooth = ((prefix_envelopes[right] - prefix_envelopes[left]) / count) as f32;
        let envelope = envelopes[i];
        let eps = (envelope - smooth).abs() + options.sigma_weight * sigmas[i];
        // Norcross inverse, with a unit desired signal and bounded correction.
        let signal = 10f32.powf(envelope / 20.0);
        let regularization = 10f32.powf(eps / 20.0) - 1.0;
        let correction =
            signal / (signal * signal + options.beta * regularization * regularization);
        output.push((20.0 * correction.max(1e-12).log10()).clamp(-60., 6.));
    }
    output
}

fn response(
    grid: Vec<f32>,
    values: Vec<f32>,
) -> Result<FrequencyResponse, PersonalCalibrationError> {
    FrequencyResponse::new(grid, values).map_err(|_| PersonalCalibrationError::MismatchedGrid)
}

pub fn calibrate_personal_l1(
    input: &PersonalHpIrInput,
    options: PersonalL1Options,
) -> Result<PersonalL1Calibration, PersonalCalibrationError> {
    if ![0.5, 1.0, 1.5]
        .iter()
        .any(|k| (options.sensitivity_k - k).abs() < f32::EPSILON)
        || ![0.05, 0.2, 0.5]
            .iter()
            .any(|b| (options.beta - b).abs() < f32::EPSILON)
        || !(2..=65_536).contains(&options.taps)
        || !options.sigma_weight.is_finite()
        || options.sigma_weight < 0.
    {
        return Err(PersonalCalibrationError::InvalidOptions);
    }
    let (left_grid, left_rows, leak_l) = validate_side(&input.left)?;
    let (right_grid, right_rows, leak_r) = validate_side(&input.right)?;
    if left_grid != right_grid {
        return Err(PersonalCalibrationError::MismatchedGrid);
    }
    let measured_left = target(&left_grid, &left_rows, options);
    let measured_right = target(&right_grid, &right_rows, options);
    let working_grid = uniform_log_grid();
    let left_db: Vec<f32> = working_grid
        .iter()
        .map(|frequency| interpolate(&left_grid, &measured_left, *frequency))
        .collect();
    let right_db: Vec<f32> = working_grid
        .iter()
        .map(|frequency| interpolate(&right_grid, &measured_right, *frequency))
        .collect();
    let guarded_left = apply_l0_guardrails(&working_grid, &left_db, &CalibrationOptions::default());
    let guarded_right =
        apply_l0_guardrails(&working_grid, &right_db, &CalibrationOptions::default());
    let left_target = response(working_grid.clone(), guarded_left.clone())?;
    let right_target = response(working_grid.clone(), guarded_right.clone())?;
    let finalized = finalize_minimum_phase_firs(
        &[
            (&working_grid, &guarded_left),
            (&working_grid, &guarded_right),
        ],
        options.taps,
    )
    .map_err(|error| match error {
        FirFinalizeError::NonFinite => PersonalCalibrationError::NonFinite,
        FirFinalizeError::EmptyInput | FirFinalizeError::SynthesisFailed => {
            PersonalCalibrationError::FftDesignFailed
        }
        FirFinalizeError::T7GateFailed => PersonalCalibrationError::T7GateFailed,
    })?;
    let mut channels = finalized.channels.into_iter();
    let left = channels
        .next()
        .ok_or(PersonalCalibrationError::FftDesignFailed)?;
    let right = channels
        .next()
        .ok_or(PersonalCalibrationError::FftDesignFailed)?;
    let mut reports = finalized.reports.into_iter();
    let t7_left = reports
        .next()
        .ok_or(PersonalCalibrationError::T7GateFailed)?;
    let t7_right = reports
        .next()
        .ok_or(PersonalCalibrationError::T7GateFailed)?;
    Ok(PersonalL1Calibration {
        left,
        right,
        left_target,
        right_target,
        preamp_db: finalized.preamp_db,
        t7_left,
        t7_right,
        seal_leak_left: leak_l,
        seal_leak_right: leak_r,
        options,
    })
}

fn uniform_log_grid() -> Vec<f32> {
    (-600..=600)
        .map(|index| 1000.0 * 2f32.powf(index as f32 / 96.0))
        .filter(|frequency| (20.0..=20_000.0).contains(frequency))
        .collect()
}

fn interpolate(grid: &[f32], values: &[f32], frequency: f32) -> f32 {
    if frequency <= grid[0] {
        return values[0];
    }
    if frequency >= *grid.last().unwrap() {
        return *values.last().unwrap();
    }
    let high = grid.partition_point(|value| *value < frequency);
    let low = high - 1;
    let fraction = (frequency.ln() - grid[low].ln()) / (grid[high].ln() - grid[low].ln());
    values[low] + (values[high] - values[low]) * fraction
}

pub fn design_personal_l1(
    input: &PersonalHpIrInput,
) -> Result<PersonalL1Calibration, PersonalCalibrationError> {
    calibrate_personal_l1(input, PersonalL1Options::default())
}

pub fn calibrate_personal_hptf(
    input: &PersonalHpIrInput,
    options: PersonalL1Options,
) -> Result<PersonalL1Calibration, PersonalCalibrationError> {
    calibrate_personal_l1(input, options)
}

pub fn evaluate_personal_loo(
    input: &PersonalHpIrInput,
) -> Result<PersonalLooReport, PersonalCalibrationError> {
    let (grid_l, rows_l, _) = validate_side(&input.left)?;
    let (grid_r, rows_r, _) = validate_side(&input.right)?;
    if grid_l != grid_r {
        return Err(PersonalCalibrationError::MismatchedGrid);
    }
    let mut left = [0.; 5];
    let mut right = [0.; 5];
    for held in 0..5 {
        for (out, rows) in [(&mut left[held], &rows_l), (&mut right[held], &rows_r)] {
            let mean = (0..5)
                .filter(|i| *i != held)
                .map(|i| &rows[i])
                .collect::<Vec<_>>();
            let mut sum = 0.;
            let mut n = 0;
            for i in 0..grid_l.len() {
                let m = mean.iter().map(|r| r[i]).sum::<f32>() / mean.len() as f32;
                sum += (m - rows[held][i]).powi(2);
                n += 1;
            }
            *out = (sum / n as f32).sqrt();
        }
    }
    Ok(PersonalLooReport {
        left_rms_db: left,
        right_rms_db: right,
        mean_left_rms_db: left.iter().sum::<f32>() / 5.,
        mean_right_rms_db: right.iter().sum::<f32>() / 5.,
    })
}

pub use PersonalCalibrationError as L1CalibrationError;

/// Compatibility spelling used by the calibration protocol.
pub fn personal_l1_calibration(
    input: &PersonalHpIrInput,
    options: PersonalL1Options,
) -> Result<PersonalL1Calibration, PersonalCalibrationError> {
    calibrate_personal_l1(input, options)
}

/// Short alias for the five-fold leave-one-out diagnostic.
pub fn personal_loo(
    input: &PersonalHpIrInput,
) -> Result<PersonalLooReport, PersonalCalibrationError> {
    evaluate_personal_loo(input)
}

impl CalibrationTransaction {
    /// Begin an atomic update. The active mode remains unchanged until commit.
    pub fn begin(&mut self, mode: CalibrationSession) {
        self.stage(mode);
    }
    /// Roll back any staged update and return the unchanged active mode.
    pub fn rollback(&mut self) -> CalibrationSession {
        self.cancel();
        self.active
    }
}
pub type CalibrationSessionState = CalibrationTransaction;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hptf::canonical_log_grid;

    fn naive_target_reference(
        grid: &[f32],
        rows: &[Vec<f32>],
        options: PersonalL1Options,
    ) -> Vec<f32> {
        let k = options.sensitivity_k;
        let mut means = vec![0.0f32; grid.len()];
        let mut sigmas = vec![0.0f32; grid.len()];
        for index in 0..grid.len() {
            means[index] = rows.iter().map(|row| row[index]).sum::<f32>() / rows.len() as f32;
            sigmas[index] = (rows
                .iter()
                .map(|row| (row[index] - means[index]).powi(2))
                .sum::<f32>()
                / (rows.len() - 1) as f32)
                .sqrt();
        }
        let envelopes: Vec<f32> = means
            .iter()
            .zip(&sigmas)
            .map(|(mean, sigma)| mean + k * sigma)
            .collect();
        (0..grid.len())
            .map(|i| {
                let envelope = envelopes[i];
                let mut smooth_sum: f32 = 0.0;
                let mut smooth_n: f32 = 0.0;
                for (j, &f) in grid.iter().enumerate() {
                    if (f / grid[i]).log2().abs() <= 0.25 {
                        smooth_sum += envelopes[j];
                        smooth_n += 1.0;
                    }
                }
                let smooth = smooth_sum / smooth_n.max(1.0);
                let eps = (envelope - smooth).abs() + options.sigma_weight * sigmas[i];
                let signal = 10f32.powf(envelope / 20.0);
                let regularization = 10f32.powf(eps / 20.0) - 1.0;
                let correction =
                    signal / (signal * signal + options.beta * regularization * regularization);
                (20.0 * correction.max(1e-12).log10()).clamp(-60., 6.)
            })
            .collect()
    }

    fn synthetic_reseatings(grid: &[f32]) -> Vec<Vec<f32>> {
        (0..5)
            .map(|seat| {
                grid.iter()
                    .enumerate()
                    .map(|(i, hz)| {
                        3.0 * (hz / 1_000.0).log2().sin()
                            + (seat as f32 - 2.0) * (0.3 + 0.15 * ((i as f32) * 0.11).cos())
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn target_matches_naive_reference_across_grids() {
        let canonical = canonical_log_grid();
        assert_eq!(canonical.len(), 961);

        let uniform = uniform_log_grid();
        assert_eq!(uniform.len(), 956);

        let irregular = vec![
            20.0, 27.5, 42.0, 75.0, 120.0, 215.0, 410.0, 690.0, 1_000.0, 1_450.0, 2_700.0, 4_900.0,
            7_800.0, 12_300.0, 16_500.0, 20_000.0,
        ];
        let sparse = vec![
            20.0, 100.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0, 20_000.0,
        ];
        let dense: Vec<f32> = (0..8_192)
            .map(|i| {
                let ratio = i as f64 / 8_191.0;
                (20.0_f64 * (20_000.0_f64 / 20.0_f64).powf(ratio)) as f32
            })
            .collect();

        let options = PersonalL1Options::default();
        for (label, grid) in [
            ("canonical_961", canonical),
            ("uniform_956", uniform),
            ("irregular", irregular),
            ("sparse_9", sparse),
            ("dense_8192", dense),
        ] {
            let rows = synthetic_reseatings(&grid);
            let expected = naive_target_reference(&grid, &rows, options);
            let actual = target(&grid, &rows, options);
            assert_eq!(actual.len(), expected.len(), "{label}");
            let max_diff = actual
                .iter()
                .zip(&expected)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                max_diff <= 1e-5,
                "{label} max_diff={max_diff} exceeded 1e-5 dB"
            );
        }
    }

    #[test]
    fn target_preserves_f32_half_octave_boundary_semantics() {
        // Specific boundary pair where f32 `(f / center).log2().abs() <= 0.25`
        // includes `f`, whereas f64 `(f.log2() - center.log2()).abs() <= 0.25`
        // would exclude `f`.
        let center = 31.422_476_f32;
        let boundary_hi = 37.367_832_f32;
        assert!((boundary_hi / center).log2().abs() <= 0.25);
        assert!((f64::from(boundary_hi).log2() - f64::from(center).log2()).abs() > 0.25);

        let options = PersonalL1Options::default();

        // 1. Minimal grid containing the exact pair with strongly contrasting
        //    envelopes so any inclusion/exclusion mismatch causes a large shift.
        let pair_grid = vec![20.0, center, boundary_hi, 1_000.0, 20_000.0];
        let pair_rows: Vec<Vec<f32>> = (0..5)
            .map(|seat| {
                let offset = (seat as f32 - 2.0) * 0.25;
                vec![
                    0.0 + offset,
                    0.0 + offset,
                    12.0 + offset,
                    0.0 + offset,
                    0.0 + offset,
                ]
            })
            .collect();
        let expected_pair = naive_target_reference(&pair_grid, &pair_rows, options);
        let actual_pair = target(&pair_grid, &pair_rows, options);
        let max_pair_diff = actual_pair
            .iter()
            .zip(&expected_pair)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_pair_diff <= 1e-5,
            "boundary pair max_diff={max_pair_diff} exceeded 1e-5 dB"
        );

        // 2. Dense cluster of ULP neighbors straddling both lower (-0.25 oct)
        //    and upper (+0.25 oct) thresholds across multiple centers.
        let mut threshold_grid = vec![20.0_f32, center, boundary_hi, 1_000.0, 20_000.0];
        let ratio_hi = 2.0_f64.powf(0.25);
        let ratio_lo = 2.0_f64.powf(-0.25);
        for &c in &[center, 125.0_f32, 1_000.0_f32, 6_324.555_f32] {
            threshold_grid.push(c);
            for raw in [
                (f64::from(c) * ratio_lo) as f32,
                (f64::from(c) * ratio_hi) as f32,
            ] {
                let bits = raw.to_bits();
                for delta in -2i32..=2 {
                    let neighbor = f32::from_bits(bits.wrapping_add_signed(delta));
                    if neighbor.is_finite() && neighbor > 0.0 {
                        threshold_grid.push(neighbor);
                    }
                }
            }
        }
        threshold_grid.sort_by(f32::total_cmp);
        threshold_grid.dedup();

        let threshold_rows: Vec<Vec<f32>> = (0..5)
            .map(|seat| {
                let seat_delta = (seat as f32 - 2.0) * 0.3;
                threshold_grid
                    .iter()
                    .enumerate()
                    .map(|(idx, _)| if idx % 2 == 0 { -6.0 } else { 9.0 } + seat_delta)
                    .collect()
            })
            .collect();

        let expected = naive_target_reference(&threshold_grid, &threshold_rows, options);
        let actual = target(&threshold_grid, &threshold_rows, options);
        assert_eq!(actual.len(), expected.len());
        let max_diff = actual
            .iter()
            .zip(&expected)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff <= 1e-5,
            "threshold ULP grid max_diff={max_diff} exceeded 1e-5 dB"
        );
    }

    #[test]
    fn target_handles_empty_and_single_point_grids() {
        let options = PersonalL1Options::default();
        assert!(target(&[], &[], options).is_empty());
        let rows = vec![vec![0.0], vec![0.5], vec![-0.5], vec![0.25], vec![-0.25]];
        let single = target(&[1_000.0], &rows, options);
        assert_eq!(single.len(), 1);
        assert!(single[0].is_finite());
    }

    #[test]
    #[should_panic(expected = "monotonically non-decreasing")]
    fn target_guards_against_non_monotonic_grid() {
        let rows = vec![vec![0.0, 0.0, 0.0]; 5];
        let _ = target(
            &[100.0, 1_000.0, 500.0],
            &rows,
            PersonalL1Options::default(),
        );
    }
}
