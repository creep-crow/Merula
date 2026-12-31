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
    assert!(result.t7_left.passed && result.t7_right.passed);
    assert!(result.t7_left.max_gain_db <= 0.0 && result.t7_right.max_gain_db <= 0.0);
}

#[test]
fn personal_l1_applies_shared_preamp_and_passes_t7_on_boosted_notch() {
    use nsp_binaural::hptf::{
        PersonalHpIrInput, PersonalL1Options, calibrate_personal_l1, verify_t7_fir,
    };
    let freqs: Vec<f32> = (0..120)
        .map(|i| 20.0 * (20_000.0 / 20.0_f32).powf(i as f32 / 119.0))
        .collect();
    let mut left = Vec::new();
    let mut right = Vec::new();
    for reseating in 0..5 {
        let jitter = (reseating as f32 - 2.0) * 0.35;
        let l_vals: Vec<f32> = freqs
            .iter()
            .map(|&hz| {
                let dip = if (200.0..=500.0).contains(&hz) {
                    -10.0
                } else {
                    0.0
                };
                dip + jitter * (hz / 1_000.0).ln().sin()
            })
            .collect();
        let r_vals: Vec<f32> = freqs
            .iter()
            .map(|&hz| {
                let dip = if (200.0..=500.0).contains(&hz) {
                    -6.0
                } else {
                    0.0
                };
                dip - jitter * (hz / 1_000.0).ln().cos()
            })
            .collect();
        left.push(FrequencyResponse::new(freqs.clone(), l_vals).unwrap());
        right.push(FrequencyResponse::new(freqs.clone(), r_vals).unwrap());
    }
    let cal = calibrate_personal_l1(
        &PersonalHpIrInput::new(left, right),
        PersonalL1Options::default(),
    )
    .unwrap();
    assert!(
        cal.preamp_db < 0.0,
        "expected negative preamp_db, got {}",
        cal.preamp_db
    );
    for fir in [&cal.left, &cal.right] {
        let report = verify_t7_fir(fir, cal.preamp_db);
        assert!(report.passed, "report={report:?}");
        assert!(
            report.max_gain_db <= 0.0,
            "max_gain_db={}",
            report.max_gain_db
        );
    }
}

