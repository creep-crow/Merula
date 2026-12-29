//! G8 product-boundary stress. Exercise the same Stage::process path and
//! thread-local allocator probe as the existing unified-input tests.
use super::*;
use crate::unified_input::allocations;
use std::{
    ffi::CString,
    fs,
    io::Write,
    ptr::null,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

#[path = "../../../binaural-renderer/tests/support/phase2_probe.rs"]
mod probe;
use probe::{BLOCKS, FRAMES, OBJECTS, Probe, WARMUP};

fn packet(types: &[u32]) -> Vec<u8> {
    let mut data = Vec::with_capacity(types.len() * (32 + 4 * FRAMES));
    for (slot, &kind) in types.iter().enumerate() {
        for word in [slot as u32 + 1, FRAMES as u32, kind, 4] {
            data.extend(word.to_le_bytes());
        }
        let (x, z) = (2.4 * slot as f32).sin_cos();
        for value in [x, (slot % 7) as f32 * 0.1 - 0.3, z, 1.] {
            data.extend(value.to_le_bytes());
        }
    }
    let mut state = 17_u32;
    for _ in 0..types.len() * FRAMES {
        state = state.wrapping_mul(16_807).wrapping_add(1);
        data.extend((state as i32 as f32 / i32::MAX as f32 * 0.001).to_le_bytes());
    }
    data
}

// Materialize the local file only during control-side preparation. A callback
// attempting to reopen a room will find that its source is already gone.
fn with_file<T>(multichannel: bool, prepare: impl FnOnce(*const c_char) -> T) -> T {
    let path = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("g8-room-{}.wav", std::process::id()));
    let file = CString::new(path.to_str().unwrap()).unwrap();
    fs::File::create_new(&path)
        .unwrap()
        .write_all(&probe::wav(multichannel))
        .unwrap();
    let result = prepare(file.as_ptr());
    fs::remove_file(&path).unwrap();
    result
}

fn config_for_stage() -> NativeBinauralConfig {
    NativeBinauralConfig {
        match_loudness: 1,
        max_direct: 16,
        externalization: 0.65,
        ..super::tests::native()
    }
}

fn profile_config(path: *const c_char, flags: u32) -> NativeBinauralConfigV3 {
    NativeBinauralConfigV3 {
        base: NativeBinauralConfigV2 {
            base: NativeBinauralConfig {
                size: size_of::<NativeBinauralConfigV3>() as u32,
                version: 3,
                brir: path,
                ..config_for_stage()
            },
            decoder: 1,
            near_field_dvf: 1,
        },
        flags,
        prediction_us: if flags == TRACKING { 2_500 } else { 0 },
    }
}

