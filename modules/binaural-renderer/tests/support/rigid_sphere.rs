//! Small offline fixtures for the analytic synthetic head.
//!
//! The fixture intentionally renders one engine at a time. It is useful for
//! A/B checks without keeping a second renderer alive in a production-like
//! loop or relying on a private kernel implementation.

use nsp_binaural::{BinauralConfig, BinauralEngine, Kernel, ObjectSlice, SceneFrame, cartesian};
use std::sync::Arc;

pub const REFERENCE_DELAY: usize = 48;

pub fn point(azimuth_rad: f64, elevation_rad: f64) -> [f64; 3] {
    cartesian(azimuth_rad, elevation_rad, 1.)
}

/// Render one isolated impulse and return the single output of this fixture.
/// A fresh engine is created for every call, so callers can compare A and B
/// sequentially without introducing a dual-engine runtime path.
pub fn render_single_impulse(
    mut config: BinauralConfig,
    azimuth_rad: f64,
    elevation_rad: f64,
    frames: usize,
) -> Vec<[f32; 2]> {
    config.block_frames = frames;
    config.hybrid.max_direct_objects = 1;
    config.hybrid.externalization = 0.;
    let mut engine = BinauralEngine::new(config, Arc::default()).unwrap();
    let mut pcm = vec![0.; frames];
    pcm[0] = 1.;
    let object = ObjectSlice {
        slot_id: 0,
        generation: 1,
        raw_xyz_m: point(azimuth_rad, elevation_rad),
        gain: 1.,
        pcm: &pcm,
    };
    let scene = SceneFrame {
        seq: 0,
        frames,
        discontinuity: false,
        objects: std::slice::from_ref(&object),
        beds: &[],
        lfe: None,
    };
    let mut left = vec![f32::NAN; frames];
    let mut right = vec![f32::NAN; frames];
    engine.process_block(&scene, &mut left, &mut right).unwrap();
    assert!(left.iter().chain(&right).all(|sample| sample.is_finite()));
    left.into_iter().zip(right).map(|(l, r)| [l, r]).collect()
}

/// Analytic impulse response for the symmetric synthetic head. The fixture
/// uses median azimuth so the synthetic ITD is exactly zero and no fractional
/// delay approximation is hidden in the expected values.
pub fn expected_median_impulse(
    config: &BinauralConfig,
    elevation_rad: f64,
    frames: usize,
) -> Vec<[f64; 2]> {
    let kernel = Kernel::synthetic(
        0.,
        elevation_rad as f32,
        config.hybrid.head_radius_m,
        Some(config.hybrid.hoa_order),
    );
    let mut expected = vec![[0.; 2]; frames];
    for (tap, ears) in kernel.ears[0].iter().zip(kernel.ears[1].iter()).enumerate() {
        let index = REFERENCE_DELAY + tap;
        if index < frames {
            expected[index] = [f64::from(*ears.0), f64::from(*ears.1)];
        }
    }
    expected
}

pub fn peak_abs_difference(actual: &[[f32; 2]], expected: &[[f64; 2]]) -> f64 {
    assert_eq!(actual.len(), expected.len());
    actual
        .iter()
        .zip(expected)
        .flat_map(|(a, b)| (0..2).map(move |ear| (f64::from(a[ear]) - b[ear]).abs()))
        .fold(0., f64::max)
}

pub fn peak_ab_difference(a: &[[f32; 2]], b: &[[f32; 2]]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .flat_map(|(x, y)| (0..2).map(move |ear| f64::from((x[ear] - y[ear]).abs())))
        .fold(0., f64::max)
}
