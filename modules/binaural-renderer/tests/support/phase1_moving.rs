//! Black-box G2 tests for the 60 ms direct/HOA handoff.
use super::*;

// (slot, birth, retirement) in 10 ms windows. Round each boundary up to
// the next callback. The index also identifies a distinct generation.
const TRACKS: [(usize, usize, usize); 11] = [
    (0, 0, 3),
    (1, 0, 4),
    (2, 0, 3),
    (3, 0, 4),
    (4, 0, 3),
    (5, 0, 6),
    (0, 3, 5),
    (2, 3, 6),
    (3, 4, 6),
    (4, 4, 6),
    (0, 5, 6),
];
const BUDGETS: [usize; 6] = [4, 0, 0, 4, 4, 4];

fn samples(n: usize, id: usize) -> Vec<f32> {
    let mut x = vec![0.; (TRACKS[id].2 * N).next_multiple_of(n)];
    for (t, v) in x.iter_mut().enumerate() {
        let phase = TAU * t as f64 / 48_000.;
        *v = (0.043 * (phase * (409 + id * 71) as f64).sin()
            + 0.021 * (phase * (3791 + id * 439) as f64).cos()) as f32;
    }
    // Last-sample impulses leave a strong delayed response even if a new
    // generation occupies the same slot on the very next callback.
    *x.last_mut().unwrap() = if id.is_multiple_of(2) { 1. } else { -1. };
    x
}

fn pose(sweep: f64, timestamp_ns: u64) -> HeadPose {
    let (sy, cy) = (sweep as f32 * 0.39).sin_cos();
    let (sp, cp) = (sweep as f32 * -0.14).sin_cos();
    HeadPose {
        quat_xyzw: [sp * cy, sp * sy, cp * sy, cp * cy],
        pos_xyz_m: [0.04 * sy, 0.05 * cp, 0.03 * sp],
        timestamp_ns,
        flags: 3,
    }
}

