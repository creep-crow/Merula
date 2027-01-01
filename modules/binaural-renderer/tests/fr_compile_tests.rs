use std::fs;
use std::path::{Path, PathBuf};

use nsp_binaural::hptf::{
    CompileRequest, FrCompileError, canonical_log_grid, compile_hptf_fr, high_shelf_db,
    low_shelf_db, parse_compile_request_json, parse_fr_text,
};

const BK: &str = include_str!("../data/diffuse-field-5128.csv");
const GRAS: &str = include_str!("../data/diffuse-field-gras-kemar.csv");

fn output_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("merula-fr-{}-{}", label, std::process::id()))
}

fn compile_request(input: &str) -> CompileRequest {
    CompileRequest {
        left_text: Some(input.into()),
        left_filename: Some("HD600-5128.csv".into()),
        taps: 256,
        name: Some("HD600".into()),
        ..CompileRequest::default()
    }
}

fn read_wav_header(path: &Path) -> Vec<u8> {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(&bytes[12..16], b"fmt ");
    assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 16);
    bytes
}

#[test]
fn parser_accepts_real_log_grid_and_preserves_metadata() {
    let text = "\u{feff}# Model: HD600\n# Rig: B&K 5128\n# Compensation: raw\nfrequency\traw\ttarget\n20.00\t-3\t0\n998.46\t-1\t0\n19955.54\t2\t0\n";
    let parsed = parse_fr_text(text, "auto", Some("measurement.csv")).unwrap();
    assert_eq!(parsed.model.as_deref(), Some("HD600"));
    assert_eq!(parsed.response.frequencies_hz, vec![20.0, 998.46, 19955.54]);
    assert_eq!(parsed.response.db, vec![-3.0, -1.0, 2.0]);
}

#[test]
fn parser_rejects_non_db_units_and_duplicate_grid_points() {
    let units =
        parse_fr_text("frequency,magnitude\n20,1\n1000,0\n20000,0\n", "csv", None).unwrap_err();
    assert_eq!(units.code, "UnknownUnits");
    let duplicate = parse_fr_text("frequency,raw\n20,1\n20,0\n20000,0\n", "csv", None).unwrap_err();
    assert_eq!(duplicate.code, "NonMonotonicGrid");
}

