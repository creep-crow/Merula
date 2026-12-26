use nsp_binaural::*;
use rustfft::{FftPlanner, num_complex::Complex32 as C};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    f32::consts::TAU,
    sync::Arc,
};

struct Count;
thread_local! {static COUNT:Cell<Option<(usize,usize)>>=const{Cell::new(None)};}
#[global_allocator]
static GLOBAL: Count = Count;
// SAFETY: All memory operations are forwarded unchanged to System.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        COUNT.with(|v| {
            if let Some((a, d)) = v.get() {
                v.set(Some((a + 1, d)))
            }
        });
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        COUNT.with(|v| {
            if let Some((a, d)) = v.get() {
                v.set(Some((a, d + 1)))
            }
        });
        unsafe { System.dealloc(p, l) }
    }
}
fn dry(n: usize) -> BinauralConfig {
    let mut c = BinauralConfig {
        block_frames: n,
        equal_loudness_match: false,
        ..Default::default()
    };
    c.hybrid.externalization = 0.;
    c
}
fn engine(c: BinauralConfig) -> BinauralEngine {
    BinauralEngine::new(c, Arc::default()).unwrap()
}
fn obj(pcm: &[f32], angle: f32) -> ObjectSlice<'_> {
    ObjectSlice {
        slot_id: 0,
        generation: 1,
        raw_xyz_m: cartesian(angle as f64, 0., 1.),
        gain: 1.,
        pcm,
    }
}
fn frame<'a>(n: usize, objects: &'a [ObjectSlice<'a>], beds: &'a [BedSlice<'a>]) -> SceneFrame<'a> {
    SceneFrame {
        seq: 0,
        frames: n,
        discontinuity: false,
        objects,
        beds,
        lfe: None,
    }
}
fn yaw(a: f32) -> HeadPose {
    HeadPose {
        quat_xyzw: [0., 0., (a / 2.).sin(), (a / 2.).cos()],
        flags: 1,
        ..Default::default()
    }
}
fn render(e: &mut BinauralEngine, f: &SceneFrame) -> Vec<[f32; 2]> {
    let mut l = vec![0.; f.frames];
    let mut r = l.clone();
    e.process_block(f, &mut l, &mut r).unwrap();
    l.into_iter().zip(r).map(|(a, b)| [a, b]).collect()
}
#[test]
fn t1_axes_rotation_and_ambix() {
    for axis in 0..3 {
        for sign in [-1., 1.] {
            let mut xyz = [0.; 3];
            xyz[axis] = sign * 2.;
            let [a, e, r] = spherical(xyz);
            assert_eq!(r, 2.);
            for (x, y) in cartesian(a, e, r).into_iter().zip(xyz) {
                assert!((x - y).abs() < 1e-6);
            }
            let sh = hoa_bus::encode(a as f32, e as f32, 4);
            for (x, y) in sh[1..4].iter().zip([-xyz[0], xyz[1], -xyz[2]]) {
                assert!((*x as f64 - y / 2.).abs() < 1e-6);
            }
            for n in 0..=4usize {
                let scale = hoa_bus::n3d_scale(n as u8);
                let power = sh[n * n..(n + 1) * (n + 1)]
                    .iter()
                    .map(|x| (x * scale).powi(2))
                    .sum::<f32>();
                assert!((power - (2 * n + 1) as f32).abs() < 3e-6);
            }
        }
    }
    let a = spherical(yaw(TAU / 4.).relative([0., 0., -1.]))[0];
    assert!((a + std::f64::consts::FRAC_PI_2).abs() < 1e-6);
}
#[test]
fn t2_signed_routing_all_slots_and_beds() {
    const N: usize = 480;
    let mut e = engine(dry(N));
    let mut signals = vec![[0.; N]; 172];
    for (i, s) in signals.iter_mut().enumerate() {
        s[(i * 37) % 410] = if i % 2 == 0 { 0.5 } else { -0.5 };
    }
    let objects: Vec<_> = (0..160)
        .map(|i| ObjectSlice {
            slot_id: i as u32,
            ..obj(&signals[i], i as f32 * 0.13)
        })
        .collect();
    let beds: Vec<_> = BedChannel::BED_714
        .into_iter()
        .enumerate()
        .map(|(i, channel)| BedSlice {
            channel,
            pcm: &signals[160 + i],
        })
        .collect();
    let actual = render(&mut e, &frame(N, &objects, &beds));
    let mut reference = [[0f64; 2]; N];
    // Independent direct convolution of the two-tap analytic kernel with a cubic delay.
    for (i, s) in signals.iter().enumerate() {
        let impulse = s.iter().position(|x| *x != 0.).unwrap();
        if i == 163 {
            for ear in &mut reference[impulse] {
                *ear += s[impulse] as f64;
            }
            continue;
        }
        let xyz = if i < 160 {
            objects[i].raw_xyz_m
        } else {
            beds[i - 160].channel.direction()
        };
        let [a, h, _] = spherical(xyz).map(|x| x as f32);
        let side = a.sin() * h.cos();
        let itd = 48000. * 3. * 0.0875 * side / 343.;
        let shade = if i < 16 {
            0.25 * side + 0.04 * h.sin() + 0.025 * a.cos() * h.cos()
        } else {
            hoa_bus::project(a, h, 3)
        };
        for (ear, sign) in [1.0_f32, -1.0_f32].into_iter().enumerate() {
            let d = 1. + (-itd * sign).max(0.);
            let t = d.fract() as f64;
            for (j, c) in [0.70 + sign * shade * 0.65, -sign * shade * 0.2]
                .into_iter()
                .enumerate()
            {
                for k in -1..=2 {
                    let w: f64 = (-1..=2)
                        .filter(|x| *x != k)
                        .map(|x| (t - x as f64) / (k - x) as f64)
                        .product();
                    reference[impulse + j + (d as i32 + k) as usize][ear] +=
                        w * c as f64 * s[impulse] as f64;
                }
            }
        }
    }
    for (x, y) in actual.iter().flatten().zip(reference.iter().flatten()) {
        assert!((*x as f64 - y).abs() < 3.16e-6, "{x} != {y}");
    }
    assert_eq!(e.metrics().overflow_hoa_objects, 144);
    assert!(
        render(&mut e, &frame(N, &[], &[]))
            .iter()
            .flatten()
            .all(|v| *v == 0.)
    );
}
#[test]
fn t3_low_frequency_interaural_phase() {
    const N: usize = 4096;
    for budget in [0, 16] {
        let mut cfg = dry(N);
        cfg.hybrid.max_direct_objects = budget;
        let mut e = engine(cfg);
        for degrees in [-90f32, -60., -30., 30., 60., 90.] {
            let a = degrees.to_radians();
            for hz in [31.5, 63., 125., 250., 500., 1000., 1500.] {
                let w = TAU as f64 * hz / 48000.;
                let tone: Vec<_> = (0..N).map(|i| (i as f64 * w).sin() as f32).collect();
                e.reset();
                let y = render(&mut e, &frame(N, &[obj(&tone, a)], &[]));
                // Recover phase from the least squares sine/cosine fit, including non-integer cycles.
                let phase = |ear: usize| {
                    let (mut ss, mut cc, mut sc, mut ys, mut yc) = (0., 0., 0., 0., 0.);
                    for (i, x) in y.iter().enumerate().skip(128) {
                        let (s, c) = (i as f64 * w).sin_cos();
                        ss += s * s;
                        cc += c * c;
                        sc += s * c;
                        ys += x[ear] as f64 * s;
                        yc += x[ear] as f64 * c;
                    }
                    (yc * ss - ys * sc).atan2(ys * cc - yc * sc)
                };
                let expected = 3. * 0.0875 * a.sin() as f64 / 343.;
                let residual = phase(0) - phase(1) - expected * 48000. * w;
                let us = residual.sin().atan2(residual.cos()).abs() / w * 1e6 / 48000.;
                assert!(us < 20., "{degrees} {hz} {budget} {us} us");
            }
        }
    }
}
#[derive(Default)]
struct FixtureRoom([f32; 2]);
impl room::MeasuredRoom for FixtureRoom {
    fn tail_frames(&self) -> usize {
        1
    }
    fn reset(&mut self) {
        self.0 = [0.; 2];
    }
    fn process(&mut self, frames: &mut [[f32; 2]]) {
        for x in frames {
            let [a, b] = *x;
            *x = [0.83 * a + 0.25 * self.0[1], 0.83 * b + 0.25 * self.0[0]];
            self.0 = [a, b];
        }
    }
}
#[test]
fn t4_lfe_bypasses_pose_room_and_mode_fades() {
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut c = BinauralConfig::default();
    let mut e =
        BinauralEngine::with_room(c.clone(), slot.clone(), Some(Box::<FixtureRoom>::default()))
            .unwrap();
    for (mode_index, mode) in [
        BinauralMode::ReferenceCrossfeed,
        BinauralMode::DynamicHybridSpatial,
        BinauralMode::MeasuredControlRoomBrir,
    ]
    .into_iter()
    .enumerate()
    {
        c.mode = mode;
        assert!(e.update(&c));
        for i in 0..40 {
            slot.publish(yaw(TAU * i as f32 / 40.));
            let pcm: Vec<_> = (0..480)
                .map(|j| (TAU * 60. * (i * 480 + j) as f32 / 48000.).sin())
                .collect();
            let bed = [BedSlice {
                channel: BedChannel::LowFrequency,
                pcm: &pcm,
            }];
            let mut scene = frame(480, &[], if mode_index == 0 { &bed } else { &[] });
            if mode_index != 0 {
                scene.lfe = Some(&pcm);
            }
            for (x, y) in render(&mut e, &scene).iter().zip(pcm) {
                assert_eq!(*x, [y, y]);
            }
        }
    }
}
#[test]
fn t5_moving_multitone_no_boundary_dropouts() {
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut e = BinauralEngine::new(dry(480), slot.clone()).unwrap();
    let signal: Vec<_> = (0..480)
        .map(|i| {
            [1000., 4000., 8000.]
                .iter()
                .map(|hz| (TAU * hz * i as f32 / 48000.).sin() * 0.2)
                .sum()
        })
        .collect();
    let mut prev = [0.; 2];
    let mut power = 0.;
    for block in 0..200 {
        let az = TAU * block as f32 / 200.;
        for k in 0..4 {
            slot.publish(yaw((block * 4 + k) as f32 * TAU / 800. * 0.25));
        }
        let object = ObjectSlice {
            raw_xyz_m: cartesian(
                az.into(),
                (-30. + 90. * block as f64 / 199.).to_radians(),
                1.,
            ),
            ..obj(&signal, 0.)
        };
        let y = render(&mut e, &frame(480, &[object], &[]));
        let p = y.iter().flatten().map(|v| v * v).sum::<f32>();
        if block > 0 {
            assert!(p > 0.501 * power);
            for ear in 0..2 {
                assert!((y[0][ear] - prev[ear]).abs() < 0.36);
            }
        }
        prev = y[479];
        power = p;
    }
}
#[test]
fn t6_diffuse_spectral_power() {
    let mut planner = FftPlanner::new();
    let fft = planner.plan_fft_forward(480);
    let mut pcm = [0.; 480];
    pcm[0] = 1.;
    for k in [0, 16] {
        let mut c = dry(480);
        c.hybrid.max_direct_objects = k;
        let mut e = engine(c);
        let mut power = [0.; 21];
        for i in 0..128 {
            e.reset();
            let o = ObjectSlice {
                raw_xyz_m: cartesian(
                    i as f64 * 2.39996323,
                    (1. - (i as f64 + 0.5) / 64.).asin(),
                    1.,
                ),
                ..obj(&pcm, 0.)
            };
            let y = render(&mut e, &frame(480, &[o], &[]));
            for ear in 0..2 {
                let mut h: Vec<_> = y.iter().map(|x| C::new(x[ear], 0.)).collect();
                fft.process(&mut h);
                for (v, s) in power.iter_mut().zip(&h[20..=40]) {
                    *v += s.norm_sqr() / 128.;
                }
            }
        }
        for v in power {
            assert!((10. * v.log10()).abs() < 1.5);
        }
    }
}
#[test]
fn t7_minimum_phase_headphone_inverse_has_no_pre_echo() {
    let mut db = vec![0.; 2401];
    db[1148..1153].fill(-14.);
    db[260..340].fill(-10.);
    let ir = hptf::inverse(&db, 512).unwrap();
    let mut y = vec![0.; 4096];
    y[100..612].copy_from_slice(&ir);
    assert!(y[..100].iter().all(|x| *x == 0.) && ir[0] > 0.9);
    let mut spec: Vec<_> = y.into_iter().map(|x| C::new(x, 0.)).collect();
    FftPlanner::new().plan_fft_forward(4096).process(&mut spec);
    for x in spec {
        assert!(20. * x.norm().log10() <= 6.05);
    }
}
#[test]
fn t8_mode_levels_and_crossfade() {
    let mut cfg = BinauralConfig::default();
    let mut rng = 10u32;
    let mut engines = [
        BinauralMode::ReferenceCrossfeed,
        BinauralMode::DynamicHybridSpatial,
        BinauralMode::MeasuredControlRoomBrir,
        BinauralMode::ReferenceCrossfeed,
    ]
    .map(|mode| {
        cfg.mode = mode;
        BinauralEngine::with_room(
            cfg.clone(),
            Arc::default(),
            Some(Box::<FixtureRoom>::default()),
        )
        .unwrap()
    });
    let mut audio: [Vec<[f32; 2]>; 3] = Default::default();
    let mut memory = [0.; 16];
    for block in 0..200 {
        let signals: [[f32; 480]; 16] = std::array::from_fn(|ch| {
            std::array::from_fn(|_| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                memory[ch] = 0.86 * memory[ch] + (rng as i32 as f32 / i32::MAX as f32) * 0.023;
                memory[ch]
            })
        });
        let beds: Vec<_> = BedChannel::BED_714
            .iter()
            .enumerate()
            .map(|(i, c)| BedSlice {
                channel: *c,
                pcm: &signals[i],
            })
            .collect();
        let objects: Vec<_> = (0..4)
            .map(|i| ObjectSlice {
                slot_id: i as u32,
                ..obj(&signals[12 + i], i as f32)
            })
            .collect();
        let scene = frame(480, &objects, &beds);
        if block == 100 {
            cfg.mode = BinauralMode::DynamicHybridSpatial;
            assert!(engines[3].update(&cfg));
        }
        let results = engines.each_mut().map(|e| render(e, &scene));
        if block == 100 {
            for (i, ((r0, r1), r3)) in results[0]
                .iter()
                .zip(&results[1])
                .zip(&results[3])
                .take(256)
                .enumerate()
            {
                let a = 0.5 - 0.5 * (std::f32::consts::PI * (i + 1) as f32 / 256.).cos();
                for ((v0, v1), v3) in r0.iter().zip(r1).zip(r3) {
                    assert!((v3 - (v0 * (1. - a) + v1 * a)).abs() < 0.001);
                }
            }
        }
        if block >= 80 {
            for i in 0..3 {
                audio[i].extend(&results[i]);
            }
        }
    }
    let levels = audio.map(|x| metrics::integrated_lufs(&x));
    for x in levels {
        assert!((x - levels[0]).abs() < 0.5, "{levels:?}");
    }
}
#[test]
fn t9_zero_allocations_rejections_and_reset() {
    let mut c = BinauralConfig::default();
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut e = BinauralEngine::new(c.clone(), slot.clone()).unwrap();
    let x = [0.1; 480];
    let mut l = [0.; 480];
    let mut r = l;
    let objects = [obj(&x, 0.7)];
    let f = frame(480, &objects, &[]);
    e.process_block(&f, &mut l, &mut r).unwrap();
    COUNT.set(Some((0, 0)));
    for i in 0..200 {
        c.mode = if i % 2 == 0 {
            BinauralMode::ReferenceCrossfeed
        } else {
            BinauralMode::DynamicHybridSpatial
        };
        assert!(e.update(&c));
        slot.publish(yaw(i as f32 * 0.03));
        e.process_block(&f, &mut l, &mut r).unwrap();
        if i % 11 == 0 {
            e.reset();
        }
    }
    let counts = COUNT.replace(None);
    assert_eq!(counts, Some((0, 0)));
    e.reset();
    slot.publish(HeadPose::default());
    for bad in [f32::NAN, f32::INFINITY] {
        assert_eq!(
            e.process_block(&frame(480, &[obj(&[bad; 480], 0.)], &[]), &mut l, &mut r),
            Err(BinauralError::NonFiniteInput)
        );
    }
    assert_eq!(render(&mut e, &f), render(&mut engine(c), &f));
    e.reset();
    assert!(
        render(&mut e, &frame(480, &[], &[]))
            .iter()
            .flatten()
            .all(|x| *x == 0.)
    );
}