fn replay(
    e: &mut BinauralEngine,
    slot: &AtomicHeadPoseSlot,
    cfg: &mut BinauralConfig,
    pcm: &[Vec<f32>],
    solo: Option<usize>,
    routes: &mut [[bool; TRACKS.len()]],
) -> Vec<[f32; 2]> {
    let n = cfg.block_frames;
    let duration = (BUDGETS.len() * N).next_multiple_of(n);
    let mut result = vec![[0.; 2]; duration + (4 * N).next_multiple_of(n)];
    let release = solo.map_or(duration, |i| pcm[i].len());
    let mut tail = 0;
    let offset = solo.map_or(0, |i| i + 1) * result.len();
    let (mut l, mut r) = (vec![0.; n], vec![0.; n]);
    let initial_k = if let Some(track) = solo {
        let birth_block = (TRACKS[track].1 * N).div_ceil(n);
        usize::from(routes[birth_block][track])
    } else {
        BUDGETS[0]
    };
    let mut budget_cur = initial_k;
    let mut budget_units = N - 1;
    allocations::start();
    cfg.hybrid.max_direct_objects = initial_k;
    assert!(e.update(cfg));
    e.reset();
    for (b, dst) in result.chunks_exact_mut(n).enumerate() {
        let t = b * n;
        let requested_k = if let Some(track) = solo {
            if (TRACKS[track].1 * N..TRACKS[track].2 * N).contains(&t) {
                usize::from(routes[b][track])
            } else {
                cfg.hybrid.max_direct_objects
            }
        } else {
            BUDGETS[(t / N).min(BUDGETS.len() - 1)]
        };
        if requested_k != cfg.hybrid.max_direct_objects {
            cfg.hybrid.max_direct_objects = requested_k;
            assert!(e.update(cfg));
        }
        if budget_cur == requested_k {
            budget_units = (budget_units + n * 2).min(N - 1);
        } else {
            budget_units += n * 2;
            let steps = budget_units / N;
            if steps > 0 {
                budget_units %= N;
                let delta = steps.min(budget_cur.abs_diff(requested_k));
                if requested_k > budget_cur {
                    budget_cur += delta;
                } else {
                    budget_cur -= delta;
                }
            }
        }
        // Reverse yaw and pitch together at 20 ms and 40 ms, including
        // during a change of route. Limit pose updates to 400 Hz.
        let tick = t / (N / 4);
        let sweep = 1. - (tick as f64 % 16. - 8.).abs() / 4.;
        let timestamp = 1 + (offset + t) as u64 * 1_000_000_000 / 48_000;
        assert!(slot.publish(pose(sweep, timestamp)));
        let mut active = [object(&[], [0.; 3]); 6];
        let mut count = 0;
        for (i, &(lane, birth, death)) in TRACKS.iter().enumerate() {
            if solo.is_some_and(|j| j != i) || !(birth * N..death * N).contains(&t) {
                continue;
            }
            let az = ((i * 137) % 360) as f64 - 180. + 25. * sweep;
            let el = ((i * 43) % 83) as f64 - 40. - 11. * sweep;
            let distance = [0.36, 0.71, 1.8][i % 3] + 0.09 * sweep;
            active[count] = ObjectSlice {
                slot_id: sparse_id(lane),
                generation: i as u64 + 1,
                ..object(&pcm[i][t..t + n], xyz(az, el).map(|v| v * distance))
            };
            count += 1;
        }
        let scene = SceneFrame {
            seq: b as u64,
            frames: n,
            ..frame(&active[..count], &[])
        };
        l.fill(f32::NAN);
        r.fill(f32::NAN);
        e.process_block(&scene, &mut l, &mut r).unwrap();
        assert_eq!(e.pose_timestamp_ns(), timestamp);
        let m = e.metrics();
        assert_eq!(m.active_direct_objects as usize, count.min(budget_cur));
        assert_eq!(
            m.overflow_hoa_objects as usize,
            count.saturating_sub(budget_cur)
        );
        if solo.is_none() {
            for (i, &(lane, _, _)) in TRACKS.iter().enumerate() {
                routes[b][i] = e.is_direct_object(sparse_id(lane), i as u64 + 1);
            }
        }
        if t + n == release {
            tail = e.tail_frames();
        }
        for ((out, &left), &right) in dst.iter_mut().zip(&l).zip(&r) {
            assert!(left.is_finite() && right.is_finite());
            *out = [left, right];
        }
    }
    allocations::assert_none();
    assert!((1..4 * N).contains(&tail));
    assert!(
        result[release..release + tail]
            .iter()
            .flatten()
            .any(|s| s.abs() > 0.001),
        "silent release {solo:?}, {n} frames"
    );
    assert!(
        result[release + tail..]
            .iter()
            .flatten()
            .all(|s| f64::from(s.abs()) < ERROR),
        "unreported tail {solo:?}, {n} frames"
    );
    result
}

#[test]
fn g2_moving_handoffs_and_simultaneous_retirements_sum_by_generation() {
    // Each solo replays the exact direct/HOA schedule taken by that track in
    // the combined scene so superposition linearity holds even while W1-1
    // rate-limits K transitions at <= 2 seats / 480 frames.
    for decoder in DECODERS {
        for n in [1, 31, 127, N] {
            let mut cfg = dry(decoder, 4, BUDGETS[0]);
            cfg.block_frames = n;
            let slot = Arc::new(AtomicHeadPoseSlot::new());
            let mut e = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
            let pcm: Vec<_> = (0..TRACKS.len()).map(|i| samples(n, i)).collect();
            let duration = (BUDGETS.len() * N).next_multiple_of(n);
            let blocks = (duration + (4 * N).next_multiple_of(n)) / n;
            let mut routes = vec![[false; TRACKS.len()]; blocks];
            let actual = replay(&mut e, &slot, &mut cfg, &pcm, None, &mut routes);
            let mut reference = vec![[0_f64; 2]; actual.len()];
            for i in 0..TRACKS.len() {
                let solo = replay(&mut e, &slot, &mut cfg, &pcm, Some(i), &mut routes);
                for (sum, sample) in reference.iter_mut().zip(solo) {
                    for ear in 0..2 {
                        sum[ear] += f64::from(sample[ear]);
                    }
                }
            }
            let residual = compare(&actual, &reference);
            eprintln!("{decoder:?}, {n} frames, 11 moving generations: residual {residual:e}");
        }
    }
}

