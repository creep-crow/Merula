use nsp_binaural::Provenance;
use nsp_binaural::sofa_library::{
    DirectionalFeatures, HrtfFeatures, SofaLibraryEntry, SofaRole, SubjectKind, auditory_distance,
    sha256_hex,
};

fn entry(cells: Vec<DirectionalFeatures>) -> SofaLibraryEntry {
    let mut values = [0.0; 58];
    for cell in &cells {
        values[0] += cell.itd_us;
        values[1] += cell.ild_db;
    }
    SofaLibraryEntry {
        path: "synthetic.sofa".into(),
        content_sha256: [0; 32],
        sha256_hex: "00".repeat(32),
        accepted: true,
        effective_role: SofaRole::HumanHrtf,
        subject_kind: SubjectKind::Human,
        subject_id: "synthetic".into(),
        provenance: Provenance::default(),
        coverage: Default::default(),
        measured_distances_m: vec![1.0; cells.len()],
        features: Some(HrtfFeatures {
            values,
            direction_features: cells,
            weights: vec![1.0; 4],
        }),
        brir_compensation: None,
        reason: None,
    }
}

fn cell(direction: [f32; 3], rear: f32, elevation: f32) -> DirectionalFeatures {
    let mut left = [0.0; 28];
    let mut right = [0.0; 28];
    left[10] = rear + elevation;
    right[10] = rear + elevation;
    DirectionalFeatures {
        direction,
        itd_us: 0.0,
        ild_db: 0.0,
        left_erb_db: left,
        right_erb_db: right,
    }
}

#[test]
fn sha256_nist_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn shared_directional_cells_detect_rear_response_difference() {
    let dirs = [[1., 0., 0.], [0., 1., 0.], [-1., 0., 0.], [0., -1., 0.]];
    let a = entry(dirs.into_iter().map(|d| cell(d, 0., 0.)).collect());
    let b = entry(
        dirs.into_iter()
            .map(|d| cell(d, if d[0] < -0.5 { 6. } else { 0. }, 0.))
            .collect(),
    );
    assert!(auditory_distance(&a, &b).unwrap() > 0.1);
}

#[test]
fn shared_directional_cells_detect_elevation_response_difference() {
    let dirs = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [0., 0., -1.]];
    let a = entry(dirs.into_iter().map(|d| cell(d, 0., 0.)).collect());
    let b = entry(
        dirs.into_iter()
            .map(|d| cell(d, 0., if d[2].abs() > 0.5 { 5. } else { 0. }))
            .collect(),
    );
    assert!(auditory_distance(&a, &b).unwrap() > 0.1);
}

#[test]
fn render_audition_cli_applies_hybrid_config_and_rejects_invalid_values() {
    use std::fs;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    let bin = env!("CARGO_BIN_EXE_merula-binaural-inspect");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "merula-audition-cli-test-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();

    let run_audition = |name: &str, json: &str| {
        let req = dir.join(format!("{name}.json"));
        let out = dir.join(format!("{name}.wav"));
        fs::write(&req, json).unwrap();
        let status = Command::new(bin)
            .args([
                "render-audition",
                "--request",
                req.to_str().unwrap(),
                "--output",
                out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        (status, out)
    };

    // Valid requests with distinct headRadiusMm, nearFieldDvf, and decoder settings
    let (res_small_dvf, wav_small_dvf) = run_audition(
        "small-dvf-bimagls",
        r#"{"mode":"localization","durationMs":300,"sampleRate":48000,"azimuthDeg":60,"elevationDeg":0,"distanceM":0.6,"decoder":"bimagls","nearFieldDvf":true,"headRadiusMm":72.0}"#,
    );
    assert_eq!(
        res_small_dvf.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&res_small_dvf.stdout)
    );

    let (res_large_dvf, wav_large_dvf) = run_audition(
        "large-dvf-magls",
        r#"{"mode":"localization","durationMs":300,"sampleRate":48000,"azimuthDeg":60,"elevationDeg":0,"distanceM":0.6,"decoder":"magls-pc","nearFieldDvf":true,"headRadiusMm":108.0}"#,
    );
    assert_eq!(
        res_large_dvf.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&res_large_dvf.stdout)
    );

    let (res_small_nodvf, wav_small_nodvf) = run_audition(
        "small-nodvf-bimagls",
        r#"{"mode":"localization","durationMs":300,"sampleRate":48000,"azimuthDeg":60,"elevationDeg":0,"distanceM":0.6,"decoder":"bimagls","nearFieldDvf":false,"headRadiusMm":72.0}"#,
    );
    assert_eq!(
        res_small_nodvf.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&res_small_nodvf.stdout)
    );

    let bytes_small_dvf = fs::read(&wav_small_dvf).unwrap();
    let bytes_large_dvf = fs::read(&wav_large_dvf).unwrap();
    let bytes_small_nodvf = fs::read(&wav_small_nodvf).unwrap();
    assert!(bytes_small_dvf.len() > 44 && &bytes_small_dvf[0..4] == b"RIFF");
    assert_ne!(
        bytes_small_dvf, bytes_large_dvf,
        "distinct headRadiusMm/decoder must produce measurably different WAV outputs"
    );
    assert_ne!(
        bytes_small_dvf, bytes_small_nodvf,
        "toggling nearFieldDvf at 0.6m must produce measurably different WAV outputs"
    );

    // Invalid decoder, nearFieldDvf, and headRadiusMm values must exit with code 2 and JSON error
    for (name, bad_json) in [
        ("bad-decoder", r#"{"decoder":"unknown-mode"}"#),
        ("bad-dvf", r#"{"nearFieldDvf":"yes"}"#),
        ("low-radius", r#"{"headRadiusMm":65.0}"#),
        ("high-radius", r#"{"headRadiusMm":120.0}"#),
    ] {
        let (res, _) = run_audition(name, bad_json);
        assert_eq!(
            res.status.code(),
            Some(2),
            "expected exit code 2 for {name}, got {:?}, stdout: {}",
            res.status.code(),
            String::from_utf8_lossy(&res.stdout)
        );
        let stdout = String::from_utf8_lossy(&res.stdout);
        assert!(
            stdout.contains("\"type\":\"error\""),
            "expected structured JSON error for {name}, got {stdout}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
