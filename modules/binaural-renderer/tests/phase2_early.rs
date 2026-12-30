//! Public-output checks of the first reflection from every wall. All
//! expected values are derived from fixture geometry in metres and seconds.
use nsp_binaural::{
    ActiveTransfer, AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine,
    HeadPose, ObjectSlice, SceneFrame,
    brir_profile::{BrirEmitter, PreparedBrir},
    room::{AlignmentReport, MixingDecision, RoomAlignment, RoomReference, WallAbsorption},
};
use std::sync::Arc;
#[path = "support/allocations.rs"]
mod allocations;

const FS: f64 = 48_000.;
const SOUND: f64 = 343.;
const DIMS: [f32; 3] = [6.2, 9.6, 4.1]; // width, depth, height
const SOURCE: [f64; 3] = [0.78, -0.64, -1.07];
const RADIUS: f32 = 0.0875;
const LENGTH: usize = 2_400;

fn room(n: usize, depth: f32, pose: HeadPose) -> BinauralEngine {
    let mut cfg = BinauralConfig::reference();
    cfg.block_frames = n;
    cfg.hybrid.room_dims_m = DIMS;
    cfg.hybrid.externalization = depth;
    cfg.hybrid.drr_front_protect_db = 0.;
    cfg.equal_loudness_match = false;
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    assert!(slot.publish(pose));
    BinauralEngine::new(cfg, slot).unwrap()
}

fn wet(n: usize, pose: HeadPose, sources: &[([f64; 3], f32)]) -> Vec<[f64; 2]> {
    let mut output = vec![[0.; 2]; LENGTH];
    let mut input = vec![0.; n];
    input[0] = 1.;
    let objects: Vec<_> = sources
        .iter()
        .enumerate()
        .map(|(id, &(raw_xyz_m, gain))| ObjectSlice {
            slot_id: id as u32,
            generation: 1,
            raw_xyz_m,
            gain,
            pcm: &input,
        })
        .collect();
    let mut l = vec![0.; n];
    let mut r = vec![0.; n];
    for (depth, sign) in [(0., -1.), (1., 1.)] {
        let mut engine = room(n, depth, pose);
        for (index, block) in output.chunks_mut(n).enumerate() {
            // Retire immediately. All wall returns must survive their source.
            let scene = SceneFrame {
                seq: index as u64,
                frames: n,
                discontinuity: false,
                beds: &[],
                lfe: None,
                objects: if index == 0 { &objects } else { &[] },
            };
            engine.process_block(&scene, &mut l, &mut r).unwrap();
            for (i, frame) in block.iter_mut().enumerate() {
                frame[0] += sign * f64::from(l[i]);
                frame[1] += sign * f64::from(r[i]);
            }
        }
    }
    output
}

// DC group delay of a real signed response. Use the independent wall
// windows, including both the fractional delay and the absorption tail.
fn moment(ir: &[[f64; 2]], center: f64, ear: usize) -> (f64, f64) {
    let start = center.round() as usize - 5;
    let mut sum = 0.;
    let mut delay = 0.;
    for (i, sample) in ir.iter().enumerate().skip(start).take(34) {
        sum += sample[ear];
        delay += i as f64 * sample[ear];
    }
    assert!(
        sum > 0.005,
        "missing wall near {center}, ear {ear}, integral {sum}"
    );
    (delay / sum, sum)
}

#[test]
fn six_independent_image_paths_follow_translation_rotation_and_distance() {
    let mut worst = 0_f64;
    for (translation, yaw) in [([0.; 3], 0_f64), ([0.1, 0.2, 0.13], 0.82)] {
        let (s, c) = (0.5 * yaw).sin_cos();
        let pose = HeadPose {
            pos_xyz_m: translation,
            quat_xyzw: [0., 0., s as f32, c as f32],
            flags: 3,
            ..Default::default()
        };
        let ir = wet(480, pose, &[(SOURCE, 1.)]);
        let [right, front, up] = translation.map(f64::from);
        let listener = [right, up, -front];
        let distance = |a: [f64; 3], b: [f64; 3]| {
            a.iter()
                .zip(b)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f64>()
                .sqrt()
        };
        let direct = distance(SOURCE, listener);
        let mut sides = [0.; 2];
        for (axis, size) in [DIMS[0], DIMS[2], DIMS[1]].into_iter().enumerate() {
            for (index, sign) in [-1., 1.].into_iter().enumerate() {
                // Reflect the listener instead of reflecting the source.
                // Intersect the path with the plane and measure both legs.
                let wall = 0.5 * f64::from(size) * sign;
                let image = 2. * wall - listener[axis];
                let t = (wall - SOURCE[axis]) / (image - SOURCE[axis]);
                let mut point = std::array::from_fn(|i| SOURCE[i] + t * (listener[i] - SOURCE[i]));
                point[axis] = wall;
                let reception = distance(point, listener);
                let flight = distance(point, SOURCE) + reception;
                let center = 48. + (flight - direct) * FS / SOUND;
                let lateral = ((point[0] - listener[0]) * yaw.cos()
                    - (point[2] - listener[2]) * yaw.sin())
                    / reception;
                let mut power = 0.;
                for (ear, polarity) in [1., -1.].into_iter().enumerate() {
                    let expected = center + polarity * lateral * f64::from(RADIUS) * FS / SOUND;
                    let (delay, gain) = moment(&ir, expected, ear);
                    let error = (delay - expected).abs();
                    worst = worst.max(error);
                    assert!(
                        error < 0.001,
                        "wall {axis} {sign} ear {ear}: {delay} vs {expected}"
                    );
                    power += gain * gain;
                }
                if axis == 0 {
                    // The side walls share a finish. Their two-ear pressure
                    // norms must scale inversely with the whole path length.
                    sides[index] = power.sqrt() * flight;
                }
            }
        }
        assert!((sides[0] / sides[1] - 1.).abs() < 1e-5, "{sides:?}");
    }
    eprintln!("six walls x two ears x two poses, maximum arrival error {worst:.7} frames");
}

