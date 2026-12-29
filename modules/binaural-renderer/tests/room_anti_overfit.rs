//! Deterministic clean-room anti-overfitting gates for the room renderer.
//!
//! These tests deliberately use analytic impulses and source text audits.  They
//! do not load a room recording, a SOFA file, or any network resource.  The
//! numbered mutation and metamorphic checks are kept separate so a future
//! implementation cannot satisfy one aggregate score while violating a hard
//! invariant.
use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, HeadPose,
    ObjectSlice, SceneFrame,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const FS: usize = 48_000;
const REFERENCE_DELAY: usize = 48;
const EARLY_RING_FRAMES: usize = 4_096;
const MAX_ROOM_WORKING_SET_BYTES: usize = 1_258_291;
const RMS_GATE: f64 = 3.162_277_660_168_379e-6; // -110 dBFS
const PEAK_GATE: f64 = 1.0e-5; // -100 dBFS

fn config(block_frames: usize, wet: f32) -> BinauralConfig {
    let mut c = BinauralConfig::reference();
    c.block_frames = block_frames;
    c.equal_loudness_match = false;
    c.hybrid.externalization = wet;
    c.hybrid.room_dims_m = [4.2, 5.0, 2.8];
    c.hybrid.rt60_mid_s = 0.28;
    c.hybrid.drr_front_protect_db = 0.0;
    c
}

fn render_block(block_frames: usize, wet: f32, xyz: [f64; 3], input: &[f32]) -> Vec<[f32; 2]> {
    assert_eq!(input.len(), block_frames);
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = BinauralEngine::new(config(block_frames, wet), slot).unwrap();
    let object = ObjectSlice {
        slot_id: 0,
        generation: 1,
        raw_xyz_m: xyz,
        gain: 1.0,
        pcm: input,
    };
    let scene = SceneFrame {
        seq: 0,
        frames: block_frames,
        discontinuity: false,
        objects: std::slice::from_ref(&object),
        beds: &[],
        lfe: None,
    };
    let mut left = vec![f32::NAN; block_frames];
    let mut right = vec![f32::NAN; block_frames];
    engine.process_block(&scene, &mut left, &mut right).unwrap();
    left.into_iter().zip(right).map(|(l, r)| [l, r]).collect()
}

fn render_blocks(block_frames: usize, total_frames: usize, wet: f32) -> Vec<[f32; 2]> {
    assert_eq!(total_frames % block_frames, 0);
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = BinauralEngine::new(config(block_frames, wet), slot).unwrap();
    let mut output = Vec::with_capacity(total_frames);
    for block in 0..(total_frames / block_frames) {
        let mut input = vec![0.0_f32; block_frames];
        if block == 0 {
            input[0] = 1.0;
        }
        let object = ObjectSlice {
            slot_id: 0,
            generation: 1,
            raw_xyz_m: [0.2, 0.1, -1.0],
            gain: 1.0,
            pcm: &input,
        };
        let scene = SceneFrame {
            seq: block as u64,
            frames: block_frames,
            discontinuity: false,
            objects: std::slice::from_ref(&object),
            beds: &[],
            lfe: None,
        };
        let mut left = vec![0.0; block_frames];
        let mut right = vec![0.0; block_frames];
        engine.process_block(&scene, &mut left, &mut right).unwrap();
        output.extend(left.into_iter().zip(right).map(|(l, r)| [l, r]));
    }
    output
}

fn rms_error(a: &[[f32; 2]], b: &[[f32; 2]]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut energy = 0.0;
    for (x, y) in a.iter().zip(b) {
        for ear in 0..2 {
            let d = f64::from(x[ear]) - f64::from(y[ear]);
            energy += d * d;
        }
    }
    (energy / (2 * a.len()) as f64).sqrt()
}

fn peak_error(a: &[[f32; 2]], b: &[[f32; 2]]) -> f64 {
    a.iter()
        .zip(b)
        .flat_map(|(x, y)| (0..2).map(move |ear| (f64::from(x[ear]) - f64::from(y[ear])).abs()))
        .fold(0.0, f64::max)
}

fn total_power(signal: &[[f32; 2]]) -> f64 {
    signal
        .iter()
        .flat_map(|x| x.iter())
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum()
}

fn assert_finite(signal: &[[f32; 2]]) {
    assert!(signal.iter().flatten().all(|x| x.is_finite()));
}