fn route_impulse(
    e: &mut BinauralEngine,
    cfg: &mut BinauralConfig,
    from: usize,
    to: usize,
    pulse: usize,
) -> Vec<[f32; 2]> {
    let n = cfg.block_frames;
    let p = xyz(-43., 17.).map(|v| v * 1.8);
    let mut x = vec![0.; n];
    let (mut l, mut r) = (vec![0.; n], vec![0.; n]);
    let mut output = vec![[0.; 2]; (n + pulse + 2 * N).next_multiple_of(n)];
    allocations::start();
    cfg.hybrid.max_direct_objects = from;
    assert!(e.update(cfg));
    e.reset();
    // Prime the old route with a silent but present slot. Measure age from
    // the first input on the new route, not from that slot's birth.
    for (b, block) in output.chunks_exact_mut(n).enumerate() {
        if b == 1 {
            cfg.hybrid.max_direct_objects = to;
            assert!(e.update(cfg));
        }
        x.fill(0.);
        if b == 1 + pulse / n {
            x[pulse % n] = 1.;
        }
        let objects = [object(&x, p)];
        let scene = SceneFrame {
            frames: n,
            seq: b as u64,
            ..frame(&objects, &[])
        };
        e.process_block(&scene, &mut l, &mut r).unwrap();
        assert_eq!(e.is_direct_object(0, 1), cfg.hybrid.max_direct_objects != 0);
        for ((out, &left), &right) in block.iter_mut().zip(&l).zip(&r) {
            assert!(left.is_finite() && right.is_finite());
            *out = [left, right];
        }
    }
    allocations::assert_none();
    let onset = n + pulse;
    assert!(output[..onset].iter().flatten().all(|s| s.abs() < 1e-7));
    let impulse = &output[onset..onset + 2 * N];
    assert!(impulse.iter().flatten().any(|s| s.abs() > 0.01));
    assert!(
        impulse[N..]
            .iter()
            .flatten()
            .all(|s| f64::from(s.abs()) < ERROR)
    );
    impulse.to_vec()
}

#[test]
fn g2_handoff_is_in_flight_at_50_ms_and_reaches_the_destination_at_60_ms() {
    for decoder in DECODERS {
        for n in [1, 127, N] {
            let mut cfg = dry(decoder, 4, 1);
            cfg.block_frames = n;
            let mut e = engine(cfg.clone());
            for (from, to) in [(1, 0), (0, 1)] {
                let settled = route_impulse(&mut e, &mut cfg, to, to, 6 * N - 1);
                let early = route_impulse(&mut e, &mut cfg, from, to, 5 * N - 1);
                let end = route_impulse(&mut e, &mut cfg, from, to, 6 * N - 1);
                let difference = early
                    .iter()
                    .flatten()
                    .zip(settled.iter().flatten())
                    .map(|(a, b)| (a - b).abs())
                    .fold(0_f32, f32::max);
                assert!(
                    difference > 1e-4,
                    "early endpoint {decoder:?} {n}, {from}->{to}"
                );
                let expected: Vec<_> = settled.iter().map(|pair| pair.map(f64::from)).collect();
                let residual = compare(&end, &expected);
                eprintln!(
                    "{decoder:?} {n}, {from}->{to}: 50 ms difference {difference:e}, 60 ms residual {residual:e}"
                );
            }
        }
    }
}