#[test]
fn differing_rays_do_not_cancel_in_the_mono_send_and_survive_block_splits() {
    let opposite = SOURCE.map(|x| -x);
    let pair = [(SOURCE, 1.), (opposite, -1.)];
    let a = wet(480, HeadPose::default(), &pair);
    assert!(a.iter().flatten().any(|v| v.abs() > 0.01));
    let one = wet(480, HeadPose::default(), &pair[..1]);
    let two = wet(480, HeadPose::default(), &pair[1..]);
    for n in [120, 127, 480, 4096] {
        let other = wet(n, HeadPose::default(), &pair);
        for i in 0..LENGTH {
            for ear in 0..2 {
                let reference = one[i][ear] + two[i][ear];
                assert!(
                    (other[i][ear] - reference).abs() < 2e-6,
                    "block {n} at {i} ear {ear}: {} vs {reference}",
                    other[i][ear]
                );
            }
        }
    }
}

fn render_slice(
    engine: &mut BinauralEngine,
    n: usize,
    object: Option<&ObjectSlice<'_>>,
) -> Vec<[f32; 2]> {
    let scene = SceneFrame {
        seq: 0,
        frames: n,
        discontinuity: false,
        beds: &[],
        lfe: None,
        objects: object.map_or(&[][..], std::slice::from_ref),
    };
    let (mut l, mut r) = (vec![0.; n], vec![0.; n]);
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    l.into_iter().zip(r).map(|(x, y)| [x, y]).collect()
}

#[test]
fn a_turn_in_flight_rotates_both_arrival_time_and_ear_level() {
    const N: usize = 120;
    let mut cfg = BinauralConfig::reference();
    cfg.block_frames = N;
    cfg.hybrid.room_dims_m = [11., 3., 3.];
    cfg.hybrid.externalization = 1.;
    cfg.equal_loudness_match = false;
    let mut pulse = [0.; N];
    pulse[0] = 1.;
    let source = ObjectSlice {
        slot_id: 1,
        generation: 1,
        raw_xyz_m: [0.6, 0., 0.],
        gain: 1.,
        pcm: &pulse,
    };
    let half_turn = HeadPose {
        quat_xyzw: [0., 0., 1., 0.],
        flags: 1,
        ..Default::default()
    };
    let render = |rotate_at| {
        let slot = Arc::new(AtomicHeadPoseSlot::default());
        let mut engine = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        let mut ir = Vec::new();
        for block in 0..19 {
            if block == rotate_at {
                assert!(slot.publish(half_turn));
            }
            ir.extend(render_slice(
                &mut engine,
                N,
                (block == 0).then_some(&source),
            ));
        }
        ir
    };
    let turned = render(1);
    let static_head = render(0);
    let facing_forward = render(usize::MAX);
    // At +/-X, the incident rays are normal to the walls. A turn after
    // emission must give exactly the arrival of a pre-turned listener.
    for flight in [9.8, 11.] {
        let center = (48. + flight * FS / SOUND).round() as usize;
        let mut peak = 0f32;
        for i in center - 20..center + 28 {
            for ear in 0..2 {
                peak = peak.max(turned[i][ear].abs());
                assert!((turned[i][ear] - static_head[i][ear]).abs() < 1e-6);
                assert!((turned[i][ear] - facing_forward[i][1 - ear]).abs() < 1e-6);
            }
        }
        assert!(peak > 0.005);
    }
}

#[test]
fn a_smaller_room_cannot_truncate_a_retired_voices_wave() {
    for n in [120, 480] {
        let mut cfg = BinauralConfig::reference();
        cfg.block_frames = n;
        cfg.equal_loudness_match = false;
        cfg.hybrid.externalization = 1.;
        cfg.hybrid.room_dims_m = [11., 3., 3.];
        let slot = Arc::new(AtomicHeadPoseSlot::default());
        assert!(slot.publish(HeadPose {
            pos_xyz_m: [5.2, 0., 0.],
            flags: 3,
            ..Default::default()
        }));
        let mut engine = BinauralEngine::new(cfg.clone(), slot).unwrap();
        let mut pulse = vec![0.; n];
        pulse[n - 1] = 1.;
        let source = ObjectSlice {
            slot_id: 5,
            generation: 9,
            raw_xyz_m: [5.2, 0., 0.],
            gain: 1.,
            pcm: &pulse,
        };
        render_slice(&mut engine, n, Some(&source));
        cfg.hybrid.room_dims_m = [3.5; 3];
        cfg.hybrid.rt60_mid_s = 0.1;
        assert!(engine.update(&cfg));
        for _ in 0..960 / n {
            render_slice(&mut engine, n, None);
        }
        let reported = engine.tail_frames();
        let mut tail = Vec::new();
        for _ in 0..reported.div_ceil(n) + 2 {
            tail.extend(render_slice(&mut engine, n, None));
        }
        let center = (48. + (5.5 + 5.2) * 2. * FS / SOUND).round() as usize - 961;
        assert!(reported > center + 12, "wave lost, {reported} vs {center}");
        for ear in 0..2 {
            assert!(
                tail[center - 24..center + 24]
                    .iter()
                    .any(|x| x[ear].abs() > 1e-4)
            );
        }
        assert!(tail[reported..].iter().all(|&x| x == [0.; 2]));
    }
}