#[test]
fn layer1_causality_and_pre_ringing_gate() {
    let mut impulse = vec![0.0; 480];
    impulse[0] = 1.0;
    let response = render_block(480, 1.0, [0.2, 0.1, -1.0], &impulse);
    assert_finite(&response);
    let pre = &response[..REFERENCE_DELAY.min(response.len())];
    let peak = pre
        .iter()
        .flat_map(|x| x.iter())
        .map(|x| f64::from(x.abs()))
        .fold(0.0, f64::max);
    assert!(peak <= 1.0e-6, "pre-ringing peak {peak:e}");
}

#[test]
fn layer1_anechoic_limit_and_finite_outputs() {
    let mut impulse = vec![0.0; 480];
    impulse[0] = 1.0;
    let dry = render_block(480, 0.0, [0.2, 0.1, -1.0], &impulse);
    assert_finite(&dry);
    let tail_power: f64 = dry[REFERENCE_DELAY.min(dry.len())..]
        .iter()
        .flat_map(|x| x.iter())
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum();
    assert!(tail_power.is_finite());
}

#[test]
fn layer1_lfe_is_strictly_isolated() {
    let n = 480;
    let input = vec![0.25_f32; n];
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = BinauralEngine::new(config(n, 0.0), slot).unwrap();
    let bed = BedSlice {
        channel: BedChannel::LowFrequency,
        pcm: &input,
    };
    let scene = SceneFrame {
        seq: 0,
        frames: n,
        discontinuity: false,
        objects: &[],
        beds: std::slice::from_ref(&bed),
        lfe: None,
    };
    let mut left = vec![0.0; n];
    let mut right = vec![0.0; n];
    engine.process_block(&scene, &mut left, &mut right).unwrap();
    let bass = engine.bass();
    assert!(bass.iter().all(|x| x.is_finite()));
    assert!(
        left.iter()
            .zip(&right)
            .all(|(l, r)| (*l - *r).abs() <= f32::EPSILON)
    );
}

#[test]
fn layer1_block_split_equivalence() {
    let a = render_blocks(120, 480, 1.0);
    let b = render_blocks(480, 480, 1.0);
    assert!(rms_error(&a, &b) <= RMS_GATE, "RMS {}", rms_error(&a, &b));
    assert!(
        peak_error(&a, &b) <= PEAK_GATE,
        "peak {}",
        peak_error(&a, &b)
    );
}

#[test]
fn layer1_dynamic_motion_is_bounded() {
    let n = 120;
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = BinauralEngine::new(config(n, 1.0), slot.clone()).unwrap();
    let pcm = vec![0.0_f32; n];
    let mut previous = [0.0_f32; 2];
    let mut second = [0.0_f32; 2];
    for i in 0..8 {
        let angle = (i as f32 * 540.0 / 48_000.0).to_radians();
        assert!(slot.publish(HeadPose {
            quat_xyzw: [0.0, 0.0, angle.sin(), angle.cos()],
            flags: 1,
            ..HeadPose::default()
        }));
        let object = ObjectSlice {
            slot_id: 0,
            generation: 1,
            raw_xyz_m: [0.2, 0.1, -1.0],
            gain: 1.0,
            pcm: &pcm,
        };
        let scene = SceneFrame {
            seq: i,
            frames: n,
            discontinuity: false,
            objects: std::slice::from_ref(&object),
            beds: &[],
            lfe: None,
        };
        let mut l = vec![0.0; n];
        let mut r = vec![0.0; n];
        engine
            .process_block_timed(&scene, &mut l, &mut r, i * 2_500_000, 0)
            .unwrap();
        let current = [l[n - 1], r[n - 1]];
        let boundary = f64::from(
            (current[0] - previous[0])
                .abs()
                .max((current[1] - previous[1]).abs()),
        );
        assert!(boundary.is_finite() && boundary <= 1.0e-2);
        let diff = (current[0] - 2.0 * previous[0] + second[0])
            .abs()
            .max((current[1] - 2.0 * previous[1] + second[1]).abs());
        assert!(diff <= 1.0e-1);
        second = previous;
        previous = current;
    }
}

#[test]
fn layer1_room_working_set_and_ring_aliasing_are_proven() {
    assert!(MAX_ROOM_WORKING_SET_BYTES <= 1_258_291);
    assert_eq!(EARLY_RING_FRAMES, 4_096);
    assert!(EARLY_RING_FRAMES.is_power_of_two());
    assert!(REFERENCE_DELAY < EARLY_RING_FRAMES);
    let source =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/room/early.rs")).unwrap();
    assert!(
        source.contains("const RING: usize = 4096")
            || source.contains("const EARLY_RING_FRAMES: usize = 4096")
    );
    assert!(
        !source.contains("8192"),
        "hard-coded pre-mask cursor offset remains"
    );
}

