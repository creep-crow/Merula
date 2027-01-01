//! Shared mono/stereo minimum-phase FIR finalization with preamp headroom
//! scaling, uniform realized-overshoot trimming, and T7 verification gating.
use std::fmt;

use super::{CalibrationCurve, T7Report, verify_t7_fir};

/// Margin subtracted below 0 dBFS when computing initial negative preamp.
const INITIAL_PREAMP_HEADROOM_DB: f32 = 0.2;

/// Extra margin trimmed when realized windowed FIR gain exceeds 0 dBFS.
const REALIZED_OVERSHOOT_TRIM_MARGIN_DB: f32 = 0.05;

/// Failure modes for shared minimum-phase FIR finalization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirFinalizeError {
    EmptyInput,
    NonFinite,
    SynthesisFailed,
    T7GateFailed,
}

impl fmt::Display for FirFinalizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyInput => "at least one channel curve is required",
            Self::NonFinite => "combined correction curve contains a non-finite value",
            Self::SynthesisFailed => "minimum-phase FIR synthesis rejected the curve",
            Self::T7GateFailed => {
                "minimum-phase FIR failed the T7 pre-onset, gain, anchor, or phase gate"
            }
        })
    }
}

impl std::error::Error for FirFinalizeError {}

/// Finalized mono or stereo minimum-phase FIR taps with shared preamp and T7
/// verification reports for every channel.
#[derive(Clone, Debug, PartialEq)]
pub struct FinalizedFirs {
    pub channels: Vec<Vec<f32>>,
    pub reports: Vec<T7Report>,
    pub preamp_db: f32,
}

/// Synthesizes minimum-phase FIRs for one or more channels with a shared
/// negative preamp, trims any realized windowing overshoot uniformly across all
/// channels so stereo L/R balance, causal onset, and 1 kHz anchor alignment
/// stay exact, and fails closed if any channel violates `verify_t7_fir` or
/// exceeds 0.0 dB peak gain.
pub fn finalize_minimum_phase_firs(
    curves: &[(&[f32], &[f32])],
    taps: usize,
) -> Result<FinalizedFirs, FirFinalizeError> {
    if curves.is_empty() {
        return Err(FirFinalizeError::EmptyInput);
    }
    let mut peak_db = f32::NEG_INFINITY;
    for &(frequencies_hz, gain_db) in curves {
        if frequencies_hz.len() != gain_db.len() || frequencies_hz.len() < 2 {
            return Err(FirFinalizeError::SynthesisFailed);
        }
        for &value in gain_db {
            if !value.is_finite() {
                return Err(FirFinalizeError::NonFinite);
            }
            peak_db = peak_db.max(value);
        }
    }
    if !peak_db.is_finite() {
        return Err(FirFinalizeError::NonFinite);
    }

    let mut preamp_db = if peak_db > 0.0 {
        -(peak_db + INITIAL_PREAMP_HEADROOM_DB)
    } else {
        0.0
    };

    let mut channels = Vec::with_capacity(curves.len());
    let mut reports = Vec::with_capacity(curves.len());
    for &(frequencies_hz, gain_db) in curves {
        let shifted = gain_db.iter().map(|value| value + preamp_db).collect();
        let curve = CalibrationCurve {
            frequencies_hz: frequencies_hz.to_vec(),
            gain_db: shifted,
            reference_residual_db: None,
        };
        let fir = curve
            .minimum_phase_fir(taps)
            .ok_or(FirFinalizeError::SynthesisFailed)?;
        let report = verify_t7_fir(&fir, preamp_db);
        channels.push(fir);
        reports.push(report);
    }

    // Guard against minor windowing overshoot (> 0 dB) on cut-only or near-unity
    // curves by trimming all channels with the same linear scalar so stereo L/R
    // balance, minimum-phase onset, and 1 kHz anchor alignment stay exact.
    let realized_peak_db = reports
        .iter()
        .map(|report| report.max_gain_db)
        .fold(f32::NEG_INFINITY, f32::max);
    if realized_peak_db > 0.0 && realized_peak_db.is_finite() {
        let trim_db = realized_peak_db + REALIZED_OVERSHOOT_TRIM_MARGIN_DB;
        let scale = 10f32.powf(-trim_db / 20.0);
        preamp_db -= trim_db;
        for channel in &mut channels {
            for sample in channel {
                *sample *= scale;
            }
        }
        reports = channels
            .iter()
            .map(|fir| verify_t7_fir(fir, preamp_db))
            .collect();
    }

    if reports
        .iter()
        .any(|report| !report.passed || !report.max_gain_db.is_finite() || report.max_gain_db > 0.0)
    {
        return Err(FirFinalizeError::T7GateFailed);
    }

    Ok(FinalizedFirs {
        channels,
        reports,
        preamp_db,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_grid() -> Vec<f32> {
        (-120..=120)
            .map(|i| 1000.0 * 2f32.powf(i as f32 / 24.0))
            .filter(|hz| (20.0..=20_000.0).contains(hz))
            .collect()
    }

    #[test]
    fn finalize_rejects_empty_and_non_finite_inputs() {
        assert_eq!(
            finalize_minimum_phase_firs(&[], 512).unwrap_err(),
            FirFinalizeError::EmptyInput
        );
        let grid = test_grid();
        let mut bad = vec![0.0f32; grid.len()];
        bad[5] = f32::NAN;
        assert_eq!(
            finalize_minimum_phase_firs(&[(&grid, &bad)], 512).unwrap_err(),
            FirFinalizeError::NonFinite
        );
    }

    #[test]
    fn finalize_stereo_applies_uniform_preamp_and_passes_t7() {
        let grid = test_grid();
        let left_db: Vec<f32> = grid
            .iter()
            .map(|&hz| if hz < 400.0 { 5.5 } else { 0.0 })
            .collect();
        let right_db: Vec<f32> = grid
            .iter()
            .map(|&hz| if hz < 400.0 { 2.5 } else { 0.0 })
            .collect();
        let finalized =
            finalize_minimum_phase_firs(&[(&grid, &left_db), (&grid, &right_db)], 1024).unwrap();
        assert_eq!(finalized.channels.len(), 2);
        assert_eq!(finalized.reports.len(), 2);
        assert!(finalized.preamp_db <= -5.7);
        for (fir, report) in finalized.channels.iter().zip(&finalized.reports) {
            assert!(report.passed, "report={report:?}");
            assert!(report.max_gain_db <= 0.0, "max_gain={}", report.max_gain_db);
            assert!(report.min_phase);
            let verified = verify_t7_fir(fir, finalized.preamp_db);
            assert!(verified.passed);
            assert!(verified.max_gain_db <= 0.0);
        }
    }
}