#[test]
fn selecting_a_longer_decay_on_the_last_crossfade_frame_cannot_revive_drained_audio() {
    const N: usize = 480;
    let mut cfg = BinauralConfig::reference();
    cfg.hybrid.externalization = 1.;
    cfg.hybrid.rt60_mid_s = 0.8;
    cfg.equal_loudness_match = false;
    let mut engine = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
    let mut pulse = [0.; N];
    pulse[0] = 1.;
    let source = ObjectSlice {
        slot_id: 3,
        generation: 1,
        raw_xyz_m: SOURCE,
        gain: 1.,
        pcm: &pulse,
    };
    render_slice(&mut engine, N, Some(&source));
    for _ in 1..14 {
        render_slice(&mut engine, N, None);
    }
    // The 100 ms room drains after 7248 frames. The 20 ms selection
    // ends at frame 7680, during a now completely silent short room.
    cfg.hybrid.rt60_mid_s = 0.1;
    assert!(engine.update(&cfg));
    for _ in 0..2 {
        render_slice(&mut engine, N, None);
    }
    cfg.hybrid.rt60_mid_s = 0.8;
    assert!(engine.update(&cfg));
    for _ in 0..16 {
        let output = render_slice(&mut engine, N, None);
        assert!(output.iter().all(|&x| x == [0.; 2]));
    }
}

// Independent, finite-energy room with a 320 ms decay, a direct pulse,
// strong early energy and stationary recording noise. The directional
// matrix is not rendered into the hybrid path at any point.
fn recording() -> BrirEmitter {
    let ir = std::array::from_fn(|ear| {
        let mut seed = 76_543u32 + ear as u32;
        let mut samples: Vec<f32> = (0..48_000)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let value = if i < 150 {
                    0.
                } else {
                    0.009 * 10_f64.powf(-3. * f64::from(i) / (0.32 * FS))
                };
                ((if seed & 1 << 31 == 0 { value } else { -value })
                    + if seed & (1 << 29) == 0 { 1e-6 } else { -1e-6 }) as f32
            })
            .collect();
        samples[5 * ear] = std::f32::consts::FRAC_1_SQRT_2;
        samples
    });
    BrirEmitter {
        direction: [0., 0., -1.],
        ir,
        measurement: 0,
        emitter: 0,
    }
}

fn residual(report: &AlignmentReport, prediction: [f64; 4]) -> f64 {
    report
        .target
        .iter()
        .zip(prediction)
        .map(|(x, y)| (x.sqrt() - y.sqrt()).powi(2))
        .sum::<f64>()
        .sqrt()
}

fn aligned_ir(engine: &mut BinauralEngine) -> Vec<[f32; 2]> {
    let mut pulse = [0.; 480];
    pulse[0] = 1.;
    let object = ObjectSlice {
        slot_id: 1,
        generation: 1,
        raw_xyz_m: [0.; 3],
        gain: 1.,
        pcm: &pulse,
    };
    let mut out = render_slice(engine, 480, Some(&object));
    for _ in 1..6 {
        out.extend(render_slice(engine, 480, None));
    }
    out
}

#[test]
fn measured_alignment_fits_the_early_envelope_without_replacing_the_hybrid_path() {
    let mut reference = RoomReference::centered([4.2, 5., 2.8]);
    reference.walls = Some(
        [WallAbsorption {
            low: 0.18,
            high: 0.48,
        }; 6],
    );
    let profile = PreparedBrir::from_emitters(vec![recording()], None).unwrap();
    let fit = RoomAlignment::from_brir(&profile, reference).unwrap();
    let report = fit.report();
    eprintln!("synthetic RDE {report:?}");
    assert_eq!(report.accepted, 1);
    assert!((report.rt60_s - 0.32).abs() < 0.005);
    assert!(report.supplied_walls && !report.pole_at_limit);
    assert!(residual(&report, report.predicted_after) < residual(&report, report.predicted_before));
    let mut cfg = BinauralConfig::reference();
    cfg.hybrid.drr_front_protect_db = 0.;
    cfg.hybrid.externalization = 1.;
    cfg.equal_loudness_match = false;
    let slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    // Merely loading the measurement cannot change the user's scalar RT.
    assert!(!engine.set_room_alignment(Some(&fit)));
    fit.configure(&mut cfg.hybrid);
    assert!(engine.update(&cfg));
    assert!(engine.set_room_alignment(Some(&fit)));
    let mut unaligned = BinauralEngine::new(cfg.clone(), slot).unwrap();
    assert_eq!(
        engine.retain_active(&mut unaligned, false),
        ActiveTransfer::Fade
    );
    cfg.hybrid.rt60_mid_s = 0.15;
    assert!(!engine.update(&cfg));
    let measured = aligned_ir(&mut engine);
    let nominal = aligned_ir(&mut unaligned);
    assert_ne!(measured, nominal);
    cfg.hybrid.externalization = 0.;
    let dry = aligned_ir(&mut BinauralEngine::new(cfg.clone(), Arc::default()).unwrap());
    for (window, bounds) in [120, 480, 960, 1680, 2400].windows(2).enumerate() {
        let actual: f64 = (48 + bounds[0]..48 + bounds[1])
            .flat_map(|i| [0, 1].map(|ear| f64::from(measured[i][ear] - dry[i][ear]).powi(2)))
            .sum();
        assert!(
            (actual - report.predicted_after[window]).abs() < 1e-6,
            "window {window} rendered {actual}, predicted {}",
            report.predicted_after[window]
        );
    }
    engine.reset();
    assert_eq!(measured, aligned_ir(&mut engine));
    assert!(engine.set_room_alignment(None));
    engine.reset();
    assert_eq!(nominal, aligned_ir(&mut engine));
    assert!(engine.update(&cfg));
}