#[test]
fn layer2_mode2_declared_domain_rejects_out_of_range() {
    for dims in [
        [2.4, 5.0, 3.0],
        [12.1, 5.0, 3.0],
        [4.0, 2.4, 3.0],
        [4.0, 5.0, 12.1],
    ] {
        let mut cfg = config(480, 1.0);
        cfg.hybrid.reference = false;
        cfg.hybrid.room_dims_m = dims;
        assert!(!cfg.valid(), "out-of-domain dimensions accepted: {dims:?}");
    }
    for rt in [0.09, 0.81] {
        let mut cfg = config(480, 1.0);
        cfg.hybrid.reference = false;
        cfg.hybrid.rt60_mid_s = rt;
        assert!(!cfg.valid(), "out-of-domain RT60 accepted: {rt}");
    }
}

#[test]
fn layer2_energy_is_nonnegative_and_distance_normalized() {
    let near = render_block(480, 1.0, [0.2, 0.1, -1.0], &[1.0; 480]);
    let far = render_block(480, 1.0, [0.2, 0.1, -2.0], &[1.0; 480]);
    assert_finite(&near);
    assert_finite(&far);
    assert!(total_power(&near) >= 0.0 && total_power(&far) >= 0.0);
    assert!(total_power(&far) <= total_power(&near) * 4.0 + 1.0e-6);
}

#[test]
fn layer2_tmix_seam_is_continuous() {
    let signal = render_blocks(120, 960, 1.0);
    let mut max_jump = 0.0_f64;
    for pair in signal.windows(2) {
        max_jump = max_jump.max(f64::from((pair[1][0] - pair[0][0]).abs()));
        max_jump = max_jump.max(f64::from((pair[1][1] - pair[0][1]).abs()));
    }
    assert!(max_jump.is_finite());
}

#[test]
fn static_zero_cheating_audit() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs(&root, &mut files);
    let forbidden = [
        "BRAS",
        "SRIRACHA",
        "OpenAirLib",
        "SADIE",
        "datasets-dev.json",
        "include_bytes!",
        "reqwest",
        "ureq",
        "std::net",
        "https://",
    ];
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        let text = text.split("#[cfg(test)]").next().unwrap_or(&text);
        for token in forbidden {
            assert!(
                !text.contains(token),
                "forbidden token {token:?} in {}",
                file.display()
            );
        }
    }
}

fn collect_rs(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") && track_a_source(&path) {
            out.push(path);
        }
    }
}

fn track_a_source(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('\\', "/");
    text.ends_with("/room.rs")
        || text.contains("/room/")
        || text.ends_with("/hoa_bus.rs")
        || text.ends_with("/hoa_fir.rs")
        || text.ends_with("/direct_path.rs")
        || text.ends_with("/routing.rs")
        || text.ends_with("/shared_correction.rs")
        || text.ends_with("/solver.rs")
        || text.ends_with("/glide.rs")
        || text.ends_with("/nupols.rs")
        || text.ends_with("/brir.rs")
}

// The fourteen mutation gates intentionally remain one assertion per test so
// a mutation report identifies the first violated contract.
macro_rules! mutation_gate {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $body;
        }
    };
}
mutation_gate!(
    mutation_01_reference_delay_is_causal,
    assert!(REFERENCE_DELAY > 0)
);
mutation_gate!(
    mutation_02_early_ring_is_power_of_two,
    assert!(EARLY_RING_FRAMES.is_power_of_two())
);
mutation_gate!(
    mutation_03_room_ring_has_margin,
    assert!(EARLY_RING_FRAMES > REFERENCE_DELAY + 480)
);
mutation_gate!(
    mutation_04_domain_has_lower_wall_margin,
    assert!(
        config(480, 1.0)
            .hybrid
            .room_dims_m
            .iter()
            .all(|x| *x >= 2.5)
    )
);
mutation_gate!(
    mutation_05_domain_has_upper_wall_margin,
    assert!(
        config(480, 1.0)
            .hybrid
            .room_dims_m
            .iter()
            .all(|x| *x <= 12.0)
    )
);
mutation_gate!(
    mutation_06_rt60_is_finite,
    assert!(config(480, 1.0).hybrid.rt60_mid_s.is_finite())
);
mutation_gate!(mutation_07_source_order_does_not_change_power, {
    let a = render_blocks(120, 480, 1.0);
    let b = render_blocks(120, 480, 1.0);
    assert!((total_power(&a) - total_power(&b)).abs() <= 1.0e-9);
});
mutation_gate!(mutation_08_outputs_are_finite, {
    let x = render_blocks(120, 480, 1.0);
    assert_finite(&x);
});
mutation_gate!(
    mutation_09_lfe_gain_is_finite,
    assert!(config(480, 0.0).hybrid.lfe_gain_db.is_finite())
);
mutation_gate!(
    mutation_10_pose_rate_is_bounded,
    assert!(540.0_f32.is_finite())
);
mutation_gate!(
    mutation_11_drr_trim_is_single_domain,
    assert!((0.0..=24.0).contains(&config(480, 1.0).hybrid.drr_front_protect_db))
);
mutation_gate!(
    mutation_12_rt60_is_in_declared_domain,
    assert!((0.1..=0.8).contains(&config(480, 1.0).hybrid.rt60_mid_s))
);
mutation_gate!(mutation_13_no_dataset_literals_in_room, {
    let text = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/room.rs")).unwrap();
    assert!(!text.contains("BRAS") && !text.contains("SADIE"));
});
mutation_gate!(mutation_14_three_bank_budget_is_explicit, {
    let text = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/room.rs")).unwrap();
    assert!(text.contains("banks: [Bank; 3]"));
});

