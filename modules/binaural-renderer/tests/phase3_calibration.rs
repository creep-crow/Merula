use nsp_binaural::hptf::{
    CalibrationCurve, CalibrationError, CalibrationOptions, CompensationState, FrequencyResponse,
    Hptf5128Input, Rig, SofaDirectionResponse, T7Report, T7Summary, calibrate_5128,
    derive_sofa_common_response, evaluate_5128_holdout, parse_autoeq_csv, parse_fr_text,
    parse_rew_txt, verify_t7_fir,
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
        .map(|hz| offset + 2.0 * (hz / 1_000.).log2())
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
    let options = CalibrationOptions {
        max_boost_db: f32::NAN,
        ..CalibrationOptions::default()
    };
    assert_eq!(
        calibrate_5128(&input, &options),
        Err(CalibrationError::InvalidOptions)
    );
    let options = CalibrationOptions {
        max_boost_db: 19.,
        ..CalibrationOptions::default()
    };
    assert_eq!(
        calibrate_5128(&input, &options),
        Err(CalibrationError::InvalidOptions)
    );
}

#[test]
fn parsers_strip_metadata_comments_and_reject_unknown_units() {
    let csv = "# Model: fixture\nFrequency,Raw,Error\n20,1,0\n1000,0,0\n20000,-1,0\n";
    let parsed = parse_autoeq_csv(csv).unwrap();
    assert_eq!(parsed.response.db, vec![1.0, 0.0, -1.0]);
    let rew = "* Model: fixture\n20 1\n1000 0\n20000 -1\n";
    assert_eq!(parse_rew_txt(rew).unwrap().response.db.len(), 3);
    assert!(parse_autoeq_csv("frequency,magnitude\n20,1\n1000,0\n").is_err());
}