#[test]
fn g8_stage_has_no_render_heap_activity_or_synchronization_waits() {
    let mut request = config_for_stage();
    let mut stage = with_file(false, |path| {
        let cfg = profile_config(path, TRACKING);
        // SAFETY: the config and UTF-8 C string remain valid through creation.
        unsafe { Stage::new(std::ptr::from_ref(&cfg).cast(), false) }
    })
    .unwrap();
    stage.ingest.enable_unified();
    let all = packet(&[1; OBJECTS]);
    let reduced = packet(&[1; 113]);
    let beds = packet(&b::BedChannel::BED_8144.map(|ch| ch as u32));
    let mut tap = telemetry::Control::objects(false).producer();
    let mut out = [0_f32; FRAMES * 2];
    let mut probe = Probe::new();
    let (mut full, mut switches, mut replacements) = (0, 0, 0_usize);
    let mut steady = [0; 3];
    for i in 0..WARMUP + BLOCKS {
        let mode = [1, 2, 0][(i / 51) % 3];
        switches += usize::from(i >= WARMUP && mode != request.mode);
        request.mode = mode;
        request.max_direct = [16, 64, 0][(i / 33) % 3];
        request.order = [3, 4][(i / 15) % 2];
        request.dimensions[0] = 3. + (i / 7 % 5) as f32;
        // While actually rendering the BRIR mode, alternate legacy LL/LR/RL/RR
        // and a 16-channel IR long enough to reach the 4096-point hop.
        let replace = i % 153 == 78;
        if replace {
            assert_eq!(mode, 2);
            let prepared = with_file(replacements.is_multiple_of(2), |path| {
                let mut cfg = profile_config(path, REPLACE_PROFILES);
                cfg.base.base.mode = mode;
                // SAFETY: prepare_reload consumes a valid full v3 config
                // synchronously. Publishing the result needs no file handle.
                unsafe { stage.live.prepare_reload(std::ptr::from_ref(&cfg).cast()) }
            })
            .unwrap();
            assert!(stage.live.can_commit(&prepared));
            stage.live.publish_reload(prepared);
        }
        // SAFETY: scalar updates point to a valid config with no borrowed paths.
        let words = unsafe { stage.live.prepare_settings(&request) }.unwrap();
        stage.live.publish_settings(words);
        let (s, c) = (i as f32 * 0.012).sin_cos();
        let pose = b::HeadPose {
            quat_xyzw: [0., 0., s, c],
            pos_xyz_m: [0.1 * s, 0.05 * c, 0.],
            timestamp_ns: qpc_ns(),
            flags: if i.is_multiple_of(131) { 7 } else { 3 },
        };
        assert!(stage.live.pose.publish(pose));
        let (count, pcm) = if i % 17 == 16 {
            (113, &reduced)
        } else {
            (OBJECTS, &all)
        };
        full += usize::from(i >= WARMUP && count == OBJECTS);
        let lease = 1 + (i / 123) as u64;
        let sources = [
            (0, count, pcm.as_slice(), lease),
            (1, 17, beds.as_slice(), 1),
        ];
        probe.measure(i, mode as usize, || {
            stage
                .process(i as u64, &sources, &mut tap, true, None, &mut out)
                .unwrap();
        });
        assert!(out.iter().all(|x| x.is_finite()) && out.iter().any(|x| x.abs() > 1e-8));
        let metrics = stage.live.metrics.read().unwrap();
        assert_eq!(metrics[2], 16);
        assert_eq!(metrics[4], pose.timestamp_ns);
        assert_eq!(metrics[7], u64::from(mode));
        assert_eq!(stage.last[2], u64::from(request.max_direct));
        if replace {
            assert_eq!(stage.last[BANK_ID], stage.live.profiles.committed());
            assert!(stage.last[BANK_ID] > 0);
            replacements += 1;
        }
        if i >= WARMUP && metrics[3] == 0 {
            steady[mode as usize] += 1;
            if mode == 1 {
                assert_eq!(metrics[0] + metrics[1], count as u64);
                assert!(metrics[0] <= count as u64);
            }
        }
    }
    assert!(steady.into_iter().all(|n| n > 250));
    assert!(stage.ingest.mapping.retires > 0);
    assert!(replacements >= 6);
    probe.report("croksor-stage-4x120", full, switches, replacements);
}