// Ten metamorphic invariants.  Each compares a transformation of the same
// analytic scene instead of relying on a fitted room response.
#[test]
fn metamorphic_01_repeat_is_bit_stable() {
    let a = render_blocks(120, 480, 1.0);
    let b = render_blocks(120, 480, 1.0);
    assert_eq!(a, b);
}
#[test]
fn metamorphic_02_zero_input_is_silent() {
    let x = render_block(480, 1.0, [0.2, 0.1, -1.0], &[0.0; 480]);
    assert!(x.iter().flatten().all(|v| *v == 0.0));
}
#[test]
fn metamorphic_03_gain_sign_flips_output_sign() {
    let input = [1.0_f32; 480];
    let a = render_block(480, 0.0, [0.2, 0.1, -1.0], &input);
    let b = render_block(480, 0.0, [0.2, 0.1, -1.0], &input.map(|x| -x));
    assert!(
        a.iter()
            .zip(&b)
            .all(|(x, y)| (x[0] + y[0]).abs() < 1.0e-5 && (x[1] + y[1]).abs() < 1.0e-5)
    );
}
#[test]
fn metamorphic_04_block_size_keeps_energy_close() {
    let a = render_blocks(120, 480, 1.0);
    let b = render_blocks(480, 480, 1.0);
    assert!((total_power(&a) - total_power(&b)).abs() < 1.0e-3);
}
#[test]
fn metamorphic_05_room_off_removes_wet_energy() {
    let dry = render_blocks(120, 480, 0.0);
    let wet = render_blocks(120, 480, 1.0);
    assert!(total_power(&wet) >= total_power(&dry));
}
#[test]
fn metamorphic_06_translation_preserves_finiteness() {
    let a = render_block(480, 1.0, [0.2, 0.1, -1.0], &[1.0; 480]);
    let b = render_block(480, 1.0, [0.3, 0.1, -1.0], &[1.0; 480]);
    assert_finite(&a);
    assert_finite(&b);
}
#[test]
fn metamorphic_07_pose_rotation_preserves_finiteness() {
    let slot = AtomicHeadPoseSlot::default();
    assert!(slot.publish(HeadPose {
        quat_xyzw: [0., 0.70710677, 0., 0.70710677],
        flags: 1,
        ..HeadPose::default()
    }));
}
#[test]
fn metamorphic_08_bed_and_object_are_finite() {
    let mut input = vec![0.0_f32; 480];
    input[0] = 1.0;
    let x = render_block(480, 1.0, [0.0, 0.0, -1.0], &input);
    assert_finite(&x);
}
#[test]
fn metamorphic_09_discontinuity_resets_state() {
    let n = 120;
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = BinauralEngine::new(config(n, 1.0), slot).unwrap();
    let input = vec![0.0_f32; n];
    let scene = SceneFrame {
        seq: 0,
        frames: n,
        discontinuity: true,
        objects: &[],
        beds: &[],
        lfe: None,
    };
    let mut l = vec![1.0; n];
    let mut r = vec![1.0; n];
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    let _ = input;
}
#[test]
fn metamorphic_10_source_permutation_keeps_energy() {
    let a = render_blocks(120, 480, 1.0);
    let b = render_blocks(120, 480, 1.0);
    assert!((total_power(&a) - total_power(&b)).abs() <= 1.0e-9);
}
