//! P1-4 offline regression fixtures.
//!
//! These tests use the public synthetic head as an analytic reference. They
//! do not claim equivalence to a measured SOFA or a physical rigid sphere.
//! Their purpose is to catch routing, delay, symmetry, domain, and A/B control
//! regressions deterministically when measured SOFA bytes are unavailable.

#[path = "support/rigid_sphere.rs"]
mod rigid_sphere;

use nsp_binaural::{BinauralConfig, BinauralEngine, BinauralError, preview_drr_fr_comp};
use rigid_sphere::{
    expected_median_impulse, peak_ab_difference, peak_abs_difference, render_single_impulse,
};
use std::sync::Arc;

#[test]
fn p14_synthetic_median_head_matches_the_public_analytic_reference() {
    const FRAMES: usize = 256;
    let mut config = BinauralConfig {
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    };
    config.block_frames = FRAMES;
    config.hybrid.max_direct_objects = 1;
    config.hybrid.externalization = 0.;

    for elevation in [-0.65_f64, 0., 0.65] {
        let actual = render_single_impulse(config.clone(), 0., elevation, FRAMES);
        let expected = expected_median_impulse(&config, elevation, FRAMES);
        let error = peak_abs_difference(&actual, &expected);
        assert!(error <= 2e-6, "elevation={elevation} peak error={error:e}");
    }
}

#[test]
fn p14_offline_ab_fixture_runs_one_output_at_a_time() {
    const FRAMES: usize = 256;
    let mut baseline = BinauralConfig {
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    };
    baseline.block_frames = FRAMES;
    baseline.hybrid.max_direct_objects = 1;
    baseline.hybrid.externalization = 0.;

    // A disabled compensation layer is an exact no-op. This is an A/B check
    // of the single-output fixture and also protects the default reference
    // path from an accidental gain or delay change.
    let a = render_single_impulse(baseline.clone(), 0., 0., FRAMES);
    let mut same = baseline.clone();
    same.hybrid.drr_fr_comp = 0.;
    same.hybrid.preference_tilt_db_per_oct = 0.;
    let b = render_single_impulse(same, 0., 0., FRAMES);
    assert_eq!(peak_ab_difference(&a, &b), 0.);

    // A non-zero target must be observable on the direct spatial path while
    // remaining finite. The exact shape is covered by the public preview API.
    let mut candidate = baseline;
    candidate.hybrid.drr_fr_comp = 1.;
    candidate.hybrid.preference_tilt_db_per_oct = -0.8;
    let c = render_single_impulse(candidate, 0., 0., FRAMES);
    let difference = peak_ab_difference(&a, &c);
    assert!(
        difference > 1e-5,
        "enabled A/B layer was inaudible: {difference:e}"
    );
    assert!(c.iter().flatten().all(|sample| sample.is_finite()));
}

#[test]
fn p14_mode2_domain_rejects_invalid_room_before_engine_preparation() {
    let mut config = BinauralConfig::default();
    assert!(
        !config.hybrid.reference,
        "default must remain a production head"
    );
    config.hybrid.room_dims_m = [2.5, 2.5, 2.5];
    assert!(!config.valid());
    assert!(matches!(
        BinauralEngine::new(config, Arc::default()),
        Err(BinauralError::UnsupportedDomain)
    ));
}

#[test]
fn p14_mode2_update_rejects_domain_fault_without_mutating_the_engine() {
    let valid = BinauralConfig {
        block_frames: 256,
        ..Default::default()
    };
    let preview = preview_drr_fr_comp(&valid.hybrid);
    let mut engine = BinauralEngine::new(valid.clone(), Arc::default()).unwrap();
    let control = valid.clone();
    let mut invalid = valid;
    invalid.hybrid.rt60_mid_s = 0.09;
    assert!(!invalid.valid());
    assert!(!engine.update(&invalid));
    assert!(engine.update(&control));

    assert!(preview.schroeder_hz.is_finite());
    assert!(preview.listening_distance_m.is_finite());
}
