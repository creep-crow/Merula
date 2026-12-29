//! G8 deterministic 4 × 120-frame render slices per 480-frame input block.
//! These synthetic QPC stamps exercise the render clock and dropout policy.
//! They provide no evidence of real tracker latency.
//! Windows: run the ignored diagnostic separately via
//! `cargo test --release --test phase2_realtime g8_hybrid_diagnostic -- --ignored --nocapture`.
//! Setting MERULA_G8_PACED_CSV to a fresh file and MERULA_G8_CPU to the
//! benchmark CPU selects the 10 ms MMCSS run instead of the factor survey.
//! Set MERULA_G8_MOVING=1 to also move every emitter along the P1 trajectories.
use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, BinauralMode,
    HeadPose, ObjectSlice, POSE_STEP_FRAMES, SceneFrame, brir::BrirRoom,
    brir_profile::PreparedBrir, cartesian,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

#[path = "support/allocations.rs"]
mod allocations;
#[path = "support/phase2_probe.rs"]
mod probe;
use probe::{BLOCKS, FRAMES, OBJECTS, Probe, WARMUP};

const STEP: usize = POSE_STEP_FRAMES;
const SLICES: usize = FRAMES / STEP;
const _: () = assert!(STEP == 120 && SLICES == 4);

#[test]
fn g8_engine_has_no_render_heap_activity_or_synchronization_waits() {
    let mut cfg = BinauralConfig {
        block_frames: STEP,
        ..Default::default()
    };
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let profile = PreparedBrir::from_bytes(probe::wav(true), None).unwrap();
    let room = BrirRoom::new(profile, STEP).unwrap();
    assert!(
        room.tail_frames() > 8192,
        "fixture must reach the largest tier"
    );
    let mut engine = BinauralEngine::with_brir(cfg.clone(), slot.clone(), room).unwrap();

    // Keep the control and tracking producers independent from the render
    // thread. The render loop still owns `engine`, while these writers exercise
    // the same atomics and seqlock slot used by the product host.
    let stop = Arc::new(AtomicBool::new(false));
    let clock_ns = Arc::new(AtomicU64::new(1_000_000_000));
    let drop_pose = Arc::new(AtomicBool::new(false));
    let published = Arc::new(AtomicU64::new(0));
    let pose_stop = Arc::clone(&stop);
    let pose_slot = Arc::clone(&slot);
    let pose_clock = Arc::clone(&clock_ns);
    let pose_drop = Arc::clone(&drop_pose);
    let pose_published = Arc::clone(&published);
    let pose_writer = thread::spawn(move || {
        let mut tick = 0_u64;
        while !pose_stop.load(Ordering::Relaxed) {
            if !pose_drop.load(Ordering::Acquire) {
                let timestamp_ns = pose_clock.load(Ordering::Acquire);
                if timestamp_ns > 0 {
                    let phase = tick as f32 * 0.018;
                    let (s, c) = phase.sin_cos();
                    if pose_slot.publish(HeadPose {
                        quat_xyzw: [0., 0., s, c],
                        pos_xyz_m: [0.1 * s, 0.05 * c, 0.],
                        flags: if tick.is_multiple_of(433) { 7 } else { 3 },
                        timestamp_ns,
                    }) {
                        pose_published.fetch_add(1, Ordering::Release);
                    }
                    tick = tick.wrapping_add(1);
                }
            }
            thread::sleep(Duration::from_micros(500));
        }
    });
    for _ in 0..100 {
        if published.load(Ordering::Acquire) > 0 {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(published.load(Ordering::Acquire) > 0);
    let control_request = Arc::new(AtomicUsize::new(16));
    let control_stop = Arc::clone(&stop);
    let control_request_writer = Arc::clone(&control_request);
    let control_writer = thread::spawn(move || {
        let values = [0, 16, 64];
        let mut tick = 0_usize;
        while !control_stop.load(Ordering::Relaxed) {
            control_request_writer.store(values[tick % values.len()], Ordering::Release);
            tick = tick.wrapping_add(1);
            thread::sleep(Duration::from_millis(2));
        }
    });

    let mut seed = 13_u32;
    let pcm: Vec<[f32; STEP]> = (0..OBJECTS + 17)
        .map(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                seed as i32 as f32 / i32::MAX as f32 * 0.001
            })
        })
        .collect();
    let mut objects: Vec<_> = (0..OBJECTS)
        .map(|i| ObjectSlice {
            slot_id: i as u32,
            generation: 1,
            raw_xyz_m: cartesian(
                i as f64 * 2.4,
                (i % 13) as f64 * 0.16 - 0.96,
                0.3 + i as f64 * 0.01,
            ),
            gain: 0.25 + (i % 7) as f32 * 0.05,
            pcm: &pcm[i],
        })
        .collect();
    let beds: [_; 17] = std::array::from_fn(|i| BedSlice {
        channel: BedChannel::BED_8144[i],
        pcm: &pcm[OBJECTS + i],
    });
    let mut left = [0_f32; STEP];
    let mut right = [0_f32; STEP];
    let mut probe = Probe::new();
    let (mut full, mut switches, mut stale, mut fading, mut observed_pose_updates) =
        (0, 0, 0, 0, 0);
    let mut mode_steady = [0; 3];
    let modes = [
        BinauralMode::DynamicHybridSpatial,
        BinauralMode::MeasuredControlRoomBrir,
        BinauralMode::ReferenceCrossfeed,
    ];
    for i in 0..WARMUP + BLOCKS {
        let mode = modes[(i / 49) % modes.len()];
        switches += usize::from(i >= WARMUP && mode != cfg.mode);
        cfg.mode = mode;
        // The value is written concurrently by the control producer. Keep a
        // deterministic fallback for the short interval before its first tick.
        cfg.hybrid.max_direct_objects = control_request.load(Ordering::Acquire);
        cfg.hybrid.hoa_order = [3, 4][(i / 7) % 2];
        cfg.hybrid.head_radius_m = [0.070, 0.110][(i / 9) % 2];
        cfg.hybrid.externalization = [0., 0.65, 1.][(i / 17) % 3];
        cfg.hybrid.room_dims_m = [3.0 + (i / 19 % 7) as f32, 5.0, 2.8];
        cfg.hybrid.rt60_mid_s = [0.1, 0.8][(i / 23) % 2];
        cfg.crossfeed.feed_db = [-12., 0.][(i / 13) % 2];
        cfg.crossfeed.itd_us = [0., 400.][(i / 5) % 2];
        objects[i % OBJECTS].generation += 1;
        objects[(i * 7) % OBJECTS].raw_xyz_m = cartesian(i as f64 * 0.035, 0.05, 0.75);
        let active = if i % 37 >= 34 { 103 } else { OBJECTS };
        full += usize::from(i >= WARMUP && active == OBJECTS);
        let timestamps: [_; SLICES] = std::array::from_fn(|j| {
            let k = i * SLICES + j;
            1_000_000_000 + k as u64 * 2_500_000
        });
        probe.measure(i, mode as usize, || {
            assert!(engine.update(&cfg));
            for (j, &timestamp_ns) in timestamps.iter().enumerate() {
                let drop = i % 257 >= 242;
                drop_pose.store(drop, Ordering::Release);
                clock_ns.store(timestamp_ns, Ordering::Release);
                let slice_now_ns = timestamp_ns + 50_000;
                let scene = SceneFrame {
                    seq: (i * SLICES + j) as u64,
                    frames: STEP,
                    discontinuity: j == 0 && i % 211 == 210,
                    objects: &objects[..active],
                    beds: &beds,
                    lfe: None,
                };
                engine
                    .process_block_timed(&scene, &mut left, &mut right, slice_now_ns, 2_500_000)
                    .unwrap();
                assert!(left.iter().chain(&right).all(|x| x.is_finite()));
                let status = engine.pose_status();
                assert!(status.timestamp_ns <= slice_now_ns);
                observed_pose_updates += usize::from(status.timestamp_ns > 0);
                stale += usize::from(i >= WARMUP && status.stale);
            }
        });
        let m = engine.metrics();
        assert_eq!(m.active_bed_channels, 16);
        assert!(left.iter().chain(&right).any(|x| x.abs() > 1e-8));
        if i >= WARMUP {
            if m.mode_xfade_active {
                fading += 1;
            } else {
                mode_steady[mode as usize] += 1;
                if mode == BinauralMode::DynamicHybridSpatial {
                    assert_eq!(
                        m.active_direct_objects + m.overflow_hoa_objects,
                        active as u32
                    );
                }
            }
        }
    }
    stop.store(true, Ordering::Release);
    pose_writer.join().expect("pose writer panicked");
    control_writer.join().expect("control writer panicked");
    assert!(published.load(Ordering::Acquire) > 0);
    assert!(observed_pose_updates > 0);
    assert!(mode_steady.into_iter().all(|n| n > 250));
    assert!(stale > 0 && fading > 0);
    probe.report("binaural-engine-4x120", full, switches, 0);
}

