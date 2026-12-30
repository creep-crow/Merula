//! Offline P2.5 fixtures. The oracle is a time-domain f64 convolution. A
//! response with only a few nonzero taps makes long traces feasible in CI.
//! For the ignored timing test, MERULA_NUPOLS_SCHEDULE selects continuous
//! (default), paced, or mmcss (Windows, paced). MERULA_NUPOLS_TRACE names
//! an optional new CSV file. Neither the tests nor the benchmark open devices.

use nsp_binaural::nupols::{MAX_CHANNELS, MAX_TAPS, Nupols, Schedule};
use std::time::{Duration, Instant};
#[path = "support/allocations.rs"]
mod allocations;
#[cfg(windows)]
#[path = "../examples/support/mmcss.rs"]
mod mmcss;

const PERIOD: usize = 480;
const CYCLE: usize = 61_440;

#[test]
fn canonical_schedule_is_selected_once_from_callback_size() {
    assert_eq!(Schedule::for_block(120), Schedule::FiveSmooth60);
    assert_eq!(Schedule::for_block(480).partitions(), (60, 480, 3840));
    assert_eq!(Schedule::for_block(512), Schedule::PowerOfTwo64);
    assert_eq!(Schedule::for_block(64).partitions(), (64, 512, 4096));
}

#[cfg(windows)]
mod affinity {
    use std::{env, ffi::c_void};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn GetCurrentProcessorNumber() -> u32;
        fn SetThreadAffinityMask(thread: *mut c_void, mask: usize) -> usize;
    }

    pub struct Guard {
        thread: *mut c_void,
        previous: usize,
        cpu: u32,
    }

    impl Guard {
        pub fn from_environment() -> Option<Self> {
            let cpu = env::var("MERULA_NUPOLS_CPU").ok()?.parse::<u32>().ok()?;
            let mask = 1_usize.checked_shl(cpu)?;
            // SAFETY: the pseudo-handle belongs to this benchmark thread and
            // SetThreadAffinityMask does not affect any other thread.
            let thread = unsafe { GetCurrentThread() };
            let previous = unsafe { SetThreadAffinityMask(thread, mask) };
            assert_ne!(previous, 0, "CPU {cpu} is unavailable");
            assert_eq!(unsafe { GetCurrentProcessorNumber() }, cpu);
            Some(Self {
                thread,
                previous,
                cpu,
            })
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: restore the mask captured from this thread at entry.
            let restored = unsafe { SetThreadAffinityMask(self.thread, self.previous) };
            if !std::thread::panicking() {
                assert_ne!(restored, 0, "failed to restore CPU affinity");
                assert_eq!(unsafe { GetCurrentProcessorNumber() }, self.cpu);
            }
        }
    }
}

fn noise(mut state: u32) -> impl FnMut() -> f32 {
    move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state as i32 as f32 / (1_u32 << 31) as f32
    }
}

fn oracle(input: &[Vec<f32>], ir: &[[Vec<f32>; 2]], frames: usize) -> Vec<[f64; 2]> {
    let mut reference = vec![[0.; 2]; frames];
    for (x, pair) in input.iter().zip(ir) {
        for (ear, h) in pair.iter().enumerate() {
            for (lag, &tap) in h.iter().enumerate() {
                if tap != 0. {
                    for (dst, &v) in reference[lag..].iter_mut().zip(x) {
                        dst[ear] += f64::from(v) * f64::from(tap);
                    }
                }
            }
        }
    }
    reference
}

fn check(actual: &[[f32; 2]], expected: &[[f64; 2]], tolerance: f64) {
    assert_eq!(actual.len(), expected.len());
    let mut peak = 0_f64;
    for (frame, (got, want)) in actual.iter().zip(expected).enumerate() {
        for ear in 0..2 {
            let error = (f64::from(got[ear]) - want[ear]).abs();
            peak = peak.max(error);
            assert!(
                error < tolerance,
                "frame={frame} ear={ear} got={got:?} want={want:?} error={error}"
            );
        }
    }
    eprintln!("frames={} max_abs_error={peak:.3e}", actual.len());
}

