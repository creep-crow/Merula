//! Single-thread, silent spatial render benchmark. Generate input and update
//! the pose outside the measured interval. Keep validation and mixing inside.
use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, HeadPose,
    ObjectSlice, SceneFrame, cartesian,
};
use std::{f64::consts::TAU, hint::black_box, sync::Arc, time::Instant};

const N: usize = 480;
const OBJECTS: usize = 160;
const WARM: usize = 256;

fn main() {
    let mut options = std::env::args().skip(1);
    let mut cfg = BinauralConfig::default();
    let mut blocks = 2000usize;
    let mut moving = true;
    let mut rotate = true;
    let mut room = false;
    while let Some(arg) = options.next() {
        match arg.as_str() {
            "--blocks" => blocks = options.next().unwrap().parse().unwrap(),
            "--order" => cfg.hybrid.hoa_order = options.next().unwrap().parse().unwrap(),
            "--direct" => cfg.hybrid.max_direct_objects = options.next().unwrap().parse().unwrap(),
            "--sofa" => cfg.hybrid.sofa_path = Some(options.next().unwrap()),
            "--static" => moving = false,
            "--fixed-head" => rotate = false,
            "--room" => room = true,
            _ => panic!("unexpected option {arg}"),
        }
    }
    assert!(blocks >= 100);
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
    let mut sum_sq = 0f64;
    let mut migrations = 0;
    let mut direct = [false; OBJECTS];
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
        let start = Instant::now();
        let result = engine.process_block(black_box(&scene), &mut left, &mut right);
        let elapsed = start.elapsed().as_nanos() as u64;
        result.unwrap();
        if tick >= WARM {
            ns.push(elapsed);
            let m = engine.metrics();
            assert_eq!(
                m.active_direct_objects,
                cfg.hybrid.max_direct_objects as u32
            );
            assert_eq!(
                m.active_direct_objects + m.overflow_hoa_objects,
                OBJECTS as u32
            );
            assert_eq!(m.active_bed_channels, 16);
            for (i, old) in direct.iter_mut().enumerate() {
                let now = engine.is_direct_object(i as u32, 1);
                migrations += usize::from(tick > WARM && now != *old);
                *old = now;
            }
            for &x in left.iter().chain(&right) {
                assert!(x.is_finite());
                sum_sq += f64::from(x).powi(2);
            }
        }
    }
    assert!(sum_sq > 0.);
    ns.sort_unstable();
    let mean = ns.iter().sum::<u64>() as f64 / blocks as f64 * 1e-6;
    let pct = |p: usize| ns[(p * blocks).div_ceil(1000) - 1] as f64 * 1e-6;
    let over = ns.iter().filter(|&&v| v >= 2_000_000).count();
    let misses = ns.iter().filter(|&&v| v >= 10_000_000).count();
    println!(
        "rate_hz=48000 frames={N} objects={OBJECTS} beds=17 order={} direct={} moving={moving} rotate={rotate} room={room} warmup={WARM} blocks={blocks} migrations={migrations} seed=0x5eedcafe",
        cfg.hybrid.hoa_order, cfg.hybrid.max_direct_objects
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
