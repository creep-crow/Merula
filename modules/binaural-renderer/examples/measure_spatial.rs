//! Single-thread, silent spatial render benchmark. Generate input and update
//! the pose outside the measured interval. Keep validation and mixing inside.
//! By default run continuously. `--paced` schedules a block every 10 ms
//! and accounts for late starts separately. On Windows, `--paced --mmcss`
//! also requests the same thread class as the unified rendering worker.
use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, DecoderMode,
    HeadPose, ObjectSlice, SceneFrame, cartesian,
};
use std::{
    f64::consts::TAU,
    fs::File,
    hint::black_box,
    io::{BufWriter, Write},
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(windows)]
#[path = "support/mmcss.rs"]
mod mmcss;

const N: usize = 480;
const OBJECTS: usize = 160;
const WARM: usize = 256;
const PERIOD: Duration = Duration::from_millis(10);

// Optional instrumentation of this benchmark thread only. Cycles and wall
// time answer different questions. Variable CPU frequency prevents a single
// conversion factor between them. Neither counter belongs to the renderer.
#[cfg(windows)]
fn cycles() -> Option<u64> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn QueryThreadCycleTime(thread: *mut c_void, result: *mut u64) -> i32;
    }
    let mut count = 0;
    // SAFETY: caller is the measured thread. Its pseudo handle stays valid
    // throughout the query, which writes one u64 into live storage.
    let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut count) };
    (ok != 0).then_some(count)
}

#[cfg(not(windows))]
fn cycles() -> Option<u64> {
    None
}