#[test]
fn canonical_grid_has_exact_required_points() {
    let grid = canonical_log_grid();
    assert_eq!(grid.first().copied(), Some(20.0));
    assert_eq!(grid.last().copied(), Some(20_000.0));
    assert!(grid.contains(&1_000.0));
    assert!(grid.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn analog_shelves_match_gain_limits_and_corner_values() {
    let q = std::f32::consts::FRAC_1_SQRT_2;
    for gain in [-12.0, -1.4, 0.0, 6.4, 12.0] {
        assert!((low_shelf_db(0.0001, gain, 125.0, q) - gain).abs() < 1e-3);
        assert!(low_shelf_db(10_000_000.0, gain, 125.0, q).abs() < 1e-3);
        assert!((low_shelf_db(125.0, gain, 125.0, q) - gain / 2.0).abs() < 1e-4);
        assert!(high_shelf_db(0.0001, gain, 2500.0, q).abs() < 1e-3);
        assert!((high_shelf_db(2500.0, gain, 2500.0, q) - gain / 2.0).abs() < 1e-4);
        assert!((high_shelf_db(10_000_000.0, gain, 2500.0, q) - gain).abs() < 1e-3);
    }
}

#[test]
fn mono_compile_writes_float32_48khz_wav_and_digest() {
    let directory = output_dir("mono");
    let _ = fs::remove_dir_all(&directory);
    let result = compile_hptf_fr(&compile_request(BK), &directory).unwrap();
    assert_eq!(result.channels, 1);
    assert_eq!(result.sample_rate_hz, 48_000);
    assert_eq!(result.taps, 256);
    assert!(result.t7.passed);
    assert!(result.reference.contains("HD600"));
    let path = PathBuf::from(&result.fir_file);
    let bytes = read_wav_header(&path);
    assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 3);
    assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
        48_000
    );
    assert_eq!(
        u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
        48_000 * 4
    );
    assert_eq!(u16::from_le_bytes(bytes[32..34].try_into().unwrap()), 4);
    assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), 32);
    assert_eq!(&bytes[36..40], b"data");
    assert_eq!(
        u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
        256 * 4
    );
    assert_eq!(
        result.digest,
        nsp_binaural::sofa_library::sha256_hex(&bytes)
    );
    assert!(
        bytes[44..]
            .chunks_exact(4)
            .all(|sample| { f32::from_le_bytes(sample.try_into().unwrap()).is_finite() })
    );
    let second = compile_hptf_fr(&compile_request(BK), &directory).unwrap();
    assert_eq!(second.digest, result.digest);
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn stereo_compile_uses_interleaved_two_channel_output_and_gras_warning() {
    let directory = output_dir("stereo");
    let _ = fs::remove_dir_all(&directory);
    let mut request = compile_request(GRAS);
    request.curve_mode = "raw-gras-711".into();
    request.left_filename = Some("hd600-gras-711.csv".into());
    request.right_text = Some(GRAS.into());
    request.right_filename = Some("hd600-gras-711-right.csv".into());
    let result = compile_hptf_fr(&request, &directory).unwrap();
    assert_eq!(result.channels, 2);
    assert_eq!(result.detected_rig, "711");
    assert_eq!(result.warnings.len(), 1);
    let bytes = read_wav_header(Path::new(&result.fir_file));
    assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 2);
    assert_eq!(
        u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
        48_000 * 2 * 4
    );
    assert_eq!(u16::from_le_bytes(bytes[32..34].try_into().unwrap()), 8);
    assert_eq!(
        u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
        256 * 2 * 4
    );
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn raw_5128_rejects_explicit_711_and_custom_target_is_required() {
    let mut request = compile_request(BK);
    request.left_filename = Some("measurement-711.csv".into());
    let directory = output_dir("errors");
    let error = compile_hptf_fr(&request, &directory).unwrap_err();
    assert_eq!(error.code, "IncompatibleRig");
    request.curve_mode = "raw-custom-target".into();
    let error = compile_hptf_fr(&request, &directory).unwrap_err();
    assert_eq!(error.code, "InvalidOptions");
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn request_json_decodes_full_escapes_and_defaults() {
    let request = parse_compile_request_json(
        r#"{"curveMode":"direct-eq","name":"HD \uD83C\uDFA7","unknown":{"x":true},"taps":128}"#,
    )
    .unwrap();
    assert_eq!(request.curve_mode, "direct-eq");
    assert_eq!(request.name.as_deref(), Some("HD 🎧"));
    assert_eq!(request.taps, 128);
    assert_eq!(request.max_boost_db, 6.0);
}

#[test]
fn json_error_has_frozen_shape() {
    let error = FrCompileError {
        code: "InvalidOptions".into(),
        detail: "bad".into(),
    };
    let json = nsp_binaural::hptf::compile_error_json(&error);
    assert_eq!(
        json,
        "{\"ok\":false,\"error\":\"InvalidOptions\",\"detail\":\"bad\"}"
    );
}

#[test]
fn all_curve_modes_emit_schema_valid_sources_and_pass_binaural_validator() {
    let directory = output_dir("modes");
    let _ = fs::remove_dir_all(&directory);
    let modes = [
        ("raw-5128", BK, None, "model-5128"),
        ("raw-gras-711", GRAS, None, "personal"),
        ("raw-custom-target", BK, Some(BK), "personal"),
        (
            "relative-error",
            "frequency,error\n20,2\n1000,0\n20000,-2\n",
            None,
            "personal",
        ),
        (
            "direct-eq",
            "frequency,gain_db\n20,3\n1000,0\n20000,-2\n",
            None,
            "personal",
        ),
    ];
    for (mode, left, target, expected_source) in modes {
        let mut request = compile_request(left);
        request.curve_mode = mode.into();
        request.left_filename = Some(format!("{mode}.csv"));
        request.target_text = target.map(str::to_owned);
        request.target_filename = target.map(|_| "target.csv".into());
        let result =
            compile_hptf_fr(&request, &directory).unwrap_or_else(|e| panic!("{mode}: {e}"));
        assert_eq!(result.source, expected_source, "{mode}");
        assert!(result.t7.passed, "{mode}");
        let escaped_fir = result.fir_file.replace('\\', "\\\\");
        let playback_json = format!(
            "{{\"outputProcessing\":{{\"headphoneCalibration\":{{\"source\":\"{}\",\"firFile\":\"{}\",\"digest\":\"{}\",\"reference\":\"{}\",\"compensationPolicy\":\"{}\"}}}}}}",
            result.source, escaped_fir, result.digest, result.reference, result.compensation_policy
        );
        let playback_path = directory.join(format!("playback-{mode}.json"));
        fs::write(&playback_path, &playback_json).unwrap();
        let report = nsp_binaural::sofa_library::validate_playback_config(&playback_path, None);
        assert!(report.ok, "{mode}: {:?}", report.checks);
    }
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn parser_handles_rew_numeric_comments_quoted_csv_and_metadata_negations() {
    let rew = "* 48000 Hz sample rate\n* 20 20000 Hz sweep\n* Compensation: uncompensated raw\n* Freq(Hz) SPL(dB) Phase(degrees)\n20.0 1.5 -30\n1000.0 0.0 0\n20000.0 -2.0 45\n";
    let parsed_rew = parse_fr_text(rew, "txt", None).unwrap();
    assert_eq!(
        parsed_rew.response.frequencies_hz,
        vec![20.0, 1000.0, 20000.0]
    );
    assert_eq!(parsed_rew.response.db, vec![1.5, 0.0, -2.0]);
    assert_eq!(
        parsed_rew.compensation,
        nsp_binaural::hptf::CompensationState::None
    );

    let quoted =
        "\"frequency\",\"raw\"\n\"20.00\",\"-1.0\"\n\"1000.00\",\"0.0\"\n\"20000.00\",\"1.5\"\n";
    let parsed_quoted = parse_fr_text(quoted, "csv", Some("quoted.csv")).unwrap();
    assert_eq!(parsed_quoted.response.db, vec![-1.0, 0.0, 1.5]);

    let spaced_csv = "frequency raw\n20 -1\n1000 0\n20000 1\n";
    let parsed_spaced = parse_fr_text(spaced_csv, "csv", Some("spaced.csv")).unwrap();
    assert_eq!(parsed_spaced.response.db, vec![-1.0, 0.0, 1.0]);

    let directory = output_dir("meta-guards");
    let _ = fs::remove_dir_all(&directory);
    let mut df_comp = compile_request(&format!("# Compensation: Diffuse Field\n{BK}"));
    df_comp.left_filename = Some("already-df.csv".into());
    assert_eq!(
        compile_hptf_fr(&df_comp, &directory).unwrap_err().code,
        "DoubleCompensation"
    );

    let mut mismatched_5128 = compile_request(BK);
    mismatched_5128.curve_mode = "raw-gras-711".into();
    mismatched_5128.left_filename = Some("HD600-5128.csv".into());
    assert_eq!(
        compile_hptf_fr(&mismatched_5128, &directory)
            .unwrap_err()
            .code,
        "IncompatibleRig"
    );
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn realistic_curves_steep_anchor_cut_only_and_shelves_pass_t7() {
    let directory = output_dir("realistic");
    let _ = fs::remove_dir_all(&directory);
    let points: Vec<(f32, f32)> = BK
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (f, d) = line.split_once(',')?;
            Some((f.parse().ok()?, d.parse().ok()?))
        })
        .collect();
    let make = |delta: &dyn Fn(f32) -> f32| {
        let mut out = String::from("frequency,raw\n");
        for &(f, d) in &points {
            out.push_str(&format!("{f:.2},{:.3}\n", d + delta(f)));
        }
        out
    };
    let hd600 = make(&|f| {
        -6.0 / (1.0 + (f / 55.0).powi(2)) + 2.5 * (-((f / 3200.0).log2() / 0.35).powi(2)).exp()
            - 4.0 * (-((f / 7500.0).log2() / 0.2).powi(2)).exp()
    });
    let steep_1k = make(&|f| {
        if f < 900.0 {
            8.0
        } else if f > 1100.0 {
            -8.0
        } else {
            0.0
        }
    });
    let cut_only = make(&|f| {
        4.0 * (-((f / 400.0).log2() / 0.4).powi(2)).exp()
            + 5.0 * (-((f / 3000.0).log2() / 0.3).powi(2)).exp()
    });
    for (preset, taps) in [
        ("dfmod", 1024),
        ("harman-oe-2018", 2048),
        ("harman-ie-2019", 2048),
        ("harman-ie-2019", 4096),
    ] {
        let mut req = compile_request(&hd600);
        req.shelf_preset = preset.into();
        req.taps = taps;
        let res = compile_hptf_fr(&req, &directory).unwrap();
        assert!(res.t7.passed && res.t7.max_gain_db <= 0.05);
    }
    for curve in [&steep_1k, &cut_only] {
        let mut req = compile_request(curve);
        req.taps = 2048;
        let res = compile_hptf_fr(&req, &directory).unwrap();
        assert!(res.t7.passed && res.t7.max_gain_db <= 0.05);
    }
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn speaker_shelf_presets_and_legacy_alias_warnings_are_stable() {
    let directory = output_dir("speaker-presets");
    let _ = fs::remove_dir_all(&directory);
    let expected = [
        (
            "flat",
            0.0,
            125.0,
            0.0,
            2_500.0,
            std::f32::consts::FRAC_1_SQRT_2,
        ),
        ("studio-nearfield", 3.5, 160.0, -1.5, 3_000.0, 0.55),
        ("living-room-speaker", 5.5, 140.0, -2.2, 2_800.0, 0.55),
        ("cinema-atmos", 6.5, 110.0, -2.5, 2_500.0, 0.60),
    ];
    for (preset, bass_db, bass_hz, treble_db, treble_hz, q) in expected {
        let mut request = compile_request(BK);
        request.shelf_preset = preset.into();
        let result = compile_hptf_fr(&request, &directory).unwrap();
        assert_eq!(
            result.shelf,
            nsp_binaural::hptf::ShelfParameters {
                bass_shelf_db: bass_db,
                bass_shelf_hz: bass_hz,
                treble_shelf_db: treble_db,
                treble_shelf_hz: treble_hz,
                shelf_q: q,
            }
        );
        assert!(result.warnings.is_empty());
    }
    let mut custom = compile_request(BK);
    custom.shelf_preset = "custom".into();
    custom.bass_shelf_db = Some(1.0);
    custom.bass_shelf_hz = Some(150.0);
    custom.treble_shelf_db = Some(-1.0);
    custom.treble_shelf_hz = Some(3_500.0);
    custom.shelf_q = Some(0.7);
    let custom_result = compile_hptf_fr(&custom, &directory).unwrap();
    assert_eq!(custom_result.shelf.bass_shelf_db, 1.0);
    assert_eq!(custom_result.shelf.treble_shelf_hz, 3_500.0);

    for preset in ["dfmod", "harman-oe-2018", "harman-ie-2019"] {
        let mut request = compile_request(BK);
        request.shelf_preset = preset.into();
        let result = compile_hptf_fr(&request, &directory).unwrap();
        assert!(result.warnings.iter().any(|warning| {
            warning.contains("deprecated")
                && warning.contains("flat")
                && warning.contains("studio-nearfield")
        }));
    }
    let mut unknown = compile_request(BK);
    unknown.shelf_preset = "headphone-target".into();
    let error = compile_hptf_fr(&unknown, &directory).unwrap_err();
    assert_eq!(
        error.detail,
        "shelfPreset must be flat, studio-nearfield, living-room-speaker, cinema-atmos, or custom"
    );
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn json_parser_enforces_nesting_limit_and_one_mib_request_cap() {
    let deep = format!("{}{}", "[".repeat(64), "]".repeat(64));
    assert_eq!(
        parse_compile_request_json(&deep).unwrap_err().code,
        "InvalidJson"
    );

    let big_curve = "20,0\n".repeat(70_000);
    let large_request = format!(
        "{{\"curveMode\":\"direct-eq\",\"leftText\":\"{big}\",\"rightText\":\"{big}\"}}",
        big = big_curve.replace('\n', "\\n")
    );
    assert!(large_request.len() > 512 * 1024 && large_request.len() < 1024 * 1024);
    let parsed = parse_compile_request_json(&large_request).unwrap();
    assert!(parsed.left_text.is_some() && parsed.right_text.is_some());

    let oversized = format!("{{\"leftText\":\"{}\"}}", "a".repeat(1024 * 1024));
    assert_eq!(
        parse_compile_request_json(&oversized).unwrap_err().code,
        "InvalidOptions"
    );
}

#[test]
fn json_parser_rejects_duplicate_keys_and_resource_limits() {
    assert_eq!(
        parse_compile_request_json(r#"{"format":"auto","format":"rew"}"#)
            .unwrap_err()
            .code,
        "InvalidJson"
    );

    let too_many_members = format!(
        "{{{}}}",
        (0..257)
            .map(|i| format!("\"k{i}\":0"))
            .collect::<Vec<_>>()
            .join(",")
    );
    assert_eq!(
        parse_compile_request_json(&too_many_members)
            .unwrap_err()
            .code,
        "InvalidJson"
    );

    let too_many_elements = format!("{{\"x\":[{}]}}", vec!["0"; 1025].join(","));
    assert_eq!(
        parse_compile_request_json(&too_many_elements)
            .unwrap_err()
            .code,
        "InvalidJson"
    );

    let inner = format!("[{}]", vec!["0"; 700].join(","));
    let too_many_nodes = format!("[{}]", vec![inner.as_str(); 100].join(","));
    assert!(too_many_nodes.len() < 1024 * 1024);
    assert_eq!(
        parse_compile_request_json(&too_many_nodes)
            .unwrap_err()
            .code,
        "InvalidJson"
    );
}

#[test]
fn t7_rejects_scaled_linear_phase_preringing_fir_with_real_pre_onset_db() {
    let taps = 128usize;
    let center = (taps / 2) as f32;
    let mut fir = vec![0.0f32; taps];
    for (i, sample) in fir.iter_mut().enumerate() {
        let x = i as f32 - center;
        let sinc = if x == 0.0 {
            0.25
        } else {
            (std::f32::consts::PI * 0.25 * x).sin() / (std::f32::consts::PI * x)
        };
        let hann = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (taps - 1) as f32).cos());
        *sample = 0.05 * sinc * hann;
    }
    let report = nsp_binaural::hptf::verify_t7_fir(&fir, -26.0);
    assert!(!report.min_phase);
    assert!(!report.passed);
    assert!(report.pre_onset_db > -30.0, "got {}", report.pre_onset_db);
}

#[test]
fn cli_compile_hptf_fr_enforces_allowed_root_and_preserves_standalone_mode() {
    let base = output_dir("cli-allowed-root");
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let base_canon = fs::canonicalize(&base).unwrap();
    let home = base_canon.join("home");
    let outside = base_canon.join("outside");
    let out_dir = home.join("headphone-calibrations");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let inside_csv = home.join("inside-5128.csv");
    let outside_csv = outside.join("outside-5128.csv");
    fs::write(&inside_csv, BK).unwrap();
    fs::write(&outside_csv, BK).unwrap();

    let linked = home.join("linked");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let home_cmd = home
            .to_str()
            .unwrap()
            .strip_prefix(r"\\?\")
            .unwrap_or(home.to_str().unwrap());
        let outside_cmd = outside
            .to_str()
            .unwrap()
            .strip_prefix(r"\\?\")
            .unwrap_or(outside.to_str().unwrap());
        let status = std::process::Command::new("cmd.exe")
            .current_dir(home_cmd)
            .args(["/d", "/c", "mklink", "/J", "linked", outside_cmd])
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &linked).unwrap();

    let bin = env!("CARGO_BIN_EXE_merula-binaural-inspect");
    let json_escape = |p: &Path| p.to_str().unwrap().replace('\\', "\\\\");

    // 1. In-root FR file succeeds with --allowed-root.
    let req_ok = home.join("req-ok.json");
    fs::write(
        &req_ok,
        format!(
            "{{\"leftPath\":\"{}\",\"taps\":256}}",
            json_escape(&inside_csv)
        ),
    )
    .unwrap();
    let out_ok = std::process::Command::new(bin)
        .args([
            "compile-hptf-fr",
            "--request-file",
            req_ok.to_str().unwrap(),
            "--output-dir",
            out_dir.to_str().unwrap(),
            "--allowed-root",
            home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_ok.status.code(), Some(0), "{out_ok:?}");
    let stdout_ok = String::from_utf8_lossy(&out_ok.stdout);
    assert!(stdout_ok.contains("\"ok\":true"), "{stdout_ok}");

    // 2. Out-of-root FR file is rejected with exit code 20 and structured JSON error.
    let req_out = home.join("req-out.json");
    fs::write(
        &req_out,
        format!(
            "{{\"leftPath\":\"{}\",\"taps\":256}}",
            json_escape(&outside_csv)
        ),
    )
    .unwrap();
    let out_rejected = std::process::Command::new(bin)
        .args([
            "compile-hptf-fr",
            "--request-file",
            req_out.to_str().unwrap(),
            "--output-dir",
            out_dir.to_str().unwrap(),
            "--allowed-root",
            home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_rejected.status.code(), Some(20), "{out_rejected:?}");
    let stdout_rejected = String::from_utf8_lossy(&out_rejected.stdout);
    assert!(
        stdout_rejected.contains("\"ok\":false")
            && stdout_rejected.contains("\"error\":\"InvalidOptions\""),
        "{stdout_rejected}"
    );

    // 3. Symlink/junction escape inside allowed-root is rejected with exit code 20.
    let req_link = home.join("req-link.json");
    fs::write(
        &req_link,
        format!(
            "{{\"leftPath\":\"{}\",\"taps\":256}}",
            json_escape(&linked.join("outside-5128.csv"))
        ),
    )
    .unwrap();
    let out_link = std::process::Command::new(bin)
        .args([
            "compile-hptf-fr",
            "--request-file",
            req_link.to_str().unwrap(),
            "--output-dir",
            out_dir.to_str().unwrap(),
            "--allowed-root",
            home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_link.status.code(), Some(20), "{out_link:?}");
    let stdout_link = String::from_utf8_lossy(&out_link.stdout);
    assert!(
        stdout_link.contains("\"ok\":false")
            && stdout_link.contains("\"error\":\"InvalidOptions\""),
        "{stdout_link}"
    );

    // 4. Omitting --allowed-root preserves standalone backward compatibility.
    let out_standalone = std::process::Command::new(bin)
        .args([
            "compile-hptf-fr",
            "--request-file",
            req_out.to_str().unwrap(),
            "--output-dir",
            out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_standalone.status.code(), Some(0), "{out_standalone:?}");

    #[cfg(windows)]
    let _ = fs::remove_dir(&linked);
    #[cfg(unix)]
    let _ = fs::remove_file(&linked);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn flat_shelf_steep_midband_drop_enforces_max_boost_and_passes_t7() {
    let directory = output_dir("steep-midband");
    let _ = fs::remove_dir_all(&directory);
    // Steep midband drop around 1 kHz in direct-eq mode: large negative dip at
    // and below 1 kHz with high positive level above 1 kHz. Previously, clamping
    // before anchoring let post-anchor boost exceed 20 dB.
    let mut rows = String::from("frequency,raw\n");
    for i in 0..240 {
        let hz = 20.0 * (20_000.0 / 20.0_f32).powf(i as f32 / 239.0);
        let db = if hz < 950.0 {
            -24.0
        } else if hz <= 1_050.0 {
            -18.0
        } else {
            6.0
        };
        rows.push_str(&format!("{hz:.3},{db:.3}\n"));
    }
    let mut request = compile_request(&rows);
    request.curve_mode = "direct-eq".into();
    request.shelf_preset = "flat".into();
    request.max_boost_db = 6.0;
    request.taps = 2048;

    let result = compile_hptf_fr(&request, &directory).unwrap();
    assert!(result.t7.passed, "t7={:?}", result.t7);
    assert!(
        result.t7.max_gain_db <= 0.0,
        "expected peak gain <= 0.0 dB, got {}",
        result.t7.max_gain_db
    );
    // With flat shelf and max_boost_db = 6.0, max boost relative to 1 kHz
    // must be <= 6.0 dB (so realized peak relative to 1 kHz is <= 6.05 dB).
    let relative_peak_db = result.t7.max_gain_db - result.t7.gain_1khz_db;
    assert!(
        relative_peak_db <= 6.05,
        "expected pre-shelf boost relative to 1 kHz <= 6.0 dB, got {relative_peak_db:.3} dB (preamp={:.3})",
        result.preamp_db
    );
    assert!(
        result.preamp_db >= -6.35,
        "expected preamp_db >= -6.35 dB for 6.0 dB max boost, got {}",
        result.preamp_db
    );
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn parse_autoeq_csv_parse_rew_txt_and_parse_fr_text_have_exact_parity() {
    use nsp_binaural::hptf::{
        CompensationState, Rig, parse_autoeq_csv, parse_fr_curve, parse_rew_txt,
    };

    let csv = "\u{feff}# Model: HD800S\n# Rig: KEMAR\n# Target: diffuse\nfrequency,raw,error\n20.0,-2.5,0.0\n1000.0,0.0,0.0\n20000.0,1.5,0.0\n";
    let via_legacy_csv = parse_autoeq_csv(csv).unwrap();
    let via_fr_text_csv = parse_fr_text(csv, "csv", None).unwrap();
    let via_fr_curve_csv = parse_fr_curve(csv, "csv", None).unwrap();
    assert_eq!(via_legacy_csv, via_fr_text_csv);
    assert_eq!(via_legacy_csv, via_fr_curve_csv);
    assert_eq!(via_legacy_csv.rig, Rig::Gras711);
    assert_eq!(via_legacy_csv.compensation, CompensationState::None);

    let rew = "\u{feff}* Model: HD800S\n* Rig: IEC60318\n* Target: diffuse\n* Freq(Hz) SPL(dB) Phase(degrees)\n20.0 -2.5 -10\n1000.0 0.0 0\n20000.0 1.5 10\n";
    let via_legacy_rew = parse_rew_txt(rew).unwrap();
    let via_fr_text_rew = parse_fr_text(rew, "txt", None).unwrap();
    let via_fr_curve_rew = parse_fr_curve(rew, "txt", None).unwrap();
    assert_eq!(via_legacy_rew, via_fr_text_rew);
    assert_eq!(via_legacy_rew, via_fr_curve_rew);
    assert_eq!(via_legacy_rew.rig, Rig::Gras711);
    assert_eq!(via_legacy_rew.compensation, CompensationState::None);

    let bk_csv = "\u{feff}# Rig: B&K\n# Target: diffuse\nfrequency,raw\n20,0\n1000,0\n20000,0\n";
    assert_eq!(parse_autoeq_csv(bk_csv).unwrap().rig, Rig::Bk5128);
    assert_eq!(
        parse_autoeq_csv(bk_csv).unwrap(),
        parse_fr_text(bk_csv, "csv", None).unwrap()
    );

    let gras_45ca = "\u{feff}* Rig: 45CA\n20 0\n1000 0\n20000 0\n";
    assert_eq!(parse_rew_txt(gras_45ca).unwrap().rig, Rig::Gras711);
    assert_eq!(
        parse_rew_txt(gras_45ca).unwrap(),
        parse_fr_text(gras_45ca, "txt", None).unwrap()
    );
}

#[test]
fn parser_skips_trailing_metadata_lines_in_rew_and_autoeq_exports() {
    use nsp_binaural::hptf::{parse_autoeq_csv, parse_rew_txt};

    let rew = "* Model: HD600\n* Rig: B&K 5128\n* Freq(Hz) SPL(dB) Phase(degrees)\n20.0 1.5 -30\n1000.0 0.0 0\n20000.0 -2.0 45\nMin: 20 Hz\nMax: 20000 Hz\nSmoothing = 1/12 octave\nNotes: exported from REW (raw SPL)\nNotes:\n";
    let rew_via_fr = parse_fr_text(rew, "txt", None).unwrap();
    let rew_via_auto = parse_fr_text(rew, "auto", Some("hd600.txt")).unwrap();
    let rew_via_legacy = parse_rew_txt(rew).unwrap();
    assert_eq!(rew_via_fr, rew_via_auto);
    assert_eq!(rew_via_fr, rew_via_legacy);
    assert_eq!(
        rew_via_fr.response.frequencies_hz,
        vec![20.0, 1000.0, 20000.0]
    );
    assert_eq!(rew_via_fr.response.db, vec![1.5, 0.0, -2.0]);
    assert_eq!(rew_via_fr.model.as_deref(), Some("HD600"));

    let autoeq = "# Model: HD650\n# Rig: GRAS 45CA\nfrequency,raw,error\n20.0,-1.0,0.0\n1000.0,0.0,0.0\n20000.0,1.25,0.0\nMin: 20 Hz\nNotes: AutoEq export, smoothed\nSource=AutoEq\nNotes:\n";
    let csv_via_fr = parse_fr_text(autoeq, "csv", None).unwrap();
    let csv_via_auto = parse_fr_text(autoeq, "auto", Some("hd650.csv")).unwrap();
    let csv_via_legacy = parse_autoeq_csv(autoeq).unwrap();
    assert_eq!(csv_via_fr, csv_via_auto);
    assert_eq!(csv_via_fr, csv_via_legacy);
    assert_eq!(
        csv_via_fr.response.frequencies_hz,
        vec![20.0, 1000.0, 20000.0]
    );
    assert_eq!(csv_via_fr.response.db, vec![-1.0, 0.0, 1.25]);
    assert_eq!(csv_via_fr.model.as_deref(), Some("HD650"));

    for bad_trailing in [
        "frequency,raw\n20,1\n1000,0\ntrailing garbage\n",
        "frequency,raw\n20,1\n1000,bad=value\n",
        "frequency,raw\n20,1\n1000:2.0\n",
        "20 1\n1000 bad\n",
    ] {
        let error = parse_fr_text(bad_trailing, "auto", None).unwrap_err();
        assert_eq!(error.code, "MismatchedGrid", "{bad_trailing}");
    }
}