#[test]
fn g8_stage_has_concurrent_control_and_400hz_pose_writers() {
    // Keep rendering on this thread while the two live-control producers run
    // independently. This exercises the product boundary under the same
    // control/pose contention that a host presents at runtime.
    let cfg = profile_config(null(), TRACKING);
    // SAFETY: the complete v3 configuration remains valid through construction.
    let mut stage = unsafe { Stage::new(std::ptr::from_ref(&cfg).cast(), false) }.unwrap();
    stage.ingest.enable_unified();
    let live = Arc::clone(&stage.live);
    let stop = Arc::new(AtomicBool::new(false));

    let (control_tx, control_rx) = mpsc::channel::<u32>();
    let control_live = Arc::clone(&live);
    let control_stop = Arc::clone(&stop);
    let control = thread::spawn(move || {
        while !control_stop.load(Ordering::Acquire) {
            let target = match control_rx.recv_timeout(Duration::from_millis(2)) {
                Ok(target) => target,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let request = NativeBinauralConfig {
                max_direct: target,
                ..config_for_stage()
            };
            // SAFETY: this thread owns the scalar request and it contains no
            // borrowed profile paths. Preparation is control-side work.
            if let Some(words) = unsafe { control_live.prepare_settings(&request) } {
                control_live.publish_settings(words);
            }
        }
    });

    let pose_live = Arc::clone(&live);
    let pose_stop = Arc::clone(&stop);
    let pose = thread::spawn(move || {
        let mut i = 0_u64;
        while !pose_stop.load(Ordering::Acquire) {
            let phase = i as f32 * 0.018;
            let (s, c) = phase.sin_cos();
            let _ = pose_live.pose.publish(b::HeadPose {
                quat_xyzw: [0., 0., s, c],
                pos_xyz_m: [0.1 * s, 0.05 * c, 0.],
                timestamp_ns: qpc_ns(),
                flags: 3,
            });
            i = i.wrapping_add(1);
            thread::sleep(Duration::from_micros(2_500));
        }
    });

    let all = packet(&[1; OBJECTS]);
    let few = packet(&[1; 16]);
    let beds = packet(&b::BedChannel::BED_8144.map(|ch| ch as u32));
    let mut tap = telemetry::Control::objects(false).producer();
    let mut out = [0_f32; FRAMES * 2];
    let mut probe = Probe::new();
    let mut full = 0usize;
    let mut switches = 0usize;
    let mut previous_target = None;
    // Probe::report has a fixed BLOCKS contract (1_000..BLOCKS full blocks)
    // shared with the renderer integration test. Keep the concurrent
    // control/pose run at the same measured length and vary object count
    // periodically so its p99.9, full-block count, and wait bitmap stay valid.
    for i in 0..(WARMUP + BLOCKS) {
        let (count, pcm) = if i % 16 == 0 {
            (16, few.as_slice())
        } else {
            (OBJECTS, all.as_slice())
        };
        let sources = [(0, count, pcm, 1), (1, 17, beds.as_slice(), 1)];
        let target = [0, 16, 64][(i / 23) % 3];
        control_tx.send(target).unwrap();
        if i >= WARMUP {
            full += usize::from(count == OBJECTS);
            if previous_target
                .replace(target)
                .is_some_and(|old| old != target)
            {
                switches += 1;
            }
        }
        probe.measure(i, 1, || {
            stage
                .process(i as u64, &sources, &mut tap, true, None, &mut out)
                .unwrap();
        });
        assert!(out.iter().all(|x| x.is_finite()));
    }
    stop.store(true, Ordering::Release);
    drop(control_tx);
    control.join().unwrap();
    pose.join().unwrap();
    let metrics = live.metrics.read().unwrap();
    assert!(
        metrics[4] != 0,
        "the concurrent pose writer never published a sample"
    );
    probe.report("croksor-stage-g8-concurrent", full, switches, 0);
}

#[test]
fn stage_preserves_requested_k_during_migration_for_all_transport_versions() {
    let dynamic = packet(&[1; OBJECTS]);
    let beds = packet(&b::BedChannel::BED_8144.map(|ch| ch as u32));
    let sources = [
        (0, OBJECTS, dynamic.as_slice(), 1),
        (1, 17, beds.as_slice(), 1),
    ];
    for version in [1, 2, 3] {
        let mut cfg = profile_config(null(), TRACKING);
        cfg.base.base.version = version;
        cfg.base.base.size = match version {
            1 => size_of::<NativeBinauralConfig>(),
            2 => size_of::<NativeBinauralConfigV2>(),
            _ => size_of::<NativeBinauralConfigV3>(),
        } as u32;
        // SAFETY: all three versions use the same repr(C) prefix, no strings.
        let mut stage = unsafe { Stage::new(std::ptr::from_ref(&cfg).cast(), false) }.unwrap();
        stage.ingest.enable_unified();
        let mut tap = telemetry::Control::objects(false).producer();
        let mut out = [0.; 2 * FRAMES];
        let mut seq = 0;
        let mut render = |mode: u32, target: u32| {
            let request = NativeBinauralConfig {
                mode,
                max_direct: target,
                ..config_for_stage()
            };
            // SAFETY: same scalar v1 edit for both transports, with no borrowed paths.
            let words = unsafe { stage.live.prepare_settings(&request) }.unwrap();
            stage.live.publish_settings(words);
            stage
                .process(seq, &sources, &mut tap, true, None, &mut out)
                .unwrap();
            seq += 1;
            let metrics = stage.live.metrics.read().unwrap();
            assert_eq!(stage.live.settings.read().unwrap()[2], u64::from(target));
            assert_eq!(stage.last[2], u64::from(target));
            assert!(out.iter().all(|x| x.is_finite()));
            metrics[0] as u32
        };
        assert_eq!(render(1, 16), 16);
        // Neither the tracked target nor each repeated publication may
        // restart a transition. It must converge at the transport cadence.
        let mut active = 16_u32;
        for target in [0, 16, 64, 0, 16] {
            for _ in 0..32 {
                let next = render(1, target);
                assert!(active.abs_diff(next) <= 2);
                assert!(next.abs_diff(target) < active.abs_diff(target));
                active = next;
                if active == target {
                    break;
                }
            }
            assert_eq!(active, target);
            assert_eq!(render(1, target), target);
        }
        assert_eq!(render(1, 64), 18);
        assert_eq!(render(1, 0), 16);
        for _ in 0..4 {
            render(0, 0);
        }
        // After crossfeed has retired the hybrid engine, no previous object
        // history remains. The shared renderer-owned budget still admits a
        // new target at most two seats per 480-frame callback, regardless of
        // whether tracking is enabled or a mode is being reactivated.
        assert_eq!(render(0, 64), 0);
        active = 0;
        for _ in 0..32 {
            let next = render(1, 64);
            assert!(active.abs_diff(next) <= 2);
            assert!(next.abs_diff(64) < active.abs_diff(64));
            active = next;
            if active == 64 {
                break;
            }
        }
        assert_eq!(active, 64);
    }
}

// With MERULA_G8_K_CSV and MERULA_G8_CPU set, this collects a fresh
// processor-pinned trace of the complete timed Stage. The comparison keeps
// the input, pose cadence and all filters identical and varies K admission only.
#[cfg(windows)]
#[test]
#[ignore = "Separate single-CPU K-edit diagnostic, run with --ignored --nocapture"]
fn g8_timed_k_edit_comparison() {
    use probe::timing::{Clock, PERIOD_NS};
    use std::io::BufWriter;

    let mut file = std::env::var_os("MERULA_G8_K_CSV")
        .map(|path| BufWriter::new(fs::File::create_new(path).expect("choose a fresh K trace")));
    let cpu = file.as_ref().map(|_| {
        std::env::var("MERULA_G8_CPU")
            .expect("set MERULA_G8_CPU")
            .parse()
            .unwrap()
    });
    if let Some(f) = file.as_mut() {
        writeln!(f, "batched,block,target_k,active_direct,elapsed_ns,thread_cycles,late_start_ns,missed_period").unwrap();
    }
    let dynamic = packet(&[1; OBJECTS]);
    let beds = packet(&b::BedChannel::BED_8144.map(|ch| ch as u32));
    let sources = [
        (0, OBJECTS, dynamic.as_slice(), 1),
        (1, 17, beds.as_slice(), 1),
    ];
    // 48 packets allow even a 64→0 edit to finish all 60ms handoffs.
    const DWELL: usize = 48;
    const WARM: usize = 3 * DWELL;
    let blocks = if cpu.is_some() { BLOCKS } else { WARM * 2 };
    for batched in [false, true] {
        let cfg = profile_config(null(), TRACKING);
        // SAFETY: the complete v3 configuration remains valid through construction.
        let mut stage = unsafe { Stage::new(std::ptr::from_ref(&cfg).cast(), false) }.unwrap();
        stage.ingest.enable_unified();
        let mut tap = telemetry::Control::objects(false).producer();
        let mut out = [0.; FRAMES * 2];
        let mut trace = Vec::with_capacity(blocks);
        let mut clock = Clock::new(cpu);
        for i in 0..WARM + blocks {
            let target = [0, 16, 64][(i / DWELL) % 3];
            if i.is_multiple_of(DWELL) {
                let request = NativeBinauralConfig {
                    max_direct: target,
                    ..config_for_stage()
                };
                // SAFETY: the request holds no borrowed strings.
                let words = unsafe { stage.live.prepare_settings(&request) }.unwrap();
                stage.live.publish_settings(words);
            }
            let (s, c) = (i as f32 * 0.012).sin_cos();
            let sample = clock.measure(|| {
                assert!(stage.live.pose.publish(b::HeadPose {
                    quat_xyzw: [0., 0., s, c],
                    pos_xyz_m: [0.1 * s, 0.05 * c, 0.],
                    timestamp_ns: qpc_ns(),
                    flags: 3,
                }));
                stage
                    .process(i as u64, &sources, &mut tap, true, None, &mut out)
                    .unwrap();
            });
            let metrics = stage.live.metrics.read().unwrap();
            assert_eq!(metrics[0] + metrics[1], OBJECTS as u64);
            assert_eq!(metrics[2], 16);
            // Both diagnostic runs use the same renderer-owned K ramp.  Check
            // convergence at the end of each dwell rather than retaining the
            // pre-routing immediate-reference expectation.
            if i % DWELL == DWELL - 1 {
                assert_eq!(metrics[0], u64::from(target));
            }
            assert!(out.iter().all(|x| x.is_finite()));
            if i >= WARM {
                trace.push((target, metrics[0], sample));
            }
        }
        clock.finish();
        let mut cycles = Vec::with_capacity(blocks);
        let mut wall = Vec::with_capacity(blocks);
        let mut misses = 0;
        for (i, (target, active, sample)) in trace.into_iter().enumerate() {
            let missed = usize::from(sample.wall + sample.late >= PERIOD_NS);
            misses += missed;
            cycles.push(sample.cycles);
            wall.push(sample.wall);
            if let Some(f) = file.as_mut() {
                writeln!(
                    f,
                    "{batched},{i},{target},{active},{},{},{},{missed}",
                    sample.wall, sample.cycles, sample.late
                )
                .unwrap();
            }
        }
        wall.sort_unstable();
        cycles.sort_unstable();
        let p95 = (blocks * 95).div_ceil(100) - 1;
        let over = wall.iter().filter(|&&w| w >= PERIOD_NS).count();
        println!(
            "G8_K_CHANGE batched={batched} cpu={cpu:?} warmup={WARM} blocks={blocks} \
             p95_ns={} max_ns={} p95_cycles={} max_cycles={} ge_10ms={over} missed={misses}",
            wall[p95],
            wall[blocks - 1],
            cycles[p95],
            cycles[blocks - 1]
        );
        if let Some(f) = file.as_mut() {
            f.flush().unwrap();
            assert_eq!(misses, 0, "timed Stage missed a K-edit deadline");
        }
    }
}
