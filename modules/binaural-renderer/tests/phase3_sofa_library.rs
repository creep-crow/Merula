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