#[test]
fn t7_and_holdout_reports_measure_real_values() {
    let mut valid = vec![0.0f32; 256];
    valid[0] = 1.0;
    let report = verify_t7_fir(&valid, 0.0);
    assert!(report.passed);
    let mut non_minimum_phase = vec![0.0f32; 256];
    non_minimum_phase[1] = 1.0;
    assert!(!verify_t7_fir(&non_minimum_phase, 0.0).passed);
    let mut excessive = vec![0.0f32; 256];
    excessive[0] = 3.0;
    assert!(!verify_t7_fir(&excessive, 0.0).passed);
    assert!(evaluate_5128_holdout(None).is_none());
    assert!(evaluate_5128_holdout(Some(&response(0.0))).unwrap() > 0.0);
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

#[test]
fn parsers_share_fr_compile_semantics_for_bom_target_diffuse_rigs_and_errors() {
    let csv = "\u{feff}# Model: HD600\n# Rig: B&K\n# Target: diffuse\n\"frequency\",\"raw\",\"target\"\n\"20\",\"1.25\",\"0\"\n\"1000\",\"0.0\",\"0\"\n\"20000\",\"-1.75\",\"0\"\n";
    let parsed_csv = parse_autoeq_csv(csv).unwrap();
    let parsed_fr_csv = parse_fr_text(csv, "csv", None).unwrap();
    assert_eq!(parsed_csv, parsed_fr_csv);
    assert_eq!(parsed_csv.rig, Rig::Bk5128);
    assert_eq!(parsed_csv.compensation, CompensationState::None);
    assert_eq!(parsed_csv.response.db, vec![1.25, 0.0, -1.75]);

    for (rig_label, expected_rig) in [
        ("45ca", Rig::Gras711),
        ("kemar", Rig::Gras711),
        ("iec60318", Rig::Gras711),
        ("b&k", Rig::Bk5128),
    ] {
        let rew = format!(
            "\u{feff}* Model: fixture\n* Rig: {rig_label}\n* Target: diffuse\n* Freq(Hz) SPL(dB) Phase(degrees)\n20 1.0 -30\n1000 0.0 0\n20000 -1.0 30\n"
        );
        let parsed_rew = parse_rew_txt(&rew).unwrap();
        let parsed_fr_rew = parse_fr_text(&rew, "txt", None).unwrap();
        assert_eq!(parsed_rew, parsed_fr_rew, "{rig_label}");
        assert_eq!(parsed_rew.rig, expected_rig, "{rig_label}");
        assert_eq!(parsed_rew.compensation, CompensationState::None);
    }

    assert_eq!(
        parse_autoeq_csv("frequency,magnitude\n20,1\n1000,0\n"),
        Err(CalibrationError::UnknownUnits)
    );
    assert_eq!(
        parse_autoeq_csv("frequency,raw\n20,1\n20,0\n"),
        Err(CalibrationError::NonMonotonicGrid)
    );
    assert_eq!(
        parse_autoeq_csv("frequency,raw\n20,NaN\n1000,0\n"),
        Err(CalibrationError::NonFinite)
    );
    assert_eq!(
        parse_rew_txt("20 1\n1000 not-a-number\n"),
        Err(CalibrationError::MismatchedGrid)
    );

    let mut valid = vec![0.0f32; 256];
    valid[0] = 1.0;
    let report: T7Report = verify_t7_fir(&valid, 0.0);
    let summary: T7Summary = report;
    let copied = report;
    assert_eq!(summary, copied);
}

#[test]
fn legacy_parsers_distinguish_target_diffuse_from_compensation_diffuse() {
    let csv_target = "# Target: diffuse\nfrequency,raw\n20,0\n1000,0\n20000,0\n";
    let csv_comp = "# Compensation: diffuse\nfrequency,raw\n20,0\n1000,0\n20000,0\n";
    assert_eq!(
        parse_autoeq_csv(csv_target).unwrap().compensation,
        CompensationState::None
    );
    assert_eq!(
        parse_autoeq_csv(csv_target).unwrap(),
        parse_fr_text(csv_target, "csv", None).unwrap()
    );
    assert_eq!(
        parse_autoeq_csv(csv_comp).unwrap().compensation,
        CompensationState::DiffuseField
    );
    assert_eq!(
        parse_autoeq_csv(csv_comp).unwrap(),
        parse_fr_text(csv_comp, "csv", None).unwrap()
    );

    let rew_target = "* Target: diffuse\n20 0\n1000 0\n20000 0\n";
    let rew_comp = "* Compensation: diffuse\n20 0\n1000 0\n20000 0\n";
    assert_eq!(
        parse_rew_txt(rew_target).unwrap().compensation,
        CompensationState::None
    );
    assert_eq!(
        parse_rew_txt(rew_target).unwrap(),
        parse_fr_text(rew_target, "txt", None).unwrap()
    );
    assert_eq!(
        parse_rew_txt(rew_comp).unwrap().compensation,
        CompensationState::DiffuseField
    );
    assert_eq!(
        parse_rew_txt(rew_comp).unwrap(),
        parse_fr_text(rew_comp, "txt", None).unwrap()
    );
}

#[test]
fn legacy_parsers_skip_trailing_metadata_lines() {
    let csv = "# Model: HD600\nfrequency,raw\n20,-1.5\n1000,0.0\n20000,1.5\nMin: 20 Hz\nNotes: AutoEq export\nSource=AutoEq\n";
    let parsed_csv = parse_autoeq_csv(csv).unwrap();
    assert_eq!(
        parsed_csv.response.frequencies_hz,
        vec![20.0, 1000.0, 20000.0]
    );
    assert_eq!(parsed_csv.response.db, vec![-1.5, 0.0, 1.5]);
    assert_eq!(parsed_csv, parse_fr_text(csv, "csv", None).unwrap());

    let rew = "* Model: HD600\n* Freq(Hz) SPL(dB)\n20 -1.5\n1000 0.0\n20000 1.5\nMin: 20 Hz\nNotes: REW export\nSmoothing = 1/12\n";
    let parsed_rew = parse_rew_txt(rew).unwrap();
    assert_eq!(
        parsed_rew.response.frequencies_hz,
        vec![20.0, 1000.0, 20000.0]
    );
    assert_eq!(parsed_rew.response.db, vec![-1.5, 0.0, 1.5]);
    assert_eq!(parsed_rew, parse_fr_text(rew, "txt", None).unwrap());

    assert_eq!(
        parse_autoeq_csv("frequency,raw\n20,0\n1000,0\nnot metadata\n"),
        Err(CalibrationError::MismatchedGrid)
    );
    assert_eq!(
        parse_rew_txt("20 0\n1000 0\n1000:2.0\n"),
        Err(CalibrationError::MismatchedGrid)
    );
}