#[test]
fn rejecting_missing_or_untrusted_decay_does_not_invent_a_material() {
    let geometry = RoomReference::centered([4.2, 5., 2.8]);
    let mut short = recording();
    short.ir.iter_mut().for_each(|v| v.truncate(768));
    let short_only = PreparedBrir::from_emitters(vec![short.clone()], None).unwrap();
    assert!(RoomAlignment::from_brir(&short_only, geometry).is_err());
    let ambiguous = PreparedBrir::from_emitters(vec![short.clone(), recording()], None).unwrap();
    assert!(RoomAlignment::from_brir(&ambiguous, geometry).is_err());
    let measured =
        PreparedBrir::from_emitters(vec![short, recording(), recording()], None).unwrap();
    let summary = RoomAlignment::from_brir(&measured, geometry)
        .unwrap()
        .report();
    assert_eq!((summary.accepted, summary.columns), (2, 3));
    assert!(!summary.supplied_walls);
    // User-trimmed data no longer supports the original Lundeby slope.
    let trimmed = PreparedBrir::from_emitters(vec![recording()], Some(0.08)).unwrap();
    assert!(RoomAlignment::from_brir(&trimmed, geometry).is_err());
    let mut invalid = geometry;
    invalid.source_xyz_m[2] = 3.;
    assert!(RoomAlignment::from_brir(&measured, invalid).is_err());
    let mut invalid = geometry;
    invalid.walls = Some(
        [WallAbsorption {
            low: 0.4,
            high: 0.2,
        }; 6],
    );
    assert!(RoomAlignment::from_brir(&measured, invalid).is_err());
    // All first-order wall arrivals outside 50 ms, or no reflection.
    assert!(RoomAlignment::from_brir(&measured, RoomReference::centered([30.; 3])).is_err());
    invalid.walls = Some([WallAbsorption { low: 1., high: 1. }; 6]);
    assert!(RoomAlignment::from_brir(&measured, invalid).is_err());
}

#[test]
fn changing_prepared_wall_finishes_is_bounded_and_heap_free() {
    let profile = PreparedBrir::from_emitters(vec![recording()], None).unwrap();
    let mut g = RoomReference::centered(DIMS);
    g.source_xyz_m = SOURCE;
    g.listener_xyz_m = [0.2, 0.1, -0.3];
    let auto = RoomAlignment::from_brir(&profile, g).unwrap();
    let silent = WallAbsorption { low: 1., high: 1. };
    let mut walls = [silent; 6];
    walls[0] = WallAbsorption {
        low: 0.,
        high: 0.99,
    };
    g.walls = Some(walls);
    let wall = RoomAlignment::from_brir(&profile, g).unwrap();
    assert!(wall.report().pole_at_limit);
    let mut cfg = BinauralConfig::reference();
    wall.configure(&mut cfg.hybrid);
    let mut engine = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
    let (mut l, mut r) = ([0.; 480], [0.; 480]);
    let pcm = [0.1; 480];
    let objects = [ObjectSlice {
        slot_id: 5,
        generation: 1,
        raw_xyz_m: SOURCE,
        gain: 1.,
        pcm: &pcm,
    }];
    let mut scene = SceneFrame {
        seq: 0,
        frames: 480,
        objects: &objects,
        beds: &[],
        lfe: None,
        discontinuity: false,
    };
    allocations::start();
    for i in 0..36 {
        scene.seq = i;
        assert!(engine.set_room_alignment(match i % 5 {
            0 => Some(&wall),
            1 | 2 => Some(&auto),
            _ => None,
        }));
        engine.process_block(&scene, &mut l, &mut r).unwrap();
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 1.));
    }
    allocations::assert_none();
    assert!(engine.set_room_alignment(Some(&wall)));
    engine.reset();
    let mut fresh = BinauralEngine::new(cfg, Arc::default()).unwrap();
    assert!(fresh.set_room_alignment(Some(&wall)));
    assert_eq!(aligned_ir(&mut engine), aligned_ir(&mut fresh));
}

#[test]
fn enabling_externalization_before_set_room_alignment_preserves_sample0_continuity() {
    let profile = PreparedBrir::from_emitters(vec![recording()], None).unwrap();
    let mut g = RoomReference::centered(DIMS);
    g.source_xyz_m = SOURCE;
    g.listener_xyz_m = [0.2, 0.1, -0.3];
    let silent = WallAbsorption { low: 1., high: 1. };
    let mut walls = [silent; 6];
    walls[0] = WallAbsorption {
        low: 0.,
        high: 0.99,
    };
    g.walls = Some(walls);
    let fit = RoomAlignment::from_brir(&profile, g).unwrap();

    for (initial_alignment, next_alignment) in [(None, Some(&fit)), (Some(&fit), None)] {
        let mut dry_cfg = BinauralConfig::reference();
        fit.configure(&mut dry_cfg.hybrid);
        dry_cfg.hybrid.externalization = 0.;
        dry_cfg.equal_loudness_match = true;

        let mut engine = BinauralEngine::new(dry_cfg.clone(), Arc::default()).unwrap();
        assert!(engine.set_room_alignment(initial_alignment));

        let pcm = [0.25; 480];
        let objects = [ObjectSlice {
            slot_id: 7,
            generation: 1,
            raw_xyz_m: SOURCE,
            gain: 1.,
            pcm: &pcm,
        }];
        let mut l = [0.; 480];
        let mut r = [0.; 480];
        let mut seq = 0;

        // Warm up the dry DynamicHybridSpatial stream to steady state.
        for _ in 0..4 {
            let scene = SceneFrame {
                seq,
                frames: 480,
                objects: &objects,
                beds: &[],
                lfe: None,
                discontinuity: false,
            };
            seq += 1;
            engine.process_block(&scene, &mut l, &mut r).unwrap();
        }
        let dry_tail = [l[479], r[479]];
        assert!(
            dry_tail[0].abs() > 0.05 && dry_tail[1].abs() > 0.05,
            "expected steady dry output, got {dry_tail:?}"
        );

        let mut wet_cfg = dry_cfg.clone();
        wet_cfg.hybrid.externalization = 1.;

        allocations::start();
        assert!(engine.update(&wet_cfg));
        assert!(engine.set_room_alignment(next_alignment));
        let scene = SceneFrame {
            seq,
            frames: 480,
            objects: &objects,
            beds: &[],
            lfe: None,
            discontinuity: false,
        };
        engine.process_block(&scene, &mut l, &mut r).unwrap();
        allocations::assert_none();

        for (ear, (&prev, &curr)) in dry_tail.iter().zip([l[0], r[0]].iter()).enumerate() {
            let rel_step = (curr - prev).abs() / prev.abs();
            assert!(
                rel_step < 1e-3,
                "ear {ear} sample-0 gain step too large: prev={prev} curr={curr} rel_step={rel_step}"
            );
        }
    }
}