#[test]
fn compile_personal_l1_cli_accepts_large_10_reseating_payload_and_passes_t7() {
    use nsp_binaural::hptf::verify_t7_fir;
    use std::process::Command;

    let freqs: Vec<f32> = (0..400)
        .map(|i| 20.0 * (20_000.0 / 20.0_f32).powf(i as f32 / 399.0))
        .collect();
    let make_ear = |sign: f32| -> String {
        let curves: Vec<String> = (0..5)
            .map(|reseating| {
                let jitter = (reseating as f32 - 2.0) * 0.4 * sign;
                let freq_json = freqs
                    .iter()
                    .map(|f| format!("{f:.4}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let db_json = freqs
                    .iter()
                    .map(|&hz| {
                        let dip = if (180.0..=450.0).contains(&hz) {
                            -9.0
                        } else {
                            0.0
                        };
                        format!("{:.4}", dip + jitter * (hz / 1_000.0).ln().sin())
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!("{{\"frequenciesHz\":[{freq_json}],\"db\":[{db_json}]}}")
            })
            .collect();
        format!("[{}]", curves.join(","))
    };
    let payload = format!(
        "{{\"sensitivity\":\"nominal\",\"beta\":0.2,\"taps\":2048,\"sampleRate\":48000,\"left\":{},\"right\":{}}}",
        make_ear(1.0),
        make_ear(-1.0)
    );
    assert!(
        payload.len() > 64 * 1024 && payload.len() < 1024 * 1024,
        "expected payload > 64 KiB, got {} bytes",
        payload.len()
    );

    let dir = std::env::temp_dir().join(format!("merula-l1-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let req_path = dir.join("request.json");
    let wav_path = dir.join("personal-l1.wav");
    std::fs::write(&req_path, &payload).unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_merula-binaural-inspect"))
        .args([
            "compile-personal-l1",
            "--request",
            req_path.to_str().unwrap(),
            "--output",
            wav_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "cli failed: stdout={} stderr={}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );

    let wav_bytes = std::fs::read(&wav_path).unwrap();
    assert_eq!(&wav_bytes[0..4], b"RIFF");
    assert_eq!(&wav_bytes[8..12], b"WAVE");
    assert_eq!(u16::from_le_bytes(wav_bytes[20..22].try_into().unwrap()), 3);
    assert_eq!(u16::from_le_bytes(wav_bytes[22..24].try_into().unwrap()), 2);
    let data = &wav_bytes[44..];
    assert_eq!(data.len(), 2048 * 2 * 4);
    let mut left_fir = Vec::with_capacity(2048);
    let mut right_fir = Vec::with_capacity(2048);
    for frame in data.chunks_exact(8) {
        left_fir.push(f32::from_le_bytes(frame[0..4].try_into().unwrap()));
        right_fir.push(f32::from_le_bytes(frame[4..8].try_into().unwrap()));
    }
    let left_report = verify_t7_fir(&left_fir, 0.0);
    let right_report = verify_t7_fir(&right_fir, 0.0);
    // Verify using the realized 1 kHz gain (shared negative preamp) and <= 0.0 dB peak.
    let shared_1khz = left_report.gain_1khz_db;
    assert!((left_report.gain_1khz_db - right_report.gain_1khz_db).abs() < 0.05);
    for fir in [&left_fir, &right_fir] {
        let report = verify_t7_fir(fir, shared_1khz);
        assert!(report.passed, "report={report:?}");
        assert!(
            report.max_gain_db <= 0.0,
            "expected max_gain_db <= 0.0, got {}",
            report.max_gain_db
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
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

fn dense_log_grid(points: usize) -> Vec<f32> {
    let mut grid: Vec<f32> = (0..points)
        .map(|i| {
            let ratio = i as f64 / (points - 1) as f64;
            (20.0_f64 * (20_000.0_f64 / 20.0_f64).powf(ratio)) as f32
        })
        .collect();
    grid[0] = 20.0;
    *grid.last_mut().unwrap() = 20_000.0;
    // Guarantee an exact 1 kHz anchor point while keeping strict monotonicity.
    let nearest = grid
        .iter()
        .enumerate()
        .min_by(|a, b| (a.1 - 1_000.0).abs().total_cmp(&(b.1 - 1_000.0).abs()))
        .unwrap()
        .0;
    grid[nearest] = 1_000.0;
    grid
}

#[test]
fn calibration_smoothing_scales_linearly_on_dense_grids() {
    use nsp_binaural::hptf::{
        CompileRequest, PersonalHpIrInput, PersonalL1Options, calibrate_personal_l1,
        compile_hptf_fr,
    };
    use std::fs;
    use std::time::Instant;

    let bk_csv = include_str!("../data/diffuse-field-5128.csv");
    let out_dir =
        std::env::temp_dir().join(format!("merula-perf-compile-fr-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    let stereo_req = CompileRequest {
        left_text: Some(bk_csv.to_owned()),
        left_filename: Some("HD600-L-5128.csv".to_owned()),
        right_text: Some(bk_csv.to_owned()),
        right_filename: Some("HD600-R-5128.csv".to_owned()),
        taps: 256,
        name: Some("HD600-Stereo".to_owned()),
        ..CompileRequest::default()
    };

    // Warm up once so FFT planning and filesystem caches do not skew timings.
    let _ = compile_hptf_fr(&stereo_req, &out_dir).unwrap();
    let t0 = Instant::now();
    for _ in 0..3 {
        let compiled = compile_hptf_fr(&stereo_req, &out_dir).unwrap();
        assert_eq!(compiled.channels, 2);
        assert!(compiled.t7.passed);
    }
    let stereo_compile_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 3.0;
    let _ = fs::remove_dir_all(&out_dir);

    let make_5128 = |n: usize| {
        let freqs = dense_log_grid(n);
        let hp_db: Vec<f32> = freqs
            .iter()
            .enumerate()
            .map(|(i, hz)| 3.0 * (hz / 1_000.0).log2().sin() + 1.5 * ((i as f32) * 0.03).cos())
            .collect();
        let df_db: Vec<f32> = freqs.iter().map(|hz| 0.5 * (hz / 1_000.0).log2()).collect();
        Hptf5128Input {
            headphone: FrequencyResponse::new(freqs.clone(), hp_db).unwrap(),
            diffuse_field: FrequencyResponse::new(freqs, df_db).unwrap(),
            sofa: None,
            diffuse_field_is_inverse_compensation: false,
        }
    };

    let make_personal = |n: usize| {
        let freqs = dense_log_grid(n);
        let mut left = Vec::with_capacity(5);
        let mut right = Vec::with_capacity(5);
        for seat in 0..5 {
            let l_db: Vec<f32> = freqs
                .iter()
                .enumerate()
                .map(|(i, hz)| {
                    2.5 * (hz / 1_000.0).log2().sin()
                        + (seat as f32 - 2.0) * (0.25 + 0.1 * ((i as f32) * 0.05).cos())
                })
                .collect();
            let r_db: Vec<f32> = freqs
                .iter()
                .enumerate()
                .map(|(i, hz)| {
                    2.0 * (hz / 1_000.0).log2().cos()
                        + (seat as f32 - 2.0) * (0.25 + 0.1 * ((i as f32) * 0.07).sin())
                })
                .collect();
            left.push(FrequencyResponse::new(freqs.clone(), l_db).unwrap());
            right.push(FrequencyResponse::new(freqs.clone(), r_db).unwrap());
        }
        PersonalHpIrInput::new(left, right)
    };

    let opts_5128 = CalibrationOptions::default();
    let input_4096 = make_5128(4_096);
    let input_8192 = make_5128(8_192);

    // Warm up once, then average enough iterations to smooth out OS scheduling jitter.
    let _ = calibrate_5128(&input_4096, &opts_5128).unwrap();
    let t1 = Instant::now();
    for _ in 0..20 {
        let res = calibrate_5128(&input_4096, &opts_5128).unwrap();
        assert_eq!(res.gain_db.len(), 4_096);
    }
    let cal_4096_ms = t1.elapsed().as_secs_f64() * 1_000.0 / 20.0;

    let t2 = Instant::now();
    for _ in 0..20 {
        let res = calibrate_5128(&input_8192, &opts_5128).unwrap();
        assert_eq!(res.gain_db.len(), 8_192);
    }
    let cal_8192_ms = t2.elapsed().as_secs_f64() * 1_000.0 / 20.0;

    let opts_l1 = PersonalL1Options::default();
    let personal_4096 = make_personal(4_096);
    let personal_8192 = make_personal(8_192);

    let _ = calibrate_personal_l1(&personal_4096, opts_l1).unwrap();
    let t3 = Instant::now();
    for _ in 0..5 {
        let l1_4096 = calibrate_personal_l1(&personal_4096, opts_l1).unwrap();
        assert_eq!(l1_4096.left.len(), opts_l1.taps);
    }
    let l1_4096_ms = t3.elapsed().as_secs_f64() * 1_000.0 / 5.0;

    let t4 = Instant::now();
    for _ in 0..5 {
        let l1_8192 = calibrate_personal_l1(&personal_8192, opts_l1).unwrap();
        assert_eq!(l1_8192.left.len(), opts_l1.taps);
    }
    let l1_8192_ms = t4.elapsed().as_secs_f64() * 1_000.0 / 5.0;

    let ratio_5128 = cal_8192_ms / cal_4096_ms.max(1e-6);
    let ratio_l1 = l1_8192_ms / l1_4096_ms.max(1e-6);
    eprintln!(
        "BENCH stereo_compile_fr_961={stereo_compile_ms:.2}ms \
         calibrate_5128_4096={cal_4096_ms:.2}ms \
         calibrate_5128_8192={cal_8192_ms:.2}ms (ratio={ratio_5128:.2}x) \
         personal_l1_4096={l1_4096_ms:.2}ms \
         personal_l1_8192={l1_8192_ms:.2}ms (ratio={ratio_l1:.2}x)"
    );

    // Quadratic scaling yields ~4x when doubling N; linear scaling stays well below 3.2x.
    assert!(
        ratio_5128 < 3.2,
        "calibrate_5128 did not scale linearly: 4096={cal_4096_ms:.2}ms 8192={cal_8192_ms:.2}ms ratio={ratio_5128:.2}x"
    );
    assert!(
        ratio_l1 < 3.0,
        "calibrate_personal_l1 did not scale linearly: 4096={l1_4096_ms:.2}ms 8192={l1_8192_ms:.2}ms ratio={ratio_l1:.2}x"
    );
}