#[cfg(windows)]
mod timing {
    use super::*;
    use std::{
        fs::File,
        io::{BufWriter, Write},
    };

    use probe::timing::{Clock, PERIOD_NS, Sample};

    // Every case consumes the same seeded 480-frame packet at a different
    // hop. Keep setup and all file writes outside the timed render loop.
    fn run(
        step: usize,
        direct: usize,
        turning: bool,
        wet: bool,
        count: usize,
        moving: bool,
        cpu: Option<u32>,
    ) -> Vec<Sample> {
        let mut cfg = BinauralConfig {
            block_frames: step,
            ..Default::default()
        };
        cfg.hybrid.max_direct_objects = direct;
        cfg.hybrid.externalization = if wet { 0.65 } else { 0. };
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut engine = BinauralEngine::new(cfg, slot.clone()).unwrap();
        let mut seed = 123_u32;
        let pcm: Vec<[f32; FRAMES]> = (0..OBJECTS + 17)
            .map(|_| {
                std::array::from_fn(|_| {
                    seed = seed.wrapping_mul(16_807).wrapping_add(1);
                    seed as i32 as f32 * 1e-12
                })
            })
            .collect();
        let mut hops: Vec<_> = (0..FRAMES)
            .step_by(step)
            .map(|start| {
                let plane = |i: usize| &pcm[i][start..start + step];
                let objects: Vec<_> = (0..count)
                    .map(|i| ObjectSlice {
                        slot_id: i as u32,
                        generation: 1,
                        raw_xyz_m: cartesian(
                            i as f64 * 2.4,
                            (i % 13) as f64 * 0.16 - 0.96,
                            0.3 + i as f64 * 0.01,
                        ),
                        gain: 0.5,
                        pcm: plane(i),
                    })
                    .collect();
                let beds: [_; 17] = std::array::from_fn(|i| BedSlice {
                    channel: BedChannel::BED_8144[i],
                    pcm: plane(OBJECTS + i),
                });
                (objects, beds)
            })
            .collect();
        let (mut left, mut right) = (vec![0.; step], vec![0.; step]);
        let (warm, blocks) = if cpu.is_some() { (256, 2048) } else { (24, 64) };
        let mut samples = Vec::with_capacity(blocks);
        let mut clock = Clock::new(cpu);
        for i in 0..warm + blocks {
            if moving {
                // One object update at each transport boundary, identical for
                // every hop, as in the 480-frame product ingest path.
                let time = i as f64 * 0.01;
                for id in 0..count {
                    let angle = std::f64::consts::TAU * id as f64 / OBJECTS as f64;
                    let trajectory = 7. * angle + time * (0.4 + (id % 7) as f64 * 0.08);
                    let position = cartesian(
                        angle + time * (0.5 + (id % 5) as f64 * 0.16),
                        0.94 * trajectory.sin(),
                        0.3 + 2. * (0.78 * trajectory).sin().abs(),
                    );
                    let gain = (0.7 + 0.3 * (time * 3. + angle * 3.).cos()) as f32;
                    for (objects, _) in &mut hops {
                        objects[id].raw_xyz_m = position;
                        objects[id].gain = gain;
                    }
                }
            }
            let poses: [_; SLICES] = std::array::from_fn(|j| {
                let k = (i * FRAMES + j * step) as u64;
                let (s, c) = if turning {
                    (k as f32 * (0.004 / STEP as f32)).sin_cos()
                } else {
                    (0., 1.)
                };
                HeadPose {
                    quat_xyzw: [0., 0., s, c],
                    pos_xyz_m: [0.1 * s, 0.05 * c, 0.],
                    flags: 3,
                    timestamp_ns: 1_000_000_000 + k * 1_000_000 / 48,
                }
            });
            let sample = clock.measure(|| {
                for ((objects, beds), pose) in hops.iter().zip(poses) {
                    assert!(slot.publish(pose));
                    let scene = SceneFrame {
                        seq: i as u64,
                        frames: step,
                        discontinuity: false,
                        objects,
                        beds,
                        lfe: None,
                    };
                    engine
                        .process_block_timed(
                            &scene,
                            &mut left,
                            &mut right,
                            pose.timestamp_ns + 50_000,
                            2_500_000,
                        )
                        .unwrap();
                }
            });
            assert_eq!(
                engine.pose_timestamp_ns(),
                poses[hops.len() - 1].timestamp_ns
            );
            let metrics = engine.metrics();
            assert_eq!(metrics.active_bed_channels, 16);
            assert_eq!(metrics.active_direct_objects, direct.min(count) as u32);
            assert_eq!(
                metrics.active_direct_objects + metrics.overflow_hoa_objects,
                count as u32
            );
            assert!(left.iter().chain(&right).all(|x| x.is_finite()));
            assert!(left.iter().chain(&right).any(|x| x.abs() > 1e-8));
            if i >= warm {
                samples.push(sample);
            }
        }
        clock.finish();
        let mut wall: Vec<_> = samples.iter().map(|s| s.wall).collect();
        let mut ticks: Vec<_> = samples.iter().map(|s| s.cycles).collect();
        wall.sort_unstable();
        ticks.sort_unstable();
        let median = blocks.div_ceil(2) - 1;
        let p95 = (blocks * 95).div_ceil(100) - 1;
        let over = wall.iter().filter(|&&t| t >= PERIOD_NS).count();
        println!(
            "G8_FACTORS step={step} direct={direct} turn={turning} wet={wet} moving={moving} objects={count} \
             beds=17 cpu={cpu:?} warm={warm} blocks={blocks} p50_ns={} p95_ns={} max_ns={} \
             p50_cycles={} p95_cycles={} ge_10ms={over}",
            wall[median],
            wall[p95],
            wall[blocks - 1],
            ticks[median],
            ticks[p95]
        );
        if cpu.is_some() {
            let missed = samples
                .iter()
                .filter(|s| s.wall + s.late >= PERIOD_NS)
                .count();
            let late = samples.iter().map(|s| s.late).max().unwrap();
            let p99 = wall[(blocks * 99).div_ceil(100) - 1];
            let p999 = wall[(blocks * 999).div_ceil(1000) - 1];
            let mean = wall.iter().sum::<u64>() / blocks as u64;
            println!(
                "G8_PACED debug_assertions={} mmcss=true late_max_ns={late} \
                 mean_ns={mean} p99_ns={p99} p999_ns={p999} missed_periods={missed}",
                cfg!(debug_assertions)
            );
        }
        samples
    }