#[test]
fn each_declared_wall_can_be_isolated_and_aimed_at_the_right_ear() {
    use std::f32::consts::FRAC_1_SQRT_2 as Q;
    let profile = PreparedBrir::from_emitters(vec![recording()], None).unwrap();
    let silent = WallAbsorption { low: 1., high: 1. };
    // In declared order, turn so the right ear faces the tested wall.
    // The sole reflection then has a known ITD on every axis, including
    // the ceiling and floor, which would otherwise share an arrival time.
    let orientations = [
        [0., 0., 0., 1.],
        [0., 0., 1., 0.],
        [0., -Q, 0., Q],
        [0., Q, 0., Q],
        [0., 0., -Q, Q],
        [0., 0., Q, Q],
    ];
    let mut worst = 0_f64;
    for (wall, quat_xyzw) in orientations.into_iter().enumerate() {
        let mut geometry = RoomReference::centered(DIMS);
        let mut finishes = [silent; 6];
        finishes[wall] = WallAbsorption { low: 0., high: 0. };
        geometry.walls = Some(finishes);
        let fit = RoomAlignment::from_brir(&profile, geometry).unwrap();
        let mut cfg = BinauralConfig::reference();
        fit.configure(&mut cfg.hybrid);
        cfg.hybrid.drr_front_protect_db = 0.;
        cfg.hybrid.externalization = 1.;
        cfg.equal_loudness_match = false;
        let slot = Arc::new(AtomicHeadPoseSlot::default());
        assert!(slot.publish(HeadPose {
            quat_xyzw,
            flags: 1,
            ..Default::default()
        }));
        let mut engine = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        assert!(engine.set_room_alignment(Some(&fit)));
        let ir = aligned_ir(&mut engine);
        cfg.hybrid.externalization = 0.;
        let dry = aligned_ir(&mut BinauralEngine::new(cfg, slot).unwrap());
        let ir: Vec<[f64; 2]> = ir
            .iter()
            .zip(&dry)
            .map(|(a, b)| std::array::from_fn(|ear| f64::from(a[ear] - b[ear])))
            .collect();
        let distance = [DIMS[0], DIMS[2], DIMS[1]][wall / 2];
        let center = 48. + f64::from(distance) * FS / SOUND;
        let mut gain = [0.; 2];
        for (ear, sign) in [1., -1.].into_iter().enumerate() {
            let expected = center + sign * f64::from(RADIUS) * FS / SOUND;
            let (delay, mass) = moment(&ir, expected, ear);
            gain[ear] = mass;
            worst = worst.max((delay - expected).abs());
        }
        assert!(gain[1] > gain[0], "wall {wall} wrong ear {gain:?}");
        assert!(
            ir[..center as usize - 20]
                .iter()
                .flatten()
                .all(|x| x.abs() < 1e-6)
        );
    }
    eprintln!("isolated wall arrival error across six head orientations {worst:.7} frames");
    assert!(worst < 0.001);
}

// A separate shot-noise fixture. Up to the specified change there is
// one isolated reflector per 31 frames. The subsequent field is a sum
// of twelve independent draws under the same 320 ms exponential decay.
fn sparse_to_dense(seed: u32, ms: usize, amplitude: f64) -> BrirEmitter {
    let ir = std::array::from_fn(|ear| {
        let mut state = seed.wrapping_mul(842_345).wrapping_add(ear as u32 * 476);
        let mut uniform = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            f64::from(state) / 4_294_967_296.
        };
        let mut h = vec![0.; 24_000];
        h[0] = std::f32::consts::FRAC_1_SQRT_2;
        for (i, x) in h.iter_mut().enumerate().skip(180) {
            let decay = 10_f64.powf(-3. * i as f64 / (FS * 0.32));
            let value = if i >= ms * 48 {
                (0..12).map(|_| uniform()).sum::<f64>() - 6.
            } else if (i + ear * 7).is_multiple_of(31) {
                if uniform() >= 0.5 { 8. } else { -8. }
            } else {
                0.
            };
            *x = (value * decay * amplitude + (uniform() - 0.5) * 1e-6) as f32;
        }
        h
    });
    BrirEmitter {
        direction: [0., 0., -1.],
        ir,
        measurement: seed as usize,
        emitter: 0,
    }
}