#[test]
fn g2_moving_direct_source_tracks_pose_and_radius_through_silence() {
    // The same generation remains present in all three takes. The isolated
    // pulses may go quiet on either side of the shared callback boundary.
    for decoder in DECODERS {
        let mut cfg = dry(decoder, 4, 1);
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut e = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        let mut stamp = 0;
        for gap in [0, 2] {
            let start = 3 + gap;
            let mut take = |id: usize| {
                e.reset();
                let mut result = vec![[0.; 2]; (start + 3) * N];
                let mut x = [0.; N];
                let (mut l, mut r) = ([0.; N], [0.; N]);
                allocations::start();
                for (b, dst) in result.chunks_exact_mut(N).enumerate() {
                    stamp += 10_000_000;
                    assert!(slot.publish(pose(0.075 * b as f64, stamp)));
                    cfg.hybrid.head_radius_m = if b < start - 1 { 0.082 } else { 0.095 };
                    assert!(e.update(&cfg));
                    x.fill(0.);
                    if id != 1 && b == start - 1 {
                        x[N - 1] = 0.25;
                    }
                    if id != 0 && b == 1 {
                        x[N - 1] = -0.125;
                    }
                    if id != 0 && b == start {
                        x[0] = -0.25;
                    }
                    let o = [object(&x, xyz(25., 5.).map(|v| v * 1.6))];
                    let mut scene = frame(if b <= start { &o } else { &[] }, &[]);
                    scene.seq = b as u64;
                    e.process_block(&scene, &mut l, &mut r).unwrap();
                    assert_eq!(e.metrics().active_direct_objects, u32::from(b <= start));
                    for (y, (&a, &b)) in dst.iter_mut().zip(l.iter().zip(&r)) {
                        *y = [a, b];
                    }
                }
                allocations::assert_none();
                assert!(
                    result[result.len() - N..]
                        .iter()
                        .flatten()
                        .all(|&x| x == 0.)
                );
                assert!(result.iter().flatten().any(|v| v.abs() > 0.01));
                result
            };
            let a = take(0);
            let b = take(1);
            let mixed = take(2);
            let sum: Vec<_> = a
                .iter()
                .zip(&b)
                .map(|(a, b)| std::array::from_fn(|i| f64::from(a[i]) + f64::from(b[i])))
                .collect();
            let peak = compare(&mixed, &sum);
            eprintln!("{decoder:?}, {gap} quiet blocks, direct superposition residual {peak:e}");
        }
    }
}

#[test]
fn g2_sparse_routes_reverse_at_the_same_pose_with_or_without_a_pilot() {
    // K makes the path deterministic even though the takes have very
    // different RMS levels. At block four the route reverses mid-fade.
    // The pulse-only take has never excited the outgoing knots.
    for mode in DECODERS {
        for moving in [false, true] {
            let mut cfg = dry(mode, 3, 0);
            let slot = Arc::new(AtomicHeadPoseSlot::new());
            let mut engine = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
            let mut stamp = 0;
            let mut render_take = |pilot: bool, click: bool| {
                cfg.hybrid.max_direct_objects = 0;
                assert!(engine.update(&cfg));
                engine.reset();
                let mut result = vec![[0.; 2]; 12 * N];
                let (mut l, mut r) = ([0.; N], [0.; N]);
                allocations::start();
                for (tick, block) in result.chunks_exact_mut(N).enumerate() {
                    let pcm: [f32; N] = std::array::from_fn(|i| {
                        let tone = if pilot && tick < 8 {
                            0.02 * ((tick * N + i) as f32 * 0.193).cos()
                        } else {
                            0.
                        };
                        if click && tick == 4 && i == 0 {
                            tone - 0.375
                        } else {
                            tone
                        }
                    });
                    let k = usize::from((1..=3).contains(&tick));
                    cfg.hybrid.max_direct_objects = k;
                    assert!(engine.update(&cfg));
                    stamp += 10_000_000;
                    let head = if moving {
                        pose(0.2 * tick as f64, stamp)
                    } else {
                        HeadPose::default()
                    };
                    assert!(slot.publish(head));
                    let source = [object(&pcm, xyz(-60., -25.).map(|v| v * 1.8))];
                    let scene = frame(if tick < 8 { &source } else { &[] }, &[]);
                    engine.process_block(&scene, &mut l, &mut r).unwrap();
                    assert_eq!(engine.metrics().active_direct_objects as usize, k);
                    for (y, (&a, &b)) in block.iter_mut().zip(l.iter().zip(&r)) {
                        *y = [a, b];
                    }
                }
                allocations::assert_none();
                assert!(result.iter().flatten().any(|v| v.abs() > 0.001));
                assert!(result[11 * N..].iter().flatten().all(|&x| x == 0.));
                result
            };
            let sparse = render_take(false, true);
            let pilot = render_take(true, false);
            let both = render_take(true, true);
            let expected: Vec<_> = sparse
                .iter()
                .zip(&pilot)
                .map(|(a, b)| std::array::from_fn(|e| f64::from(a[e]) + f64::from(b[e])))
                .collect();
            let error = compare(&both, &expected);
            eprintln!("{mode:?} reverse moving={moving} residual {error:e}");
        }
    }
}