    #[test]
    #[ignore = "Run separately with --ignored --nocapture, outside concurrent builds"]
    fn g8_hybrid_diagnostic() {
        let moving = match std::env::var("MERULA_G8_MOVING").as_deref() {
            Ok("1") => true,
            Ok("0") | Err(std::env::VarError::NotPresent) => false,
            _ => panic!("MERULA_G8_MOVING must be 0 or 1"),
        };
        // A trace request selects the paced reference case. Without one,
        // report the unpaced cost of each individual factor for diagnosis.
        let Some(path) = std::env::var_os("MERULA_G8_PACED_CSV") else {
            for (step, direct, turning, wet, count) in [
                (120, 16, true, false, 160),
                (120, 16, true, true, 160),
                (120, 16, false, true, 160),
                (120, 16, false, false, 160),
                (480, 16, true, false, 160),
                (480, 16, true, true, 160),
                (120, 0, true, false, 160),
                (120, 0, true, true, 160),
                (120, 16, true, true, 32),
                (120, 16, true, true, 0),
                (120, 64, true, false, 160),
                (120, 64, true, true, 160),
            ] {
                run(step, direct, turning, wet, count, moving, None);
            }
            return;
        };
        let cpu = std::env::var("MERULA_G8_CPU")
            .expect("set MERULA_G8_CPU")
            .parse()
            .unwrap();
        let mut file = BufWriter::new(File::create_new(path).expect("choose a fresh trace path"));
        let samples = run(STEP, 16, true, true, OBJECTS, moving, Some(cpu));
        writeln!(
            file,
            "block,elapsed_ns,thread_cycles,late_start_ns,missed_period"
        )
        .unwrap();
        let mut misses = 0;
        for (i, sample) in samples.iter().enumerate() {
            let Sample { wall, cycles, late } = sample;
            let missed = usize::from(wall + late >= PERIOD_NS);
            misses += missed;
            writeln!(file, "{i},{wall},{cycles},{late},{missed}").unwrap();
        }
        file.flush().unwrap();
        assert_eq!(misses, 0, "periods missed, see trace");
    }
}