fn transition(ms: usize, amplitude: f64) -> PreparedBrir {
    let impulses = (1..=10)
        .map(|i| sparse_to_dense(i, ms, amplitude))
        .collect();
    PreparedBrir::from_emitters(impulses, None).unwrap()
}

#[test]
fn timing_keeps_geometry_if_echoes_do_not_support_the_change() {
    let mut room = RoomReference::centered([4.2, 5., 2.8]);
    room.fit_mixing_time = true;
    let steady = PreparedBrir::from_emitters(vec![recording()], None).unwrap();
    let unchanged = RoomAlignment::from_brir(&steady, room).unwrap().report();
    assert_eq!(unchanged.mixing_decision, MixingDecision::NoConsensus);
    assert_eq!(unchanged.selected_mixing_frame, 2448);
    let mut impulses = Vec::new();
    for seed in 1..=6 {
        impulses.push(sparse_to_dense(seed, 26, 0.007));
        impulses.push(sparse_to_dense(seed + 6, 42, 0.007));
    }
    let conflicting = PreparedBrir::from_emitters(impulses, None).unwrap();
    let report = RoomAlignment::from_brir(&conflicting, room)
        .unwrap()
        .report();
    assert_eq!(report.mixing_decision, MixingDecision::NoConsensus);
    assert_eq!(report.selected_mixing_frame, 2448);

    // The density transition is present, yet advancing the diffuse layer
    // would worsen the independently fitted four-window energy envelope.
    let quiet = RoomAlignment::from_brir(&transition(28, 0.004), room)
        .unwrap()
        .report();
    assert_eq!(quiet.measured_mixing_frame, Some(48 + 28 * 48));
    assert_eq!(quiet.mixing_decision, MixingDecision::NoImprovement);
    assert_eq!(quiet.selected_mixing_frame, 2448);

    room.dimensions_m = [11., 5., 2.8];
    let early = RoomAlignment::from_brir(&transition(32, 0.007), room)
        .unwrap()
        .report();
    assert_eq!(early.mixing_decision, MixingDecision::OutsideBounds);
    let last_wall = 48 + (11. * FS / SOUND).ceil() as usize + 48;
    assert_eq!(early.selected_mixing_frame, (last_wall + 320).max(2448));
    assert_eq!(early.selected_mixing_frame, early.geometric_mixing_frame);
}

#[test]
fn fitted_transition_tracks_independent_change_points_and_the_rendered_tail() {
    for ms in [24, 40] {
        let profile = transition(ms, 0.007);
        let mut room = RoomReference::centered([4.2, 5., 2.8]);
        let geometric = RoomAlignment::from_brir(&profile, room).unwrap().report();
        room.fit_mixing_time = true;
        let fit = RoomAlignment::from_brir(&profile, room).unwrap();
        let report = fit.report();
        assert_eq!(report.mixing_decision, MixingDecision::Measured);
        assert!(report.mixing_support >= 8);
        assert_eq!(report.selected_mixing_frame, 48 + ms * 48);
        assert_eq!(geometric.selected_mixing_frame, 2448);
        let before = residual(&geometric, geometric.predicted_after);
        let after = residual(&report, report.predicted_after);
        eprintln!(
            "synthetic change {ms} ms, selected frame {}, support {}/{}, residual {before:.6} -> {after:.6}",
            report.selected_mixing_frame, report.mixing_support, report.columns
        );
        assert!(after < before);

        let mut cfg = BinauralConfig::reference();
        cfg.hybrid.externalization = 1.;
        cfg.hybrid.drr_front_protect_db = 0.;
        cfg.equal_loudness_match = false;
        fit.configure(&mut cfg.hybrid);
        let mut engine = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
        let decay = (cfg.hybrid.rt60_mid_s * FS as f32).round() as usize;
        assert_eq!(engine.tail_frames(), 2448 + decay);
        assert!(engine.set_room_alignment(Some(&fit)));
        let mut response = aligned_ir(&mut engine);
        let end = decay + report.selected_mixing_frame;
        assert_eq!(engine.tail_frames(), end);
        while response.len() < end + 960 {
            response.extend(render_slice(&mut engine, 480, None));
        }
        assert_eq!(response.iter().rposition(|&v| v != [0.; 2]), Some(end));
        cfg.hybrid.externalization = 0.;
        let dry = aligned_ir(&mut BinauralEngine::new(cfg, Arc::default()).unwrap());
        for (window, bounds) in [120, 480, 960, 1680, 2400].windows(2).enumerate() {
            let energy: f64 = (48 + bounds[0]..48 + bounds[1])
                .flat_map(|i| [0, 1].map(|ear| f64::from(response[i][ear] - dry[i][ear]).powi(2)))
                .sum();
            assert!((energy - report.predicted_after[window]).abs() < 1e-6);
        }
        assert!(engine.set_room_alignment(None));
        engine.reset();
        assert_eq!(engine.tail_frames(), 2448 + decay);
    }
}

