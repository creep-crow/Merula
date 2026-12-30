// Shared scene fixture builders, stereo render helpers, and -110 dBFS
// comparison utilities for binaural-renderer tests.
#[allow(unused_imports)]
use nsp_binaural::{
    BedSlice, BinauralConfig, BinauralEngine, HeadPose, ObjectSlice, SceneFrame, cartesian,
};
#[allow(unused_imports)]
use std::sync::Arc;

#[allow(dead_code)]
pub const MINUS_110_DB: f64 = 3.162_277_660_168_379e-6;

#[allow(dead_code)]
pub const BED_ANGLES_22: [(f64, f64); 22] = [
    (30., 0.),
    (-30., 0.),
    (0., 0.),
    (0., 0.),
    (90., 0.),
    (-90., 0.),
    (135., 0.),
    (-135., 0.),
    (45., 45.),
    (-45., 45.),
    (135., 45.),
    (-135., 45.),
    (45., -30.),
    (-45., -30.),
    (135., -30.),
    (-135., -30.),
    (180., 0.),
    (15., 0.),
    (-15., 0.),
    (0., 90.),
    (0., 45.),
    (180., 45.),
];

#[allow(dead_code)]
pub fn engine(cfg: BinauralConfig) -> BinauralEngine {
    BinauralEngine::new(cfg, Arc::default()).unwrap()
}

#[allow(dead_code)]
pub const fn empty_frame(frames: usize) -> SceneFrame<'static> {
    SceneFrame {
        seq: 0,
        frames,
        discontinuity: false,
        objects: &[],
        beds: &[],
        lfe: None,
    }
}

#[allow(dead_code)]
pub fn frame<'a>(
    frames: usize,
    objects: &'a [ObjectSlice<'a>],
    beds: &'a [BedSlice<'a>],
) -> SceneFrame<'a> {
    SceneFrame {
        seq: 0,
        frames,
        discontinuity: false,
        objects,
        beds,
        lfe: None,
    }
}

#[allow(dead_code)]
pub fn object_with(
    slot_id: u32,
    generation: u64,
    raw_xyz_m: [f64; 3],
    pcm: &[f32],
) -> ObjectSlice<'_> {
    ObjectSlice {
        slot_id,
        generation,
        raw_xyz_m,
        gain: 1.,
        pcm,
    }
}

#[allow(dead_code)]
pub fn object(pcm: &[f32], raw_xyz_m: [f64; 3]) -> ObjectSlice<'_> {
    object_with(0, 1, raw_xyz_m, pcm)
}

#[allow(dead_code)]
pub fn object_polar(pcm: &[f32], az_deg: f64, el_deg: f64) -> ObjectSlice<'_> {
    object(pcm, cartesian(az_deg.to_radians(), el_deg.to_radians(), 1.))
}

#[allow(dead_code)]
pub fn yaw_rad_at(angle_rad: f64, timestamp_ns: u64) -> HeadPose {
    let (s, c) = (0.5 * angle_rad).sin_cos();
    HeadPose {
        quat_xyzw: [0., 0., s as f32, c as f32],
        timestamp_ns,
        flags: 1,
        ..Default::default()
    }
}

#[allow(dead_code)]
pub fn yaw_rad(angle_rad: f64) -> HeadPose {
    yaw_rad_at(angle_rad, 0)
}

#[allow(dead_code)]
pub fn yaw_deg_at(degrees: f64, timestamp_ns: u64) -> HeadPose {
    yaw_rad_at(degrees.to_radians(), timestamp_ns)
}

#[allow(dead_code)]
pub fn yaw_deg(degrees: f64) -> HeadPose {
    yaw_deg_at(degrees, 0)
}

#[allow(dead_code)]
pub fn render(engine: &mut BinauralEngine, scene: &SceneFrame<'_>) -> Vec<[f32; 2]> {
    let mut l = vec![f32::NAN; scene.frames];
    let mut r = vec![f32::NAN; scene.frames];
    engine.process_block(scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    l.into_iter().zip(r).map(|(l, r)| [l, r]).collect()
}

#[allow(dead_code)]
pub fn render_array<const N: usize>(
    engine: &mut BinauralEngine,
    scene: &SceneFrame<'_>,
) -> [[f32; 2]; N] {
    let mut l = [f32::NAN; N];
    let mut r = [f32::NAN; N];
    engine.process_block(scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    std::array::from_fn(|i| [l[i], r[i]])
}

#[allow(dead_code)]
pub fn compare_labeled(
    label: std::fmt::Arguments<'_>,
    actual: &[[f32; 2]],
    expected: &[[f64; 2]],
) -> f64 {
    assert_eq!(actual.len(), expected.len());
    let mut peak = 0_f64;
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        for ear in 0..2 {
            let residual = (f64::from(a[ear]) - b[ear]).abs();
            assert!(
                residual < MINUS_110_DB,
                "{label} frame {i} ear {ear}: {} vs {}, residual={residual:e}",
                a[ear],
                b[ear]
            );
            peak = peak.max(residual);
        }
    }
    peak
}

#[allow(dead_code)]
pub fn compare(actual: &[[f32; 2]], expected: &[[f64; 2]]) -> f64 {
    compare_labeled(format_args!("stereo"), actual, expected)
}
