//! Personal five-reseating headphone transfer-function calibration.
//!
//! This module is deliberately independent from the renderer.  It performs
//! validation, robust statistics and FIR staging on the control thread.  The
//! renderer only receives an already committed FIR.
use super::{FrequencyResponse, inverse};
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
}
impl CalibrationTransaction {
    pub fn new(active: CalibrationSession) -> Self {
        Self {
            active,
            staged: None,
        }
    }
    pub fn active(&self) -> CalibrationSession {
        self.active
    }
    pub fn stage(&mut self, mode: CalibrationSession) {
        self.staged = Some(mode);
    }
    pub fn cancel(&mut self) {
        self.staged = None;
    }
    pub fn commit(&mut self) -> CalibrationSession {
        if let Some(mode) = self.staged.take() {
            self.active = mode;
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
        self.stage(mode);
        match operation() {
            Ok(()) => Ok(self.commit()),
            Err(error) => {
                self.active = previous;
                self.cancel();
                Err(error)
            }
        }
    }
}

fn aligned(curve: &FrequencyResponse) -> Result<Vec<f32>, PersonalCalibrationError> {
    if curve.frequencies_hz.len() != curve.db.len() || curve.db.iter().any(|x| !x.is_finite()) {
        return Err(PersonalCalibrationError::NonFinite);
    }
    if !curve.frequencies_hz.iter().all(|x| x.is_finite())
        || curve.frequencies_hz.windows(2).any(|w| w[0] >= w[1])
    {
        return Err(PersonalCalibrationError::MismatchedGrid);
    }
    let anchor = curve
        .frequencies_hz
        .iter()
        .position(|f| (*f - 1000.).abs() <= 1.)
        .ok_or(PersonalCalibrationError::MissingAnchor)?;
    let offset = curve.db[anchor];
    Ok(curve.db.iter().map(|x| x - offset).collect())
}

fn validate_side(
    curves: &[FrequencyResponse],
) -> Result<(Vec<f32>, Vec<Vec<f32>>, bool), PersonalCalibrationError> {
    if curves.len() != 5 {
        return Err(PersonalCalibrationError::NeedFiveReseatings);
    }
    let grid = curves[0].frequencies_hz.clone();
    let rows: Vec<Vec<f32>> = curves.iter().map(aligned).collect::<Result<_, _>>()?;
    if curves.iter().any(|c| c.frequencies_hz != grid) {
        return Err(PersonalCalibrationError::MismatchedGrid);
    }
    let mut sum_sq = 0.0_f32;
    let mut pairs = 0;
    for i in 0..5 {
        for j in i + 1..5 {
            let rms = (rows[i]
                .iter()
                .zip(&rows[j])
                .map(|(a, b)| (a - b) * (a - b))
                .sum::<f32>()
                / rows[i].len() as f32)
                .sqrt();
            if rms < 1e-3 {
                return Err(PersonalCalibrationError::IdenticalReseatings);
            }
            sum_sq += rms * rms;
            pairs += 1;
        }
    }
    let mean_sigma = (sum_sq / pairs as f32).sqrt();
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
    let k = options.sensitivity_k;
    (0..grid.len())
        .map(|i| {
            let mu = rows.iter().map(|r| r[i]).sum::<f32>() / rows.len() as f32;
            let sigma =
                (rows.iter().map(|r| (r[i] - mu).powi(2)).sum::<f32>() / rows.len() as f32).sqrt();
            let envelope = mu + k * sigma;
            // A one-half octave moving average is the specified smooth E_1/2.
            let mut smooth_sum = 0.;
            let mut smooth_n = 0.;
            for (j, &f) in grid.iter().enumerate() {
                if (f / grid[i]).log2().abs() <= 0.25 {
                    smooth_sum += {
                        let m = rows.iter().map(|r| r[j]).sum::<f32>() / rows.len() as f32;
                        let s = (rows.iter().map(|r| (r[j] - m).powi(2)).sum::<f32>()
                            / rows.len() as f32)
                            .sqrt();
                        m + k * s
                    };
                    smooth_n += 1.;
                }
            }
            let smooth = smooth_sum / smooth_n.max(1.);
            let eps = (envelope - smooth).abs() + options.sigma_weight * sigma;
            // Norcross inverse, with a unit desired signal and bounded correction.
            let correction = envelope / (1. + options.beta * eps * eps);
            (-correction).clamp(-60., 6.)
        })
        .collect()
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
    let left_db = target(&left_grid, &left_rows, options);
    let right_db = target(&right_grid, &right_rows, options);
    let left_target = response(left_grid.clone(), left_db.clone())?;
    let right_target = response(right_grid, right_db.clone())?;
    let left = inverse(&left_db, options.taps).ok_or(PersonalCalibrationError::FftDesignFailed)?;
    let right =
        inverse(&right_db, options.taps).ok_or(PersonalCalibrationError::FftDesignFailed)?;
    Ok(PersonalL1Calibration {
        left,
        right,
        left_target,
        right_target,
        seal_leak_left: leak_l,
        seal_leak_right: leak_r,
        options,
    })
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
                .map(|i| &rows[*i])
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