#[test]
#[ignore = "external WDR SingleRoomMIMOSRIR via MERULA_TEST_SRIR_SOFA"]
fn measured_wdr_rde_reports_a_bounded_fit_for_the_reference_geometry() {
    use nsp_binaural::sofa::RoomProfile;
    let raw = RoomProfile::load(&std::env::var("MERULA_TEST_SRIR_SOFA").unwrap()).unwrap();
    // Test the model under a declared reference. These dimensions are
    // illustrative settings, not claims about the original recording room.
    let room = RoomReference::centered([4.2, 5., 2.8]);
    let report = RoomAlignment::from_room(&raw, room).unwrap().report();
    let before = residual(&report, report.predicted_before);
    let after = residual(&report, report.predicted_after);
    eprintln!("WDR RDE {report:?}, four-window pressure residual {before:.6} -> {after:.6}");
    assert_eq!(report.columns, 360);
    assert!(report.accepted >= 324);
    assert!((0.23..0.27).contains(&report.rt60_s));
    assert!(!report.supplied_walls);
    assert!(after < before);
    assert!(report.early_trim_db.abs() <= 6.);
    assert_eq!(report.mixing_decision, MixingDecision::GeometryOnly);
    assert_eq!(report.selected_mixing_frame, 2448);

    // Hold out a contiguous quarter-turn. Measure relative energies
    // independently on the untrimmed recording, without the fitter's
    // noise correction or precomputed onset metadata.
    let mut subset = PreparedBrir::from_room(&raw, None).unwrap();
    let test_emitters = subset.emitters.split_off(270);
    let test_decay = subset.decay.split_off(270);
    let train = RoomAlignment::from_brir(&subset, room).unwrap().report();
    assert_eq!(train.columns, 270);
    let mut adaptive_room = room;
    adaptive_room.fit_mixing_time = true;
    let adaptive = RoomAlignment::from_brir(&subset, adaptive_room)
        .unwrap()
        .report();
    eprintln!("WDR mixing decision on training rows {adaptive:?}");
    assert_eq!(adaptive.mixing_decision, MixingDecision::Measured);
    assert!(adaptive.mixing_support * 3 >= 2 * 270);
    assert_eq!(adaptive.selected_mixing_frame, 48 + 24 * 48);
    let mut errors = [0.; 3];
    for index in 270..360 {
        let l = raw.response(index, 0, 0).unwrap();
        let r = raw.response(index, 1, 0).unwrap();
        let power = |i: usize| f64::from(l.samples[i]).powi(2) + f64::from(r.samples[i]).powi(2);
        let peak = (0..240)
            .max_by(|&a, &b| power(a).total_cmp(&power(b)))
            .unwrap();
        let direct: f64 = (0..peak + 120).map(power).sum();
        for (j, w) in [120, 480, 960, 1680, 2400].windows(2).enumerate() {
            let ratio = (peak + w[0]..peak + w[1]).map(power).sum::<f64>() / direct;
            for (error, prediction) in errors.iter_mut().zip([
                train.predicted_before,
                train.predicted_after,
                adaptive.predicted_after,
            ]) {
                *error += (ratio.sqrt() - prediction[j].sqrt()).powi(2);
            }
        }
    }
    let [before, after, selected] = errors.map(|value| (value / 90.).sqrt());
    eprintln!(
        "WDR 270 training poses, 90 held out, RMS four-window pressure residual {before:.6} -> {after:.6}, optional timing {selected:.6}"
    );
    assert!(selected < after && after < before);
    // The held-out rows did not participate in the training decision.
    // Repeat the time estimator on them only to quantify fit stability.
    subset.emitters = test_emitters;
    subset.decay = test_decay;
    let check = RoomAlignment::from_brir(&subset, adaptive_room)
        .unwrap()
        .report();
    eprintln!("WDR held-out timing only {check:?}");
    assert_eq!(check.columns, 90);
    assert!(
        check
            .measured_mixing_frame
            .unwrap()
            .abs_diff(adaptive.selected_mixing_frame)
            <= 2 * 48
    );
}

#[test]
fn cached_early_geometry_matches_across_static_turning_generation_and_sparse_slots() {
    const N: usize = 120;
    let mut cfg = BinauralConfig::reference();
    cfg.block_frames = N;
    cfg.hybrid.room_dims_m = DIMS;
    cfg.hybrid.externalization = 0.85;
    cfg.hybrid.drr_front_protect_db = 0.;
    cfg.equal_loudness_match = false;

    let pcm_a: [f32; N] = std::array::from_fn(|i| 0.25 * (i as f32 * 0.13).sin());
    let pcm_b: [f32; N] = std::array::from_fn(|i| 0.20 * (i as f32 * 0.21 + 0.4).cos());
    let pos_a = SOURCE;
    let pos_b = [-1.1, 0.45, -0.85];

    let render_sequence = |slot_first: u32, slot_second: u32, gen_second: u64| -> Vec<[f32; 2]> {
        let pose_slot = Arc::new(AtomicHeadPoseSlot::default());
        let mut engine = BinauralEngine::new(cfg.clone(), pose_slot.clone()).unwrap();
        let mut out = Vec::with_capacity(14 * N);
        let mut l = [0.; N];
        let mut r = [0.; N];
        allocations::start();
        for block in 0..14 {
            // Blocks 0..4: static head, blocks 4..10: turning head,
            // block 7: switch from first source to second (reused slot + gen bump or fresh slot),
            // blocks 10..14: static head tail.
            let yaw = if (4..10).contains(&block) {
                (block - 3) as f64 * 0.14
            } else if block >= 10 {
                6. * 0.14
            } else {
                0.
            };
            let (s, c) = (0.5 * yaw).sin_cos();
            let pose = HeadPose {
                quat_xyzw: [0., 0., s as f32, c as f32],
                pos_xyz_m: [0.08 * s as f32, 0.04 * c as f32, 0.],
                flags: 3,
                timestamp_ns: 1_000_000_000 + block as u64 * 2_500_000,
            };
            assert!(pose_slot.publish(pose));
            let obj = if block < 7 {
                Some(ObjectSlice {
                    slot_id: slot_first,
                    generation: 1,
                    raw_xyz_m: pos_a,
                    gain: 0.9,
                    pcm: &pcm_a,
                })
            } else if block < 11 {
                Some(ObjectSlice {
                    slot_id: slot_second,
                    generation: gen_second,
                    raw_xyz_m: pos_b,
                    gain: 0.85,
                    pcm: &pcm_b,
                })
            } else {
                None
            };
            let scene = SceneFrame {
                seq: block as u64,
                frames: N,
                discontinuity: false,
                beds: &[],
                lfe: None,
                objects: obj.as_slice(),
            };
            engine
                .process_block_timed(
                    &scene,
                    &mut l,
                    &mut r,
                    pose.timestamp_ns + 50_000,
                    2_500_000,
                )
                .unwrap();
            for i in 0..N {
                assert!(l[i].is_finite() && r[i].is_finite());
                out.push([l[i], r[i]]);
            }
        }
        allocations::assert_none();
        out
    };

    // Native slot reused with bumped generation must match a brand-new slot
    // (never blending from the retired generation) and match sparse slot IDs >= 4096.
    let native_reused = render_sequence(3, 3, 2);
    let native_fresh = render_sequence(3, 4, 1);
    let sparse_reused = render_sequence(5000, 5000, 2);
    let sparse_fresh = render_sequence(5000, 9001, 1);

    assert!(native_reused.iter().flatten().any(|x| x.abs() > 1e-4));
    for (label, other) in [
        ("native_fresh", &native_fresh),
        ("sparse_reused", &sparse_reused),
        ("sparse_fresh", &sparse_fresh),
    ] {
        for (i, (a, b)) in native_reused.iter().zip(other).enumerate() {
            for ear in 0..2 {
                assert_eq!(
                    a[ear].to_bits(),
                    b[ear].to_bits(),
                    "{label} diverged at frame {i} ear {ear}: {} vs {}",
                    a[ear],
                    b[ear]
                );
            }
        }
    }
}