fn main() {
    let mut options = std::env::args().skip(1);
    let mut cfg = BinauralConfig::default();
    let mut blocks = 2000usize;
    let mut moving = true;
    let mut rotate = true;
    let mut room = false;
    let mut trace = None;
    let mut paced = false;
    let mut mmcss = false;
    while let Some(arg) = options.next() {
        match arg.as_str() {
            "--blocks" => blocks = options.next().unwrap().parse().unwrap(),
            "--order" => cfg.hybrid.hoa_order = options.next().unwrap().parse().unwrap(),
            "--direct" => cfg.hybrid.max_direct_objects = options.next().unwrap().parse().unwrap(),
            "--sofa" => cfg.hybrid.sofa_path = Some(options.next().unwrap()),
            "--magls-pc" => cfg.hybrid.decoder = DecoderMode::MagLsPc,
            "--radius-mm" => {
                cfg.hybrid.head_radius_m = options.next().unwrap().parse::<f32>().unwrap() / 1000.
            }
            "--trace-csv" => trace = Some(options.next().unwrap()),
            "--paced" => paced = true,
            "--mmcss" => mmcss = true,
            "--no-dvf" => cfg.hybrid.near_field_dvf = false,
            "--static" => moving = false,
            "--fixed-head" => rotate = false,
            "--room" => room = true,
            _ => panic!("unexpected option {arg}"),
        }
    }
    assert!(blocks >= 100);
    assert!(!mmcss || paced, "--mmcss requires --paced");
    #[cfg(not(windows))]
    assert!(!mmcss, "--mmcss requires Windows");
    if !room {
        cfg.hybrid.externalization = 0.;
    }
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let startup = Instant::now();
    let mut engine = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    let init_ms = startup.elapsed().as_secs_f64() * 1000.;
    let mut seed = 0x5eed_cafeu32;
    let samples: Vec<[f32; N]> = (0..OBJECTS + BedChannel::BED_8144.len())
        .map(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed as i32 as f32 / i32::MAX as f32 * 0.01
            })
        })
        .collect();
    let beds = BedChannel::BED_8144
        .into_iter()
        .enumerate()
        .map(|(i, channel)| BedSlice {
            channel,
            pcm: &samples[OBJECTS + i],
        })
        .collect::<Vec<_>>();
    let mut objects = (0..OBJECTS)
        .map(|i| ObjectSlice {
            slot_id: i as u32,
            generation: 1,
            raw_xyz_m: [0.; 3],
            gain: 1.,
            pcm: &samples[i],
        })
        .collect::<Vec<_>>();
    let (mut left, mut right) = ([0.; N], [0.; N]);
    let mut ns = Vec::with_capacity(blocks);
    let mut history = Vec::with_capacity(blocks);
    let mut sum_sq = 0f64;
    let mut migrations = 0;
    let mut direct = [false; OBJECTS];
    let mut max_start_delay = 0_u64;
    let mut missed_periods = 0;
    #[cfg(windows)]
    let task = mmcss.then(mmcss::Task::register);
    let mut due = Instant::now();
    for tick in 0..WARM + blocks {
        let time = tick as f64 * 0.01;
        if moving || tick == 0 {
            for (i, obj) in objects.iter_mut().enumerate() {
                let angle = TAU * i as f64 / OBJECTS as f64;
                let trajectory = angle * 7. + time * (0.4 + (i % 7) as f64 * 0.08);
                obj.raw_xyz_m = cartesian(
                    angle + time * (0.5 + (i % 5) as f64 * 0.16),
                    0.94 * trajectory.sin(),
                    0.3 + 2. * (0.78 * trajectory).sin().abs(),
                );
                obj.gain = (0.7 + 0.3 * (time * 3. + angle * 3.).cos()) as f32;
            }
        }
        if rotate {
            let (s, c) = (0.35 * time.sin()).sin_cos();
            assert!(slot.publish(HeadPose {
                quat_xyzw: [0., 0., s as f32, c as f32],
                timestamp_ns: 1 + tick as u64 * 10_000_000,
                flags: 1,
                ..Default::default()
            }));
        }
        let scene = SceneFrame {
            frames: N,
            seq: tick as u64,
            objects: &objects,
            beds: &beds,
            lfe: None,
            discontinuity: false,
        };
        if paced && let Some(delay) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(delay);
        }
        let before = trace.as_ref().and_then(|_| cycles());
        let start = Instant::now();
        let result = engine.process_block(black_box(&scene), &mut left, &mut right);
        let elapsed = start.elapsed().as_nanos() as u64;
        let ticks = before.and_then(|b| cycles()?.checked_sub(b));
        result.unwrap();
        let late = if paced {
            // Keep the absolute timeline. Do not skip a block or rebase
            // after an overrun, even if several periods have elapsed.
            let delta = start.saturating_duration_since(due).as_nanos() as u64;
            due += PERIOD;
            delta
        } else {
            0
        };
        if tick >= WARM {
            if paced {
                max_start_delay = max_start_delay.max(late);
                missed_periods += usize::from(late + elapsed >= PERIOD.as_nanos() as u64);
            }
            ns.push(elapsed);
            let m = engine.metrics();
            // Verify the pose the engine actually consumed, after
            // stopping the timer. Publishing alone does not prove
            // that a turning-head run exercised the pose reader.
            assert_eq!(
                engine.pose_timestamp_ns(),
                if rotate {
                    1 + tick as u64 * 10_000_000
                } else {
                    0
                }
            );
            assert_eq!(
                m.active_direct_objects,
                cfg.hybrid.max_direct_objects as u32
            );
            assert_eq!(
                m.active_direct_objects + m.overflow_hoa_objects,
                OBJECTS as u32
            );
            assert_eq!(m.active_bed_channels, 16);
            let prior = migrations;
            for (i, old) in direct.iter_mut().enumerate() {
                let now = engine.is_direct_object(i as u32, 1);
                migrations += usize::from(tick > WARM && now != *old);
                *old = now;
            }
            if trace.is_some() {
                history.push((elapsed, ticks, migrations - prior, late));
            }
            for &x in left.iter().chain(&right) {
                assert!(x.is_finite());
                sum_sq += f64::from(x).powi(2);
            }
        }
    }
    #[cfg(windows)]
    if let Some(task) = task {
        task.revert();
    }
    assert!(sum_sq > 0.);
    if let Some(path) = trace {
        let mut f =
            BufWriter::new(File::create_new(path).expect("choose an unused output filename"));
        let extra = if paced { ",late_start_ns" } else { "" };
        writeln!(f, "block,elapsed_ns,thread_cycles,route_changes{extra}").unwrap();
        for (i, &(wall, count, changes, late)) in history.iter().enumerate() {
            let counter = count.map_or_else(String::new, |n| n.to_string());
            if paced {
                writeln!(f, "{i},{wall},{counter},{changes},{late}").unwrap();
            } else {
                writeln!(f, "{i},{wall},{counter},{changes}").unwrap();
            }
        }
        f.flush().unwrap();
    }
    if paced {
        println!(
            "paced=true mmcss={mmcss} max_late_start_ns={max_start_delay} missed_periods={missed_periods}"
        );
    }
    ns.sort_unstable();
    let mean = ns.iter().sum::<u64>() as f64 / blocks as f64 * 1e-6;
    let pct = |p: usize| ns[(p * blocks).div_ceil(1000) - 1] as f64 * 1e-6;
    let over = ns.iter().filter(|&&v| v >= 2_000_000).count();
    let misses = ns.iter().filter(|&&v| v >= 10_000_000).count();
    println!(
        "rate_hz=48000 frames={N} objects={OBJECTS} beds={} order={} direct={} moving={moving} rotate={rotate} room={room} warmup={WARM} blocks={blocks} migrations={migrations} seed=0x5eedcafe profile={} decoder={:?} radius_mm={:.2} dvf={} dtf_taps={}",
        beds.len(),
        cfg.hybrid.hoa_order,
        cfg.hybrid.max_direct_objects,
        if cfg.hybrid.sofa_path.is_some() {
            "custom"
        } else {
            "SADIE-H7"
        },
        cfg.hybrid.decoder,
        cfg.hybrid.head_radius_m * 1000.,
        cfg.hybrid.near_field_dvf,
        nsp_binaural::hrtf::TAPS
    );
    println!(
        "init_ms={init_ms:.2} mean_ms={mean:.6} p50_ms={:.6} p95_ms={:.6} p99_ms={:.6} p999_ms={:.6} max_ms={:.6} ge_2ms={over} ge_10ms={misses} rms={:.6}",
        pct(500),
        pct(950),
        pct(990),
        pct(999),
        pct(1000),
        (sum_sq / (blocks * 2 * N) as f64).sqrt()
    );
}