fn render(n: &mut Nupols, planes: &[Vec<f32>], sizes: &[usize]) -> Vec<[f32; 2]> {
    let mut result = vec![[f32::NAN; 2]; planes[0].len()];
    let mut at = 0;
    for &len in sizes.iter().cycle() {
        let end = (at + len).min(result.len());
        let inputs = planes.iter().map(|p| &p[at..end]).collect::<Vec<_>>();
        assert!(n.process(&inputs, &mut result[at..end]));
        at = end;
        if at == result.len() {
            break;
        }
    }
    result
}

#[test]
fn arbitrary_splits_reproduce_dense_nonuniform_mimo() {
    let mut sample = noise(1);
    let ir = [18_527, 1025, 8192].map(|length| {
        std::array::from_fn(|ear| {
            (0..length - 7 * ear)
                .map(|_| sample() * 0.015625)
                .collect::<Vec<_>>()
        })
    });
    let mut x = ir
        .iter()
        .map(|_| (0..521).map(|_| sample()).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let mut n = Nupols::new(&ir).unwrap();
    assert_eq!((n.channels(), n.tail_frames()), (3, 18_526));
    let frames = x[0].len() + n.tail_frames() + 128;
    let expected = oracle(&x, &ir, frames);
    for row in &mut x {
        row.resize(frames, 0.);
    }
    let whole = render(&mut n, &x, &[frames]);
    check(&whole, &expected, 2e-6);
    n.reset();
    let split = render(&mut n, &x, &[1, 63, 120, 127, 17, 480, 513, 4096]);
    assert_eq!(whole, split);
}

#[test]
fn sparse_16_to_2_covers_128_phases_and_drains_the_last_tap() {
    let mut sample = noise(123);
    let taps = CYCLE + 4433;
    let mut ir = vec![[vec![0.; taps], vec![0.; taps]]; 16];
    for pair in &mut ir {
        for filter in pair {
            for lag in [
                0,
                1,
                63,
                64,
                65,
                127,
                128,
                479,
                480,
                511,
                512,
                1023,
                1024,
                1025,
                1535,
                1536,
                4095,
                4096,
                8191,
                8192,
                8193,
                12287,
                12288,
                CYCLE - 1,
                CYCLE,
                taps - 1,
            ] {
                filter[lag] = sample() / 16.;
            }
        }
    }
    let mut x = ir
        .iter()
        .map(|_| (0..CYCLE * 2).map(|_| sample()).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let mut n = Nupols::new(&ir).unwrap();
    let frames = CYCLE * 2 + n.tail_frames() + 4096;
    let expected = oracle(&x, &ir, frames);
    for row in &mut x {
        row.resize(frames, 0.);
    }
    let actual = render(&mut n, &x, &[PERIOD]);
    check(&actual, &expected, 3e-6);
    assert!(actual[frames - 4096..].iter().all(|v| *v == [0.; 2]));
}

#[test]
fn dense_16_to_2_checks_each_phase_with_all_partitions_active() {
    // Use aperiodic input and an IR which extends into the 17th 4096-frame
    // range. After two scheduling cycles every delay slot has been written.
    // Check one sample in each callback by evaluating the full causal FIR
    // backwards in time, without using a DFT or the engine's partition map.
    const TAPS: usize = 65_537;
    let mut sample = noise(1);
    let ir = (0..16)
        .map(|_| std::array::from_fn(|_| (0..TAPS).map(|_| sample() * 0.001).collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let x = (0..16)
        .map(|_| (0..3 * CYCLE).map(|_| sample()).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let mut n = Nupols::new(&ir).unwrap();
    let rendered = render(&mut n, &x, &[PERIOD]);
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    for phase in 0..CYCLE / PERIOD {
        let frame = 2 * CYCLE + phase * PERIOD + (phase * 37) % PERIOD;
        let mut sum = [0_f64; 2];
        for (plane, pair) in x.iter().zip(&ir) {
            let past = &plane[frame + 1 - TAPS..=frame];
            for (&value, (&left, &right)) in past.iter().rev().zip(pair[0].iter().zip(&pair[1])) {
                sum[0] += f64::from(value) * f64::from(left);
                sum[1] += f64::from(value) * f64::from(right);
            }
        }
        actual.push(rendered[frame]);
        expected.push(sum);
    }
    assert_eq!(actual.len(), 128);
    check(&actual, &expected, 3.16e-6);
}

#[test]
fn silent_rows_resume_independently_and_keep_old_reflections() {
    let taps = 13_129;
    let mut ir = vec![[vec![0.; taps], vec![0.; taps]]; MAX_CHANNELS];
    let mut x = vec![vec![0.; 48_001]; MAX_CHANNELS];
    for (row, (pair, input)) in ir.iter_mut().zip(&mut x).enumerate() {
        pair[0][0] = (row + 1) as f32 / 32.;
        pair[1][64 + row] = -0.5;
        pair[0][1024 + row * 2] = 0.25;
        pair[1][8192 + row * 3] = 0.0625;
        pair[0][taps - 1] = -0.8125;
        input[row * 421] = 1.;
        input[26_901 + row * 131] = -1.;
    }
    let mut n = Nupols::new(&ir).unwrap();
    let actual = render(&mut n, &x, &[1, 120, 480]);
    check(&actual, &oracle(&x, &ir, x[0].len()), 1e-6);
}

#[test]
fn weak_normal_signals_survive_and_subnormals_are_flushed() {
    let mut ir = vec![0.; 8501];
    for i in [0, 80, 1278, 8500] {
        ir[i] = 0.25;
    }
    let mut n = Nupols::new(&[[ir, vec![]]]).unwrap();
    let tiny = 2_f32.powi(-120);
    let mut input = vec![0.; 10_000];
    input[0] = tiny;
    input[13] = f32::from_bits(1);
    let output = render(&mut n, &[input], &[120, 511]);
    for (i, pair) in output.iter().enumerate() {
        assert!(!pair[0].is_subnormal() && pair[1] == 0.);
        if [0, 80, 1278, 8500].contains(&i) {
            assert!((pair[0] / tiny - 0.25).abs() < 1e-6);
        } else {
            assert_eq!(pair[0], 0.);
        }
    }
}

#[test]
fn dense_jobs_and_partial_resets_do_not_touch_the_heap() {
    let mut sample = noise(43);
    let ir = (0..4)
        .map(|_| std::array::from_fn(|_| (0..44_167).map(|_| sample() * 0.002).collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let mut n = Nupols::new(&ir).unwrap();
    let input = vec![vec![0.0625; PERIOD]; ir.len()];
    let mut output = vec![[0.; 2]; PERIOD];
    allocations::start();
    for i in 0..1024 {
        if i % 179 == 178 {
            n.reset();
        }
        assert!(n.process_planar(&input, &mut output));
    }
    allocations::assert_none();
}

#[test]
fn each_tier_starts_on_the_requested_sample() {
    for lag in [0, 1, 63, 64, 1023, 1024, 8191, 8192, 8193, 12288, 65536] {
        let mut h = vec![0.; lag + 1];
        h[lag] = 1.;
        let mut filter = Nupols::new(&[[h, vec![]]]).unwrap();
        let mut x = vec![0.; lag + 4096 + 1];
        x[0] = 1.;
        let y = render(&mut filter, &[x], &[1, 120, 480, 999]);
        for (i, pair) in y.into_iter().enumerate() {
            let target = if i == lag { 1. } else { 0. };
            assert!(
                (pair[0] - target).abs() < 1e-6 && pair[1] == 0.,
                "lag={lag} i={i} got={pair:?}"
            );
        }
    }
}

#[test]
fn reset_mid_job_and_invalid_input_cannot_replay_stale_audio() {
    let mut sample = noise(77);
    let ir = [[vec![0.003; 20_000], vec![-0.002; 16_777]]];
    let mut n = Nupols::new(&ir).unwrap();
    let pcm = [(0..27_321).map(|_| sample()).collect::<Vec<_>>()];
    let baseline = render(&mut n, &pcm, &[120]);
    n.reset();
    let mut got = vec![[0.; 2]; pcm[0].len()];
    let cut = 13_279;
    assert!(n.process_planar(&pcm, &mut got[..cut]));
    let mut sentinel = [[9.; 2]; 2];
    for v in [f32::INFINITY, f32::NAN, f32::MAX] {
        assert!(!n.process(&[&[0.5, v]], &mut sentinel));
    }
    assert!(!n.process(&[&[0.]], &mut sentinel));
    assert!(!n.process(&[], &mut sentinel));
    for v in [f32::INFINITY, f32::NAN, f32::MAX] {
        assert!(!n.process_planar(&[vec![0.5, v]], &mut sentinel));
    }
    assert!(!n.process_planar(&[vec![0.]], &mut sentinel));
    assert!(!n.process_planar(&[], &mut sentinel));
    assert_eq!(sentinel, [[9.; 2]; 2]);
    assert!(n.process(&[&pcm[0][cut..]], &mut got[cut..]));
    assert_eq!(got, baseline);
    n.reset();
    assert_eq!(
        render(&mut n, &[vec![0.; 31_123]], &[127]),
        vec![[0.; 2]; 31_123]
    );
}

#[test]
fn rejects_unbounded_responses() {
    assert!(Nupols::new(&[]).is_err());
    assert!(Nupols::new(&[[vec![], vec![]]]).is_err());
    assert!(Nupols::new(&[[vec![f32::NAN], vec![]]]).is_err());
    assert!(Nupols::new(&[[vec![0.0; MAX_TAPS + 1], vec![]]]).is_err());
    assert!(Nupols::new(&vec![[vec![1.0], vec![1.0]]; MAX_CHANNELS + 1]).is_err());
}

#[test]
#[ignore = "diagnostic timing; run alone on the target machine"]
fn realtime_deadlines() {
    #[cfg(windows)]
    let _affinity = affinity::Guard::from_environment();
    let schedule = std::env::var("MERULA_NUPOLS_SCHEDULE").unwrap_or_else(|_| "continuous".into());
    let paced = match schedule.as_str() {
        "continuous" => false,
        "paced" => true,
        "mmcss" if cfg!(windows) => true,
        _ => panic!("unsupported scheduling mode {schedule}"),
    };
    let mut sample = noise(1);
    let ir = (0..16)
        .map(|_| std::array::from_fn(|_| (0..65_537).map(|_| sample() * 0.001).collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let mut n = Nupols::new(&ir).unwrap();
    let inputs = (0..16)
        .map(|_| (0..PERIOD).map(|_| sample()).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let mut output = vec![[0.; 2]; PERIOD];
    const RUN: usize = 4096;
    const WARM: usize = 256;
    let mut samples = Vec::with_capacity(RUN);
    let mut starts = Vec::with_capacity(RUN);
    let mut checksum = 0.;
    #[cfg(windows)]
    let task = (schedule == "mmcss").then(mmcss::Task::register);
    let mut due = Instant::now();
    for i in 0..WARM + RUN {
        if paced && let Some(gap) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(gap);
        }
        let t = Instant::now();
        assert!(n.process_planar(&inputs, &mut output));
        let elapsed = t.elapsed().as_secs_f64() * 1e3;
        if i >= WARM {
            samples.push(elapsed);
            starts.push(if paced {
                t.saturating_duration_since(due).as_secs_f64() * 1e3
            } else {
                0.
            });
            let index = i - WARM;
            checksum += f64::from(output[index % PERIOD][index % 2]);
        }
        if paced {
            due += Duration::from_millis(10);
        }
    }
    #[cfg(windows)]
    if let Some(task) = task {
        task.revert();
    }
    assert!(checksum.is_finite() && checksum != 0.);
    let late = samples.iter().filter(|&&v| v >= 10.).count();
    let missed = samples
        .iter()
        .zip(&starts)
        .filter(|&(&v, &delay)| v + delay >= 10.)
        .count();
    let max_start = starts.iter().copied().fold(0., f64::max);
    let worst = samples
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap()
        .0;
    // Separate repeatable schedule pressure from individual wall-clock
    // outliers. Each phase is represented by exactly 32 measured periods.
    let phases = CYCLE / PERIOD;
    let mut medians = Vec::with_capacity(phases);
    for phase in 0..phases {
        let mut times = samples
            .iter()
            .copied()
            .skip(phase)
            .step_by(phases)
            .collect::<Vec<_>>();
        assert_eq!(times.len(), RUN / phases);
        times.sort_unstable_by(f64::total_cmp);
        medians.push((times[times.len() / 2 - 1] + times[times.len() / 2]) * 0.5);
    }
    let max_phase = medians
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap()
        .0;
    let min_median = medians.iter().copied().fold(f64::INFINITY, f64::min);
    eprintln!(
        "NUPOLS_PHASES count={phases} passes={} min_median_ms={min_median:.6} max_median_ms={:.6} heaviest_phase={max_phase} worst_phase_median_ms={:.6}",
        RUN / phases,
        medians[max_phase],
        medians[worst % phases]
    );
    if let Some(path) = std::env::var_os("MERULA_NUPOLS_TRACE") {
        use std::io::Write;
        let mut out = std::io::BufWriter::new(std::fs::File::create_new(path).unwrap());
        writeln!(out, "block,phase,elapsed_ms,phase_median_ms,start_delay_ms").unwrap();
        for (i, ms) in samples.iter().enumerate() {
            let phase = i % phases;
            writeln!(
                out,
                "{i},{phase},{ms:.6},{:.6},{:.6}",
                medians[phase], starts[i]
            )
            .unwrap();
        }
        out.flush().unwrap();
    }
    samples.sort_unstable_by(f64::total_cmp);
    let p999 = samples[(RUN * 999).div_ceil(1000) - 1];
    let peak = samples[RUN - 1];
    let mean = samples.iter().sum::<f64>() / RUN as f64;
    eprintln!(
        "NUPOLS inputs=16 taps=65537 period=480 sample_rate=48000 warmup={WARM} blocks={RUN} mean_ms={mean:.6} p999_ms={p999:.6} ratio={:.3} max_ms={peak:.6} worst_phase={} slack_ms={:.6} late_blocks={late} checksum={checksum:.6} schedule={schedule} max_start_delay_ms={max_start:.6} missed_periods={missed}",
        p999 / mean,
        worst % phases,
        10. - peak
    );
    assert_eq!(late, 0, "10 ms process deadline exceeded");
    assert_eq!(missed, 0, "10 ms period exceeded including late start");
}

#[test]
#[ignore = "diagnostic timing; run alone on the target machine"]
fn tracked_slice_deadlines_120_frames() {
    #[cfg(windows)]
    let _affinity = affinity::Guard::from_environment();

    const STEP: usize = 120;
    const WARM: usize = 64;
    const RUN: usize = 1024;
    let mut sample = noise(0x51a7_2201);
    let ir = (0..16)
        .map(|_| std::array::from_fn(|_| (0..16_385).map(|_| sample() * 0.001).collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let mut n = Nupols::new(&ir).unwrap();
    let inputs = (0..16)
        .map(|_| (0..STEP).map(|_| sample()).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let mut output = vec![[0.; 2]; STEP];
    let mut samples = Vec::with_capacity(RUN);
    let mut checksum = 0_f64;
    for block in 0..WARM + RUN {
        let started = Instant::now();
        assert!(n.process_planar(&inputs, &mut output));
        if block >= WARM {
            samples.push(started.elapsed().as_secs_f64() * 1e3);
            checksum += f64::from(output[block % STEP][block & 1]);
        }
    }
    samples.sort_unstable_by(f64::total_cmp);
    let mean = samples.iter().sum::<f64>() / RUN as f64;
    let p999 = samples[(RUN * 999).div_ceil(1000) - 1];
    let max = samples[RUN - 1];
    eprintln!(
        "NUPOLS_TRACKED_SLICE frames={STEP} blocks={RUN} mean_ms={mean:.6} p999_ms={p999:.6} max_ms={max:.6} checksum={checksum:.6} cpu={:?}",
        std::env::var("MERULA_NUPOLS_CPU").ok()
    );
    assert!(checksum.is_finite() && checksum != 0.);
    assert!(p999 < 2.5, "120-frame slice exceeded its 2.5 ms deadline");
}