#[test]
fn full_cardinality_sparse_direct_objects_and_beds_are_allocation_free() {
    const N: usize = 120;
    const DIRECT_OBJECTS: usize = 64;
    let mut cfg = BinauralConfig::reference();
    cfg.block_frames = N;
    cfg.hybrid.max_direct_objects = DIRECT_OBJECTS;
    cfg.hybrid.room_dims_m = DIMS;
    cfg.hybrid.externalization = 0.85;
    cfg.hybrid.drr_front_protect_db = 0.;
    cfg.equal_loudness_match = false;

    let pose_slot = Arc::new(AtomicHeadPoseSlot::default());
    let mut engine = BinauralEngine::new(cfg, pose_slot.clone()).unwrap();

    let obj_pcm: Vec<[f32; N]> = (0..DIRECT_OBJECTS)
        .map(|k| {
            let phase = (k as f32 + 1.) * 0.07;
            std::array::from_fn(|i| 0.02 * (i as f32 * 0.11 + phase).sin())
        })
        .collect();
    let bed_pcm: Vec<[f32; N]> = (0..BedChannel::ALL.len())
        .map(|k| {
            let phase = (k as f32 + 1.) * 0.13;
            std::array::from_fn(|i| 0.015 * (i as f32 * 0.09 + phase).cos())
        })
        .collect();
    let beds: Vec<BedSlice<'_>> = BedChannel::ALL
        .iter()
        .enumerate()
        .map(|(k, &channel)| BedSlice {
            channel,
            pcm: &bed_pcm[k],
        })
        .collect();
    let make_objects = |base_slot: u32, generation: u64| -> Vec<ObjectSlice<'_>> {
        (0..DIRECT_OBJECTS)
            .map(|k| {
                let angle = k as f64 * (std::f64::consts::TAU / DIRECT_OBJECTS as f64);
                ObjectSlice {
                    slot_id: base_slot + k as u32,
                    generation,
                    raw_xyz_m: [
                        1.4 * angle.cos(),
                        0.25 * (angle * 2.).sin(),
                        -1.4 * angle.sin(),
                    ],
                    gain: 0.75,
                    pcm: &obj_pcm[k],
                }
            })
            .collect()
    };
    let batch_a = make_objects(5_000, 1);
    let batch_b = make_objects(12_000, 2);

    let mut l = [0.; N];
    let mut r = [0.; N];
    let mut energy = 0.0_f64;

    allocations::start();
    for block in 0..16 {
        let yaw = if (4..12).contains(&block) {
            (block - 3) as f64 * 0.09
        } else {
            0.
        };
        let (s, c) = (0.5 * yaw).sin_cos();
        let pose = HeadPose {
            quat_xyzw: [0., 0., s as f32, c as f32],
            pos_xyz_m: [0.05 * s as f32, 0.03 * c as f32, 0.],
            flags: 3,
            timestamp_ns: 2_000_000_000 + block as u64 * 2_500_000,
        };
        assert!(pose_slot.publish(pose));
        // Switch completely between two disjoint sets of 64 sparse IDs mid-stream
        // while all 22 bed channels remain active, stressing sparse insert + retire.
        let objects = if block < 8 { &batch_a } else { &batch_b };
        let scene = SceneFrame {
            seq: block as u64,
            frames: N,
            discontinuity: false,
            beds: &beds,
            lfe: None,
            objects,
        };
        engine
            .process_block_timed(
                &scene,
                &mut l,
                &mut r,
                pose.timestamp_ns + 50_000,
                2_500_000,
            )
            .unwrap();
        for i in 0..N {
            assert!(l[i].is_finite() && r[i].is_finite());
            energy += f64::from(l[i]).powi(2) + f64::from(r[i]).powi(2);
        }
    }
    allocations::assert_none();
    assert!(
        energy > 1e-4,
        "expected audible wet output, got energy {energy}"
    );
}
