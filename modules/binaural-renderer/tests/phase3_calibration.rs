use nsp_binaural::hptf::{
    CalibrationCurve, CalibrationError, CalibrationOptions, FrequencyResponse, Hptf5128Input,
    SofaDirectionResponse, calibrate_5128, derive_sofa_common_response,
};

fn grid() -> Vec<f32> {
    vec![
        20., 100., 250., 500., 1_000., 2_000., 4_000., 8_000., 12_000., 16_000., 20_000., 24_000.,
    ]
}

fn response(offset: f32) -> FrequencyResponse {
    let f = grid();
    let db = f
        .iter()
        .map(|hz| offset + 2.0 * ((hz / 1_000.).log2()))
        .collect();
    FrequencyResponse::new(f, db).unwrap()
}

#[test]
fn frequency_response_rejects_invalid_grids_and_nonfinite_values() {
    assert_eq!(
        FrequencyResponse::new(vec![20., 20.], vec![0., 0.]),
        Err(CalibrationError::NonMonotonicGrid)
    );
    assert_eq!(
        FrequencyResponse::new(vec![20., 1_000.], vec![0., f32::NAN]),
        Err(CalibrationError::NonFinite)
    );
    assert_eq!(
        FrequencyResponse::new(vec![20.], vec![0.]),
        Err(CalibrationError::MismatchedGrid)
    );
}

#[test]
fn sofa_common_response_uses_linear_power_and_normalizes_weights() {
    let frequencies = grid();
    let flat = FrequencyResponse::new(frequencies.clone(), vec![0.; frequencies.len()]).unwrap();
    let plus = FrequencyResponse::new(frequencies.clone(), vec![6.; frequencies.len()]).unwrap();
    let directions = vec![
        SofaDirectionResponse {
            weight: 1.,
            left: flat.clone(),
            right: flat.clone(),
        },
        SofaDirectionResponse {
            weight: 3.,
            left: plus.clone(),
            right: plus.clone(),
        },
    ];
    let common = derive_sofa_common_response(&directions).unwrap();
    // 25% at 0 dB and 75% at +6 dB, averaged in linear power.
    let expected = 10. * (0.25 + 0.75 * 10f32.powf(0.6)).log10();
    assert!((common.db[4] - expected).abs() < 1e-4);
}

#[test]
fn calibrate_5128_keeps_sofa_reference_residual_and_limits_boost() {
    let headphone = response(0.);
    let diffuse = response(3.);
    let sofa = vec![SofaDirectionResponse {
        weight: 4. * std::f32::consts::PI,
        left: response(1.),
        right: response(1.),
    }];
    let curve = calibrate_5128(
        &Hptf5128Input {
            headphone,
            diffuse_field: diffuse,
            sofa: Some(sofa),
            diffuse_field_is_inverse_compensation: false,
        },
        &CalibrationOptions::default(),
    )
    .unwrap();
    assert_eq!(curve.gain_db.len(), grid().len());
    assert!(curve.reference_residual_db.is_some());
    assert!(curve.gain_db.iter().all(|x| *x <= 6.0 + 1e-5));
}

#[test]
fn minimum_phase_fir_rejects_bad_tap_counts_and_is_finite() {
    let curve = CalibrationCurve {
        frequencies_hz: grid(),
        gain_db: vec![0.; 12],
        reference_residual_db: None,
    };
    assert!(curve.minimum_phase_fir(1).is_none());
    assert!(curve.minimum_phase_fir(65_537).is_none());
    let fir = curve.minimum_phase_fir(256).unwrap();
    assert_eq!(fir.len(), 256);
    assert!(fir.iter().all(|sample| sample.is_finite()));
}

#[test]
fn calibration_options_reject_nonfinite_and_out_of_range_values() {
    let input = Hptf5128Input {
        headphone: response(0.),
        diffuse_field: response(0.),
        sofa: None,
        diffuse_field_is_inverse_compensation: false,
    };
    let mut options = CalibrationOptions::default();
    options.max_boost_db = f32::NAN;
    assert_eq!(
        calibrate_5128(&input, &options),
        Err(CalibrationError::InvalidOptions)
    );
    options.max_boost_db = 19.;
    assert_eq!(
        calibrate_5128(&input, &options),
        Err(CalibrationError::InvalidOptions)
    );
}

#[test]
fn personal_l1_requires_five_distinct_reseatings_and_rolls_back_transactions() {
    use nsp_binaural::hptf::{
        CalibrationSession, CalibrationTransaction, PersonalCalibrationError, PersonalHpIrInput,
        PersonalL1Options, calibrate_personal_l1,
    };
    let base = response(0.);
    let identical = PersonalHpIrInput::new(vec![base.clone(); 5], vec![base; 5]);
    assert!(matches!(
        calibrate_personal_l1(&identical, PersonalL1Options::default()),
        Err(PersonalCalibrationError::IdenticalReseatings)
    ));
    let mut tx = CalibrationTransaction::new(CalibrationSession::Bypass);
    let result = tx.apply(CalibrationSession::PersonalL1, || {
        Err("cancelled".to_owned())
    });
    assert!(result.is_err());
    assert_eq!(tx.active(), CalibrationSession::Bypass);
}

#[test]
fn personal_l1_reports_seal_leak_without_discarding_measurement() {
    use nsp_binaural::hptf::{PersonalHpIrInput, PersonalL1Options, calibrate_personal_l1};
    let f = grid();
    let mut left = Vec::new();
    let mut right = Vec::new();
    for reseating in 0..5 {
        let mut values = vec![0.; f.len()];
        values[1] = if reseating == 0 {
            -8.
        } else {
            reseating as f32 * 0.1
        };
        values[4] = reseating as f32 * 0.1;
        left.push(FrequencyResponse::new(f.clone(), values.clone()).unwrap());
        right.push(FrequencyResponse::new(f.clone(), values).unwrap());
    }
    let result = calibrate_personal_l1(
        &PersonalHpIrInput::new(left, right),
        PersonalL1Options::default(),
    )
    .unwrap();
    assert!(result.seal_leak_left || result.seal_leak_right);
    assert_eq!(result.left.len(), PersonalL1Options::default().taps);
}
