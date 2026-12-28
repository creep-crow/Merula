//! Silent end-to-end renderer contracts. Only the test harness touches the
//! system allocator. Spectra, delays, sums, and decay estimates are measured
//! from public stereo output, independently of the renderer's private kernels.
//! Symmetry and idealized timing require the analytical reference. Tests
//! with a supplied SOFA still use that measured table. See phase1_scene.rs
//! for production H7 routing, asymmetric responses and the actual HOA bus.
use nsp_binaural::*;
use rustfft::{FftPlanner, num_complex::Complex64 as C};
use std::{
    f64::consts::{FRAC_PI_2, PI, TAU},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
#[path = "support/allocations.rs"]
mod allocations;

const FS: f64 = 48_000.;
const N: usize = 480;
const MODES: [BinauralMode; 3] = [
    BinauralMode::ReferenceCrossfeed,
    BinauralMode::DynamicHybridSpatial,
    BinauralMode::MeasuredControlRoomBrir,
];
const SOFA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
const MINUS_110_DB: f64 = 3.162_277_660_168_379e-6;

fn dry(n: usize, budget: usize) -> BinauralConfig {
    let mut cfg = BinauralConfig {
        block_frames: n,
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    };
    cfg.hybrid.max_direct_objects = budget;
    cfg.hybrid.externalization = 0.;
    cfg
}

fn profiled(n: usize, budget: usize) -> BinauralConfig {
    let mut cfg = dry(n, budget);
    cfg.hybrid.sofa_path = Some(SOFA.to_owned());
    cfg
}

fn engine(cfg: BinauralConfig) -> BinauralEngine {
    BinauralEngine::new(cfg, Arc::default()).unwrap()
}

fn obj(pcm: &[f32], az: f64, el: f64) -> ObjectSlice<'_> {
    ObjectSlice {
        slot_id: 0,
        generation: 1,
        raw_xyz_m: cartesian(az.to_radians(), el.to_radians(), 1.),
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

fn yaw(angle_rad: f64) -> HeadPose {
    let (s, c) = (0.5 * angle_rad).sin_cos();
    HeadPose {
        quat_xyzw: [0., 0., s as f32, c as f32],
        flags: 1,
        ..Default::default()
    }
}

fn render(engine: &mut BinauralEngine, scene: &SceneFrame<'_>) -> Vec<[f32; 2]> {
    let mut l = vec![f32::NAN; scene.frames];
    let mut r = l.clone();
    engine.process_block(scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    l.into_iter().zip(r).map(|(x, y)| [x, y]).collect()
}

fn impulse(engine: &mut BinauralEngine, xyz: [f64; 3]) -> Vec<[f32; 2]> {
    engine.reset();
    let mut x = [0.; N];
    x[0] = 1.;
    let o = ObjectSlice {
        raw_xyz_m: xyz,
        ..obj(&x, 0., 0.)
    };
    let y = render(engine, &frame(N, &[o], &[]));
    assert!(
        y.iter().flatten().any(|x| x.abs() > 1e-3),
        "Silent IR at {xyz:?}"
    );
    y
}

fn complete_impulse(engine: &mut BinauralEngine, xyz: [f64; 3]) -> Vec<[f32; 2]> {
    let mut y = impulse(engine, xyz);
    // The bilateral delay line can still feed a 256-tap decoder after
    // the object disappears. Observe its full duration, not just block 0.
    y.extend(render(engine, &frame(N, &[], &[])));
    y
}

fn assert_samples_close(x: &[[f32; 2]], y: &[[f32; 2]]) {
    assert_eq!(x.len(), y.len());
    let err = x
        .iter()
        .flatten()
        .zip(y.iter().flatten())
        .map(|(a, b)| (f64::from(*a) - f64::from(*b)).abs())
        .fold(0., f64::max);
    assert!(err < MINUS_110_DB, "peak sample error {err:e}");
}

fn sine(hz: f64, i: usize) -> f32 {
    (TAU * hz * i as f64 / FS).sin() as f32
}

fn db(amplitude: f64) -> f64 {
    20. * amplitude.log10()
}

fn spectrum(samples: impl Iterator<Item = f32>, nfft: usize) -> Vec<C> {
    let mut spectrum = vec![C::default(); nfft];
    for (bin, x) in spectrum.iter_mut().zip(samples) {
        bin.re = x.into();
    }
    FftPlanner::new()
        .plan_fft_forward(nfft)
        .process(&mut spectrum);
    spectrum.truncate(nfft / 2 + 1);
    spectrum
}

// Differentiate Legendre's explicit finite polynomial for P_n^|m|.
// This reference uses no recurrence or Condon-Shortley sign.
fn sn3d(n: usize, m: isize, az: f64, el: f64) -> f64 {
    let k = m.unsigned_abs();
    let factorial = |x: usize| (1..=x).product::<usize>() as f64;
    let polynomial = (0..=(n - k) / 2)
        .map(|j| {
            (-1_f64).powi(j as i32)
                * factorial(2 * n - 2 * j)
                * el.sin().powi((n - 2 * j - k) as i32)
                / (2_f64.powi(n as i32)
                    * factorial(j)
                    * factorial(n - j)
                    * factorial(n - 2 * j - k))
        })
        .sum::<f64>();
    let azimuth = k as f64 * az;
    let trig = if m < 0 { azimuth.sin() } else { azimuth.cos() };
    let scale = (if k == 0 { 1. } else { 2. } * factorial(n - k) / factorial(n + k)).sqrt();
    scale * trig * el.cos().powi(k as i32) * polynomial
}

#[test]
fn t1_windows_axes_and_all_off_axis_ambix_coefficients() {
    for (point, expected) in [
        ([0., 0., -2.], [0., 0., 2.]),
        ([-1., 0., 0.], [FRAC_PI_2, 0., 1.]),
        ([0., 1., 0.], [0., FRAC_PI_2, 1.]),
        ([0., -3., 0.], [0., -FRAC_PI_2, 3.]),
        ([0.5, 0., 0.], [-FRAC_PI_2, 0., 0.5]),
    ] {
        for (actual, target) in spherical(point).into_iter().zip(expected) {
            assert!((actual - target).abs() < 1e-12);
        }
    }
    for (az_deg, el_deg) in [
        (0_f64, 0_f64),
        (90., 0.),
        (180., 0.),
        (0., 90.),
        (0., -90.),
        (29., 37.),
        (-119., -42.),
        (162., -17.),
        (-14., 73.),
    ] {
        let (az, el) = (az_deg.to_radians(), el_deg.to_radians());
        let xyz = cartesian(az, el, 0.62);
        let [a, h, r] = spherical(xyz);
        assert!((r - 0.62).abs() < 1e-12 && (el - h).abs() < 1e-12 && (az - a).abs() < 1e-12);
        for order in 0usize..=4 {
            let channels = hoa_bus::encode(az as f32, el as f32, order as u8);
            for n in 0..=order {
                let scale = f64::from(hoa_bus::n3d_scale(n as u8));
                let norm = ((2 * n + 1) as f64).sqrt();
                assert!((scale - norm).abs() < 1e-6);
                for m in -(n as isize)..=n as isize {
                    let acn = (n * (n + 1)).checked_add_signed(m).unwrap();
                    let value = f64::from(channels[acn]);
                    let reference = sn3d(n, m, az, el);
                    assert!(
                        (value - reference).abs() < 1e-6,
                        "n={n} m={m} az={az_deg} el={el_deg} {value} vs {reference}"
                    );
                    assert!((value * scale / norm - reference).abs() < 1e-6);
                }
            }
            assert!(channels[(order + 1).pow(2)..].iter().all(|&c| c == 0.));
        }
    }
}

#[test]
fn t1_listener_translation_affects_objects_but_never_collapses_a_bed() {
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut tracked = BinauralEngine::new(dry(N, 1), slot.clone()).unwrap();
    let mut fixed = engine(dry(N, 1));
    let mut pose = HeadPose {
        // Cyclic permutation in right/front/up. Its inverse maps (r,f,u) to (f,u,r).
        quat_xyzw: [0.5; 4],
        pos_xyz_m: [1., 2., 3.],
        timestamp_ns: 1,
        flags: 3,
    };
    assert!(slot.publish(pose));
    assert_eq!(slot.try_load(), Some(pose));
    let xyz = [4., 5., -6.];
    let relative = [4., 3., -2.];
    assert_eq!(pose.relative(xyz), relative);
    let rotated = impulse(&mut tracked, xyz);
    assert_eq!(tracked.pose_timestamp_ns(), 1);
    assert_eq!(tracked.metrics_at(10_000_001).head_pose_age_us, 10_000);
    assert_eq!(tracked.metrics_at(0).head_pose_age_us, 0);
    pose.timestamp_ns = 2;
    assert!(slot.publish(pose));
    assert_eq!(
        tracked.pose_timestamp_ns(),
        1,
        "reported an unconsumed pose"
    );
    assert_samples_close(&rotated, &impulse(&mut fixed, relative));
    assert_ne!(rotated, impulse(&mut fixed, xyz));

    let mut x = [0.; N];
    x[0] = 1.;
    let mut identity = engine(dry(N, 0));
    for channel in [
        BedChannel::SideLeft,
        BedChannel::BottomBackRight,
        BedChannel::FrontCenter,
    ] {
        let bed = [BedSlice { channel, pcm: &x }];
        let render_bed = |e: &mut BinauralEngine| {
            e.reset();
            render(e, &frame(N, &[], &bed))
        };
        let translated = render_bed(&mut tracked);
        assert_eq!(tracked.pose_timestamp_ns(), 2);
        pose.flags = 1;
        assert!(slot.publish(pose));
        assert_samples_close(&translated, &render_bed(&mut tracked));
        assert_ne!(translated, render_bed(&mut identity));
        pose.flags = 3;
        assert!(slot.publish(pose));
    }
}

#[test]
fn t2_signed_160_object_and_17_bed_superposition_including_absent_voice_tails() {
    // Recover isolated unit responses using one slot. Shift and convolve those
    // responses independently in f64. No kernel constants or decoder calls.
    let mut direct = engine(dry(N, 1));
    let mut overflow = engine(dry(N, 0));
    let mut combined = engine(dry(N, 16));
    let mut reference = vec![[0_f64; 2]; 3 * N];
    let mut signals = vec![[0_f32; N]; 177];
    for (i, signal) in signals.iter_mut().enumerate() {
        let t = N - 1 - (i * 37) % N;
        signal[t] = if i % 2 == 0 { 0.125 } else { -0.125 };
    }
    let objects: Vec<_> = (0..160)
        .map(|i| ObjectSlice {
            slot_id: ((i * 37) % 160) as u32,
            gain: if i < 16 { 1.25 } else { 0.125 },
            ..obj(
                &signals[i],
                (i * 59 % 360) as f64 - 180.,
                (i * 23 % 121) as f64 - 60.,
            )
        })
        .collect();
    let beds: Vec<_> = BedChannel::BED_8144
        .into_iter()
        .enumerate()
        .map(|(i, channel)| {
            assert_eq!(channel as u32, 1 << (i + 1));
            BedSlice {
                channel,
                pcm: &signals[160 + i],
            }
        })
        .collect();
    let bed_angles: [(f64, f64); 17] = [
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
    ];
    for (i, x) in signals.iter().enumerate() {
        let t = x.iter().position(|x| *x != 0.).unwrap();
        if i == 163 {
            for ear in &mut reference[t] {
                *ear += f64::from(x[t]);
            }
            continue;
        }
        let (xyz, gain) = if i < 160 {
            (objects[i].raw_xyz_m, objects[i].gain)
        } else {
            let (az, el) = bed_angles[i - 160];
            (cartesian(az.to_radians(), el.to_radians(), 1.), 1.)
        };
        let response = complete_impulse(if i < 16 { &mut direct } else { &mut overflow }, xyz);
        for (h, out) in response.iter().zip(&mut reference[t..]) {
            for (v, sum) in h.iter().zip(out) {
                *sum += f64::from(*v) * f64::from(x[t]) * f64::from(gain);
            }
        }
    }
    let mut actual = render(&mut combined, &frame(N, &objects, &beds));
    let m = combined.metrics();
    assert_eq!(
        (
            m.active_direct_objects,
            m.overflow_hoa_objects,
            m.active_bed_channels
        ),
        (16, 144, 16)
    );
    let tail = combined.tail_frames();
    assert!((1..2 * N).contains(&tail));
    for _ in 0..2 {
        actual.extend(render(&mut combined, &frame(N, &[], &[])));
    }
    assert!(
        actual[N + tail..]
            .iter()
            .flatten()
            .all(|x| f64::from(x.abs()) < MINUS_110_DB)
    );
    assert!(reference[N..].iter().flatten().any(|x| x.abs() > 0.01));
    for (i, (a, b)) in actual
        .iter()
        .flatten()
        .zip(reference.iter().flatten())
        .enumerate()
    {
        assert!(
            (f64::from(*a) - b).abs() < MINUS_110_DB,
            "sample {}, ear {}: {a} vs {b}",
            i / 2,
            i % 2
        );
    }
    assert!(
        render(&mut combined, &frame(N, &[], &[]))
            .iter()
            .flatten()
            .all(|&x| f64::from(x.abs()) < MINUS_110_DB)
    );
}

#[test]
fn t2_top_k_hysteresis_is_by_slot_and_generation_not_input_order() {
    let mut e = engine(dry(N, 1));
    let pcm: [f32; N] = std::array::from_fn(|i| sine(800., i) * 0.1);
    let incumbent = ObjectSlice {
        slot_id: 79,
        generation: 12,
        ..obj(&pcm, 45., 0.)
    };
    let mut challenger = ObjectSlice {
        slot_id: 2,
        generation: 10,
        gain: 0.25,
        ..obj(&pcm, -45., 0.)
    };
    render(&mut e, &frame(N, &[incumbent, challenger], &[]));
    assert!(e.is_direct_object(79, 12));
    assert!(!e.is_direct_object(2, 10));
    assert!(!e.is_direct_object(79, 13));

    // A loud transient at 10 ms cannot break the 50 ms residence period.
    challenger.gain = 4.;
    for _ in 1..5 {
        render(&mut e, &frame(N, &[incumbent, challenger], &[]));
        assert!(e.is_direct_object(79, 12));
    }
    e.reset();
    challenger.gain = 0.25;
    render(&mut e, &frame(N, &[incumbent, challenger], &[]));

    // Equal range and frontness. A +1 dB challenger must not overcome
    // the +3 dB hold, even after the energy estimator has fully settled.
    challenger.gain = 10_f32.powf(1. / 20.);
    for _ in 0..40 {
        render(&mut e, &frame(N, &[challenger, incumbent], &[]));
        assert!(e.is_direct_object(79, 12));
        assert!(!e.is_direct_object(2, 10));
    }
    challenger.gain = 4.;
    for _ in 0..20 {
        render(&mut e, &frame(N, &[incumbent, challenger], &[]));
    }
    assert!(e.is_direct_object(2, 10));
    assert!(!e.is_direct_object(79, 12));

    // Reusing a slot for an unrelated generation must not inherit its
    // previous occupant's rank, envelope, or resident status.
    challenger.generation += 1;
    challenger.gain = 0.125;
    render(&mut e, &frame(N, &[incumbent, challenger], &[]));
    assert!(e.is_direct_object(79, 12));
    assert!(!e.is_direct_object(2, 10));
    assert!(!e.is_direct_object(2, 11));
    render(&mut e, &frame(N, &[], &[]));
    assert!(!e.is_direct_object(79, 12));
}

#[test]
fn t2_one_frame_generation_churn_matches_continuous_convolution() {
    // Recycle a single slot before any of its previous generations' delayed
    // samples arrive. Every pending output must be mixed exactly once.
    let mut e = engine(dry(1, 1));
    let mut reference = engine(dry(N, 1));
    let mut expected = vec![[0.; 2]; 2 * N + 256];
    let mut actual = Vec::with_capacity(expected.len());
    let directions = [(-65., -20.), (15., 10.), (70., 30.), (-135., 0.)];
    let h = directions.map(|(az, el)| complete_impulse(&mut reference, obj(&[], az, el).raw_xyz_m));
    for t in 0..256 {
        let j = t % directions.len();
        let (az, el) = directions[j];
        let x = [((t * 13) % 23) as f32 / 128. - 0.09];
        let object = ObjectSlice {
            generation: t as u64 + 1,
            ..obj(&x, az, el)
        };
        actual.extend(render(&mut e, &frame(1, &[object], &[])));
        for (out, ir) in expected[t..].iter_mut().zip(&h[j]) {
            out[0] += x[0] * ir[0];
            out[1] += x[0] * ir[1];
        }
    }
    for _ in 0..2 * N {
        actual.extend(render(&mut e, &frame(1, &[], &[])));
    }
    assert_samples_close(&actual, &expected);
}

// Project onto the sine/cosine basis by least squares. Frequencies need
// not be FFT bins, even 31.5 Hz fits without zero padding or phase wrapping.
fn fit_tone(y: &[[f32; 2]], hz: f64, skip: usize) -> [C; 2] {
    let (mut ss, mut cc, mut sc) = (0., 0., 0.);
    let mut xy = [C::default(); 2];
    for (i, frame) in y.iter().enumerate().skip(skip) {
        let (s, c) = (TAU * hz * i as f64 / FS).sin_cos();
        ss += s * s;
        cc += c * c;
        sc += s * c;
        for (acc, x) in xy.iter_mut().zip(frame) {
            *acc += C::new(s, c) * f64::from(*x);
        }
    }
    xy.map(|v| C::new(v.re * cc - v.im * sc, v.im * ss - v.re * sc) / (ss * cc - sc * sc))
}

fn phase_error_us(transfer: C, hz: f64, expected_s: f64) -> f64 {
    (transfer * C::from_polar(1., -TAU * hz * expected_s))
        .arg()
        .abs()
        * 1e6
        / (TAU * hz)
}

#[test]
fn t3_bass_itd_ild_median_plane_and_inter_path_consistency() {
    const LEN: usize = 4096;
    let mut direct = engine(dry(LEN, 1));
    let mut overflow = engine(dry(LEN, 0));
    for hz in [31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500.] {
        let tone: Vec<_> = (0..LEN).map(|i| sine(hz, i)).collect();
        for (az, el) in [
            (0., 0.),
            (0., 65.),
            (180., -35.),
            (180., 0.),
            (90., 90.),
            (-90., -90.),
            (-90., 0.),
            (90., 0.),
            (-60., 35.),
            (60., 35.),
            (-30., -25.),
            (30., -25.),
        ] {
            let o = [obj(&tone, az, el)];
            let side = az.to_radians().sin() * el.to_radians().cos();
            let [a, b] = [&mut direct, &mut overflow].map(|e| {
                e.reset();
                let y = render(e, &frame(LEN, &o, &[]));
                let [l, r] = fit_tone(&y, hz, 512);
                assert!(
                    l.norm().min(r.norm()) > 0.01,
                    "silent ear: az={az} el={el} hz={hz}"
                );
                let ratio = l / r;
                let ild = db(ratio.norm()).abs();
                if side.abs() < 1e-6 {
                    assert!(
                        ild < 0.01 && phase_error_us(ratio, hz, 0.) < 1.,
                        "median-plane bias az={az} el={el} hz={hz} ild={ild}"
                    );
                } else if hz <= 100. {
                    let expected = 3. * 0.0875 / 343. * side;
                    let error = phase_error_us(ratio, hz, expected);
                    assert!(
                        error < 20. && ild < 0.25,
                        "az={az} el={el} hz={hz} err={error}us ild={ild}"
                    );
                }
                ratio
            });
            let error = phase_error_us(a / b, hz, 0.);
            assert!(error < 20., "A/B az={az} el={el} hz={hz} err={error}us");
        }
    }
}

#[test]
fn t3_measured_fractional_itd_uses_both_onset_and_data_delay() {
    const LEN: usize = 4096;
    // The file has identical spectral shape at both ears, with an IR offset
    // of 14 samples and another 1.5 in Data.Delay. It is independent of
    // the analytic head model over the whole fine-structure band.
    for radius in [0.072, 0.0875, 0.105] {
        let mut cfg = profiled(LEN, 1);
        cfg.hybrid.head_radius_m = radius;
        let mut e = engine(cfg);
        for hz in [31.5, 40., 50., 63., 100., 250., 500., 1000., 1500.] {
            let x: Vec<_> = (0..LEN).map(|i| sine(hz, i)).collect();
            for sign in [-1., 1.] {
                e.reset();
                let y = render(&mut e, &frame(LEN, &[obj(&x, 90. * sign, 0.)], &[]));
                let [l, r] = fit_tone(&y, hz, 512);
                let expected = sign * 15.5 / FS * f64::from(radius) / 0.0875;
                let error = phase_error_us(l / r, hz, expected);
                assert!(
                    error < 20.,
                    "radius={radius} sign={sign} hz={hz} err={error}us"
                );
                assert!((db((l / r).norm()) - sign * db(7.)).abs() < 0.1);
            }
        }
    }
}

#[test]
fn t3_octave_pink_noise_itd_and_fractional_arrival_time() {
    let mut e = engine(profiled(N, 1));
    let ir = impulse(&mut e, [-1., 0., 0.]);
    // Zero-frequency group delay of a real FIR is its signed first
    // moment / DC gain. The common measured coloration cancels in DFEQ.
    for (ear, expected) in [(0, 48. - 7.75), (1, 48. + 7.75)] {
        let mass = ir.iter().map(|x| f64::from(x[ear])).sum::<f64>();
        let moment = ir
            .iter()
            .enumerate()
            .map(|(i, x)| i as f64 * f64::from(x[ear]))
            .sum::<f64>();
        assert!(
            (moment / mass - expected).abs() < 0.05,
            "ear {ear} arrival {} vs {expected}",
            moment / mass
        );
    }

    // Periodic pink noise at 4 Hz resolution: random phases, 1/f power
    // per bin, and a complete preceding period to settle every filter.
    const LEN: usize = N * 25;
    let mut rng = 17_u32;
    let ifft = FftPlanner::new().plan_fft_inverse(LEN);
    for center in [31.5, 40., 50., 63., 100., 250., 500., 1000.] {
        let lo = (center / 2_f64.sqrt() / 4.).ceil() as usize;
        let hi = (center * 2_f64.sqrt() / 4.).floor() as usize;
        assert!(hi - lo >= 4);
        let mut noise = vec![C::default(); LEN];
        for i in lo..=hi {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            noise[i] = C::from_polar(
                0.04 / (i as f64).sqrt(),
                TAU * f64::from(rng) / f64::from(u32::MAX),
            );
            noise[LEN - i] = noise[i].conj();
        }
        ifft.process(&mut noise);
        let pcm: Vec<_> = noise.iter().map(|x| x.re as f32).collect();
        for sign in [-1., 1.] {
            e.reset();
            let mut y = Vec::with_capacity(LEN);
            for block in pcm.chunks_exact(N).cycle().take(2 * LEN / N) {
                let output = render(&mut e, &frame(N, &[obj(block, sign * 90., 0.)], &[]));
                y.extend(output);
            }
            let [l, r] = [0, 1].map(|ear| spectrum(y[LEN..].iter().map(|x| x[ear]), LEN));
            for i in lo..=hi {
                let hz = i as f64 * 4.;
                let error = phase_error_us(l[i] / r[i], hz, sign * 15.5 / FS);
                assert!(
                    l[i].norm().min(r[i].norm()) > 0.1 && error < 20.,
                    "{center} Hz octave, {hz} Hz bin, ITD error {error} us"
                );
            }
        }
    }
}

// A stereo room with an audible, decaying train of crossed echoes. Keep a
// counter so inactive measured processing can be detected independently.
struct EchoRoom {
    history: Vec<[f32; 2]>,
    index: usize,
    calls: Arc<AtomicUsize>,
}
impl EchoRoom {
    fn new(calls: Arc<AtomicUsize>) -> Self {
        Self {
            history: vec![[0.; 2]; 1201],
            index: 0,
            calls,
        }
    }
}
impl room::MeasuredRoom for EchoRoom {
    fn tail_frames(&self) -> usize {
        self.history.len() * 17
    }
    fn reset(&mut self) {
        self.history.fill([0.; 2]);
        self.index = 0;
    }
    fn process(&mut self, frames: &mut [[f32; 2]]) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        for frame in frames {
            let [l, r] = self.history[self.index];
            let [x, y] = *frame;
            self.history[self.index] = [x + 0.5 * l, y + 0.5 * r];
            *frame = [x + 0.25 * r, y + 0.25 * l];
            self.index = (self.index + 1) % self.history.len();
        }
    }
}
fn room_engine(
    cfg: BinauralConfig,
    slot: Arc<AtomicHeadPoseSlot>,
    calls: Arc<AtomicUsize>,
) -> BinauralEngine {
    BinauralEngine::with_room(cfg, slot, Some(Box::new(EchoRoom::new(calls)))).unwrap()
}

#[test]
fn t4_lfe_gain_is_separate_from_profile_room_head_rotation_and_equal_power_fades() {
    let mut cfg = BinauralConfig {
        mode: MODES[0],
        ..BinauralConfig::reference()
    };
    cfg.hybrid.lfe_gain_db = 10.;
    cfg.brir.lfe_gain_db = -10.;
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut with = room_engine(cfg.clone(), slot.clone(), Arc::default());
    let mut without = room_engine(cfg.clone(), slot.clone(), Arc::default());
    let mut previous = 1.;
    for (mode, target) in [
        (MODES[0], 1.),
        (MODES[1], 10_f64.sqrt()),
        (MODES[2], 10_f64.sqrt().recip()),
        (MODES[0], 1.),
    ] {
        cfg.mode = mode;
        assert!(with.update(&cfg) && without.update(&cfg));
        for b in 0..5 {
            assert!(slot.publish(yaw(b as f64 * 0.16)));
            let pcm: [f32; N] = std::array::from_fn(|i| 0.18 * sine(60., b * N + i));
            let audio: [f32; N] = std::array::from_fn(|i| 0.1 * sine(800., b * N + i));
            let objects = [obj(&audio, 52., -23.)];
            let beds = [
                BedSlice {
                    channel: BedChannel::SideRight,
                    pcm: &audio,
                },
                BedSlice {
                    channel: BedChannel::LowFrequency,
                    pcm: &pcm,
                },
            ];
            let ref_y = render(&mut without, &frame(N, &objects, &beds[..1]));
            let mut f = frame(N, &objects, &beds[..1]);
            if b % 2 == 0 {
                f.lfe = Some(&pcm)
            } else {
                f.beds = &beds
            }
            let y = render(&mut with, &f);
            let (actual, baseline) = (with.metrics(), without.metrics());
            assert_eq!(actual.measured_ild_db, baseline.measured_ild_db);
            assert_eq!(actual.measured_ic, baseline.measured_ic);
            let product = |i: usize, j: usize| {
                ref_y
                    .iter()
                    .map(|x| f64::from(x[i]) * f64::from(x[j]))
                    .sum::<f64>()
            };
            let (ll, rr) = (product(0, 0), product(1, 1));
            let ild = 10. * (ll / rr).log10();
            let ic = product(0, 1) / (ll * rr).sqrt();
            assert!((f64::from(actual.measured_ild_db) - ild).abs() < 1e-5);
            assert!((f64::from(actual.measured_ic) - ic).abs() < 1e-6);
            assert!(ref_y.iter().flatten().any(|x| x.abs() > 1e-3));
            for i in 0..N {
                let t = ((b * N + i + 1) as f64 / 960.).min(1.);
                let gain = previous + (target - previous) * (FRAC_PI_2 * t).sin().powi(2);
                for ear in 0..2 {
                    let difference = f64::from(y[i][ear]) - f64::from(ref_y[i][ear]);
                    assert!(
                        (difference - gain * f64::from(pcm[i])).abs() < MINUS_110_DB,
                        "{mode:?} sample {} ear {ear} expected {gain}x dry LFE",
                        b * N + i
                    );
                }
            }
        }
        previous = target;
    }
}

#[test]
fn t4_lfe_gain_updates_are_continuous_and_unity_lfe_never_leaks() {
    let mut cfg = BinauralConfig::reference();
    let mut e = room_engine(cfg.clone(), Arc::default(), Arc::default());
    let pcm = [0.25; N];
    let mut lfe = frame(N, &[], &[]);
    lfe.lfe = Some(&pcm);
    for mode in MODES {
        cfg.mode = mode;
        assert!(e.update(&cfg));
        for _ in 0..3 {
            assert!(render(&mut e, &lfe).iter().all(|&x| x == [0.25; 2]));
        }
    }
    cfg.brir.lfe_gain_db = -24.;
    assert!(e.update(&cfg));
    for b in 0..3 {
        for (i, y) in render(&mut e, &lfe).iter().enumerate() {
            let t = ((b * N + i + 1) as f64 / 960.).min(1.);
            let target = 0.25 * (1. + t * (10_f64.powf(-1.2) - 1.));
            assert_eq!(y[0], y[1]);
            assert!((f64::from(y[0]) - target).abs() < MINUS_110_DB);
        }
    }
    for _ in 0..=e.tail_frames().div_ceil(N) {
        assert!(
            render(&mut e, &frame(N, &[], &[]))
                .iter()
                .flatten()
                .all(|&x| x == 0.)
        );
    }
}

#[test]
fn t5_stationary_distortion_and_moving_sample_continuity_include_block_edges() {
    // A pure sinusoid satisfies x[n+1] - 2 cos(w) x[n] + x[n-1] = 0.
    // This residual removes the carrier's natural slope. An abrupt gain or
    // phase step anywhere in the block is no longer hidden by a high peak.
    let hz = 1_000.;
    let omega = TAU * hz / FS;
    let tone: [f32; N] = std::array::from_fn(|i| sine(hz, i));
    for mut cfg in [dry(N, 1), dry(N, 0), profiled(N, 1)] {
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut e = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        let steady = [obj(&tone, 0., 0.)];
        let mut settled = Vec::new();
        for i in 0..6 {
            let y = render(&mut e, &frame(N, &steady, &[]));
            if i >= 2 {
                settled.extend(y)
            }
        }
        let fit = fit_tone(&settled, hz, 0);
        for (ear, h) in fit.into_iter().enumerate() {
            let total = settled
                .iter()
                .map(|x| f64::from(x[ear]).powi(2))
                .sum::<f64>();
            let error = settled
                .iter()
                .enumerate()
                .map(|(i, frame)| {
                    let (s, c) = (omega * i as f64).sin_cos();
                    (f64::from(frame[ear]) - h.re * s - h.im * c).powi(2)
                })
                .sum::<f64>();
            assert!(
                total > 1. && 10. * (error / total).log10() < -90.,
                "tone residual {error}/{total}"
            );
        }
        let mut previous = [settled[settled.len() - 2], settled[settled.len() - 1]];
        let mut worst = 0_f64;
        for b in 0..240 {
            // Four tracker packets per 10 ms block, including 540 deg/s turns.
            for k in 1..=4 {
                let t = (b * 4 + k) as f64 / 400.;
                assert!(slot.publish(yaw(1.5 * (TAU * t).sin())));
            }
            let t = (b + 1) as f64 / 240.;
            let object = obj(&tone, 360. * t, 60. * (TAU * t).sin());
            if cfg.hybrid.sofa_path.is_none() && matches!(b, 60 | 120 | 180) {
                cfg.hybrid.max_direct_objects = 1 - cfg.hybrid.max_direct_objects;
                assert!(e.update(&cfg));
            }
            let y = render(&mut e, &frame(N, &[object], &[]));
            assert!(y.iter().flatten().map(|x| x * x).sum::<f32>() > N as f32 * 0.05);
            for frame in y {
                for (ear, x) in frame.into_iter().enumerate() {
                    let residual = f64::from(x) - 2. * omega.cos() * f64::from(previous[1][ear])
                        + f64::from(previous[0][ear]);
                    worst = worst.max(residual.abs());
                }
                previous = [previous[1], frame];
            }
        }
        assert!(worst < 0.005, "moving tone residual {worst:e} for {cfg:?}");
    }
}

#[test]
fn t5_high_band_motion_against_stationary_neighbors() {
    // Measure a full 360 degree sweep, then cross the median plane vertically.
    // Compare with both static endpoints to exclude the intended pinna notches.
    for hz in [2000., 4000., 8000., 16000.] {
        let tone: [f32; N] = std::array::from_fn(|i| sine(hz, i));
        let mut moving = engine(dry(N, 1));
        let mut fixed = engine(dry(N, 1));
        let mut last = [0.; 2];
        for b in 0..=360 {
            let (az, el) = if b <= 240 {
                (1.5 * b as f64, 0.)
            } else {
                let u = (b - 240) as f64;
                (
                    0.,
                    if u < 30. {
                        -1.5 * u
                    } else {
                        -45. + 1.5 * (u - 30.)
                    },
                )
            };
            let o = [obj(&tone, az, el)];
            fixed.reset();
            let stationary = render(&mut fixed, &frame(N, &o, &[]));
            let current = fit_tone(&stationary, hz, N / 2).map(|c| c.norm());
            let y = render(&mut moving, &frame(N, &o, &[]));
            if b > 0 {
                for ear in 0..2 {
                    let rms = (y.iter().map(|x| f64::from(x[ear]).powi(2)).sum::<f64>() / N as f64)
                        .sqrt();
                    let delta = db(2_f64.sqrt() * rms / current[ear].min(last[ear]));
                    assert!(
                        delta.is_finite() && delta > -1.5,
                        "az={az} el={el} hz={hz} ear={ear} extra notch {delta} dB"
                    );
                }
            }
            last = current;
        }
    }
}

#[test]
fn t6_equal_area_diffuse_response_and_left_right_balance() {
    const PAIRS: usize = 128;
    for (budget, order) in [(1, 3), (0, 3), (0, 4)] {
        let mut cfg = dry(N, budget);
        cfg.hybrid.hoa_order = order;
        let mut e = engine(cfg);
        let mut power = [[0_f64; N / 2 + 1]; 2];
        for i in 0..PAIRS {
            // Equal-area bands on a hemisphere, mirrored to remove finite
            // quadrature bias from the left/right balance measurement.
            let az = (PI * (3. - 5_f64.sqrt()) / 2. * (i as f64 + 0.5)) % PI;
            let el = (1. - (2 * i + 1) as f64 / PAIRS as f64).asin();
            for angle in [az, -az] {
                let ir = impulse(&mut e, cartesian(angle, el, 1.));
                for (ear, p) in power.iter_mut().enumerate() {
                    for (sum, h) in p.iter_mut().zip(spectrum(ir.iter().map(|s| s[ear]), N)) {
                        *sum += h.norm_sqr() / (2 * PAIRS) as f64;
                    }
                }
            }
        }
        for (i, (l, r)) in power[0].iter().zip(power[1].iter()).take(161).enumerate() {
            let total = 10. * (l + r).log10();
            let balance = 10. * (l / r).log10();
            assert!(
                total.abs() <= 1.5 && balance.abs() <= 0.1,
                "budget={budget} order={order} {} Hz diffuse {total} dB, L/R {balance} dB",
                100 * i
            );
        }
    }
}

#[test]
fn t6_sofa_common_coloration_is_removed_at_every_cardinal_direction() {
    // Each measured HRIR contains the same two-tap coloration and the six
    // cardinal directions have equal solid angle. Removal should leave flat
    // diffuse power even where individual ear levels differ by 7:1.
    let mut e = engine(profiled(N, 1));
    let mut total = [0.; N / 2 + 1];
    for (az, el) in [
        (0., 0.),
        (90., 0.),
        (-90., 0.),
        (180., 0.),
        (0., 90.),
        (0., -90.),
    ] {
        let xyz = obj(&[], az, el).raw_xyz_m;
        let ir = impulse(&mut e, xyz);
        for ear in 0..2 {
            for (power, h) in total.iter_mut().zip(spectrum(ir.iter().map(|s| s[ear]), N)) {
                *power += h.norm_sqr() / 6.;
            }
        }
    }
    for (i, p) in total.into_iter().take(161).enumerate() {
        let level = 10. * p.log10();
        assert!(level.abs() <= 1.5, "{} Hz SOFA DFEQ {level} dB", i * 100);
    }
}

// For these finite, nonzero responses Jensen's relation gives a separate
// phase check. A zero outside the unit circle increases the geometric
// mean relative to the magnitude of the first coefficient.
fn initial_coefficient_matches_spectrum(first: f64, h: &[C]) -> bool {
    let last = h.len() - 1;
    let log_sum = h.iter().map(|v| v.norm().ln()).sum::<f64>();
    let log_mean = (2. * log_sum - h[0].norm().ln() - h[last].norm().ln()) / (2 * last) as f64;
    let geometric = log_mean.exp();
    first > 0. && geometric.is_finite() && geometric > 0. && (geometric - first).abs() < 1e-5
}

#[test]
fn t7_causal_minimum_phase_can_peak_after_the_first_tap() {
    // (1 + 0.6 z^-1)^2 has both zeros at -0.6. Reversing the taps
    // preserves magnitude and peak position but moves the zeros outside.
    for (impulse, valid) in [([1., 1.2, 0.36], true), ([0.36, 1.2, 1.], false)] {
        let h = spectrum(impulse.into_iter(), 48000);
        assert_eq!(
            initial_coefficient_matches_spectrum(f64::from(impulse[0]), &h),
            valid
        );
        assert!(impulse[1] > impulse[0] && impulse[1] > impulse[2]);
    }
}

#[test]
fn t7_inverse_impulse_pre_echo_minimum_phase_and_eq_accuracy() {
    // Uniform 10 Hz measurement grid. A broad peak, an over-limit dip
    // and a narrow fit-dependent notch require different corrections.
    let mut measurement = vec![0.; 2401];
    measurement[50..150].fill(3.);
    measurement[260..340].fill(-10.);
    measurement[1148..1153].fill(-14.);
    let ir = hptf::inverse(&measurement, 1024).unwrap();
    assert_eq!(ir.len(), 1024);
    let mut dirac = vec![0_f32; ir.len() + 101];
    dirac[100] = 1.;
    // Evaluate the returned coefficients at every output time. This
    // tests the offline design. P3 also checks the downstream processor.
    let y: Vec<f64> = (0..dirac.len())
        .map(|i| {
            dirac[..=i]
                .iter()
                .rev()
                .zip(&ir)
                .map(|(x, h)| f64::from(*x) * f64::from(*h))
                .sum()
        })
        .collect();
    let peak = y
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap()
        .0;
    assert!(y[..100].iter().all(|&v| v == 0.));
    assert!(y.iter().all(|v| v.is_finite()) && y[100] > 0.);
    let pre = y[..peak].iter().map(|v| v * v).sum::<f64>();
    let total = y.iter().map(|v| v * v).sum::<f64>();
    eprintln!(
        "T7 onset=100 peak={peak} pre_peak_fraction={:.8e}",
        pre / total
    );
    let h = spectrum(y.iter().map(|v| *v as f32), 48000);
    let gain = |hz: usize| db(h[hz].norm());
    for (hz, expected) in [
        (0, 0.),
        (1000, -3.),
        (2000, 0.),
        (3000, 6.),
        (5000, 0.),
        (11500, 0.),
    ] {
        assert!(
            (gain(hz) - expected).abs() < 0.25,
            "{hz} Hz: {} vs {expected} dB",
            gain(hz)
        );
    }
    for v in &h {
        assert!(
            v.norm() > 0. && db(v.norm()) <= 6.05,
            "gain {} dB",
            db(v.norm())
        );
    }
    assert!(initial_coefficient_matches_spectrum(y[100], &h));
}

#[test]
fn t7_high_frequency_smoothing_has_no_ten_khz_cliff() {
    let mut measurement = vec![0.; 2401];
    // Straddle the old discontinuity with a narrow moving-fit dip.
    measurement[990..1010].fill(-15.);
    let ir = hptf::inverse(&measurement, 2048).unwrap();
    let h = spectrum(ir.into_iter(), 48000);
    for i in 9500..=10500 {
        let gain = db(h[i].norm());
        assert!(
            gain.abs() < 0.75 && (gain - db(h[i - 50].norm())).abs() < 0.1,
            "abrupt or excessive correction at {i} Hz: {gain} dB"
        );
    }
}

#[test]
fn t8_equal_power_20ms_fades_and_dormant_measured_engine() {
    // Switching out of a mode must stop advancing its convolver. Fresh
    // independent engines give the isolated start and destination signals.
    for (source, target) in [(0, 1), (1, 2), (2, 0)] {
        const B: usize = 128;
        let mut cfg = dry(B, 1);
        cfg.mode = MODES[source];
        let calls = Arc::new(AtomicUsize::new(0));
        let mut switching = room_engine(cfg.clone(), Arc::default(), calls.clone());
        let mut from = room_engine(cfg.clone(), Arc::default(), Arc::default());
        cfg.mode = MODES[target];
        let mut to = room_engine(cfg.clone(), Arc::default(), Arc::default());
        let mut max_separation = 0_f64;
        // The constructor may probe the prepared room for static gain.
        let mut expected_calls = calls.load(Ordering::Relaxed);
        for block in 0..15 {
            let pcm: [f32; B] = std::array::from_fn(|i| 0.16 * sine(440., B * block + i));
            let objects = [obj(&pcm, 38., 22.)];
            let scene = frame(B, &objects, &[]);
            if block == 3 {
                assert!(switching.update(&cfg))
            }
            let a = render(&mut from, &scene);
            let b = if block >= 3 {
                render(&mut to, &scene)
            } else {
                vec![[0.; 2]; B]
            };
            let y = render(&mut switching, &scene);
            let offset = (block as isize - 3) * B as isize;
            if (source == 2 && offset < 960) || (target == 2 && offset >= 0) {
                expected_calls += 1;
            }
            assert_eq!(calls.load(Ordering::Relaxed), expected_calls);
            assert_eq!(
                switching.metrics().mode_xfade_active,
                block >= 3 && offset + (B as isize) < 960
            );
            for i in 0..B {
                let t = ((offset + i as isize + 1) as f64 / 960.).clamp(0., 1.);
                let (new, old) = (t * FRAC_PI_2).sin_cos();
                for ear in 0..2 {
                    let expected = f64::from(a[i][ear]) * old + f64::from(b[i][ear]) * new;
                    let err = (f64::from(y[i][ear]) - expected).abs();
                    assert!(
                        err < MINUS_110_DB,
                        "fade {source}->{target}, sample {} ear {ear} error {err:e}",
                        offset + i as isize
                    );
                    if t > 0. && t < 1. {
                        max_separation =
                            max_separation.max(f64::from((a[i][ear] - b[i][ear]).abs()));
                    }
                }
            }
        }
        assert!(max_separation > 0.01);
    }
}

fn room_ir(cfg: BinauralConfig, az: f64) -> Vec<[f32; 2]> {
    let mut e = room_engine(cfg, Arc::default(), Arc::default());
    let mut x = [0.; N];
    x[0] = 1.;
    let mut ir = render(&mut e, &frame(N, &[obj(&x, az, 0.)], &[]));
    for _ in 0..=e.tail_frames().div_ceil(N) {
        ir.extend(render(&mut e, &frame(N, &[], &[])));
    }
    ir
}

#[test]
fn t8_measured_calibration_probes_both_inputs_and_caps_quiet_profile_gain() {
    struct Matrix(f32);
    impl room::MeasuredRoom for Matrix {
        fn tail_frames(&self) -> usize {
            0
        }
        fn reset(&mut self) {}
        fn process(&mut self, frames: &mut [[f32; 2]]) {
            for frame in frames {
                let [l, r] = *frame;
                *frame = [(l - r) * self.0, (l - r) * self.0];
            }
        }
    }
    // Simultaneously exciting L and R would cancel this room completely.
    // Probing each alone yields two equal-energy outputs per input.
    let mut cfg = dry(N, 1);
    cfg.mode = MODES[2];
    cfg.equal_loudness_match = true;
    for invalid in [0., f32::NAN, f32::INFINITY, 1e24] {
        assert!(matches!(
            BinauralEngine::with_room(cfg.clone(), Arc::default(), Some(Box::new(Matrix(invalid)))),
            Err(BinauralError::BrirLoadFailed(_))
        ));
    }
    for scale in [0.01, 1., 2., 100.] {
        let mut e =
            BinauralEngine::with_room(cfg.clone(), Arc::default(), Some(Box::new(Matrix(scale))))
                .unwrap();
        assert!(
            render(&mut e, &frame(N, &[], &[]))
                .iter()
                .flatten()
                .all(|&x| x == 0.)
        );
        let pcm = [0.125; N];
        let beds = [BedSlice {
            channel: BedChannel::FrontLeft,
            pcm: &pcm,
        }];
        let y = render(&mut e, &frame(N, &[], &beds));
        let expected =
            0.125 * (std::f64::consts::FRAC_1_SQRT_2).min(f64::from(scale) * 10_f64.powf(6. / 20.));
        let tail = render(&mut e, &frame(N, &[], &[]));
        for (i, pair) in y.iter().chain(&tail).enumerate() {
            let reference = if (48..N + 48).contains(&i) {
                expected
            } else {
                0.
            };
            assert!(
                pair.iter()
                    .all(|&s| (f64::from(s) - reference).abs() < MINUS_110_DB),
                "matrix gain or alignment at frame {i}, expected {reference} got {pair:?}"
            );
        }
    }
}

#[test]
fn t8_invalid_live_room_response_is_silent_and_cannot_contaminate_a_later_block() {
    struct FaultyRoom;
    impl room::MeasuredRoom for FaultyRoom {
        fn tail_frames(&self) -> usize {
            0
        }
        fn reset(&mut self) {}
        fn process(&mut self, frames: &mut [[f32; 2]]) {
            // Calibration probes only one input at a time. Fail when a
            // centred source excites both inputs on the last sample.
            for pair in frames {
                if pair[0] > 0. && pair[1] > 0. {
                    pair[0] = f32::INFINITY;
                }
            }
        }
    }
    let mut cfg = dry(N, 1);
    cfg.mode = MODES[2];
    let mut e = BinauralEngine::with_room(cfg, Arc::default(), Some(Box::new(FaultyRoom))).unwrap();
    let mut x = [0.; N];
    x[N - 1] = 1.;
    let (mut l, mut r) = ([1.; N], [1.; N]);
    assert_eq!(
        e.process_block(&frame(N, &[obj(&x, 0., 0.)], &[]), &mut l, &mut r),
        Err(BinauralError::InvalidRoomResponse)
    );
    assert!(l.iter().chain(&r).all(|&v| v == 0.));
    assert_eq!(e.tail_frames(), 0);
    assert!(
        render(&mut e, &frame(N, &[], &[]))
            .iter()
            .flatten()
            .all(|&v| v == 0.)
    );
    let bed = BedSlice {
        channel: BedChannel::FrontLeft,
        pcm: &x,
    };
    render(&mut e, &frame(N, &[], &[bed]));
    assert_eq!(render(&mut e, &frame(N, &[], &[]))[47], [1., 0.]);
}

#[test]
fn t8_transient_and_late_tail_share_one_static_gain() {
    for (mode, mut cfg) in [
        (MODES[1], BinauralConfig::reference()),
        (MODES[1], BinauralConfig::default()),
        (MODES[2], BinauralConfig::reference()),
    ] {
        cfg.mode = mode;
        let calibrated = room_ir(cfg.clone(), 63.);
        cfg.equal_loudness_match = false;
        let raw = room_ir(cfg, 63.);
        let (dry, tail) = raw.split_at(N);
        let energy = |x: &[[f32; 2]]| {
            x.iter()
                .flatten()
                .map(|v| f64::from(*v).powi(2))
                .sum::<f64>()
        };
        assert!(energy(dry) > 0.1 && energy(tail) > 0.001);
        let gain = (energy(&calibrated[..N]) / energy(dry)).sqrt();
        assert!(gain.is_finite() && gain > 0.);
        let mut residual = 0.;
        for (out, x) in calibrated.iter().flatten().zip(raw.iter().flatten()) {
            residual += (f64::from(*out) - gain * f64::from(*x)).powi(2);
        }
        assert!(
            residual < energy(tail) * gain * gain * 1e-9,
            "{mode:?} time-varying gain, residual energy {residual:e}"
        );
    }
}

#[test]
fn t8_room_schroeder_decay_interaural_coherence_and_front_protection() {
    for rt60 in [0.1, 0.28, 0.8] {
        let mut cfg = dry(N, 1);
        cfg.hybrid.externalization = 1.;
        cfg.hybrid.drr_front_protect_db = 9.;
        cfg.hybrid.rt60_mid_s = rt60;
        let side = room_ir(cfg.clone(), 90.);
        let front = room_ir(cfg, 0.);
        let energy = |x: &[[f32; 2]]| {
            x.iter()
                .flatten()
                .map(|v| f64::from(*v).powi(2))
                .sum::<f64>()
        };
        let attenuation = 10. * (energy(&front[N..]) / energy(&side[N..])).log10();
        assert!(
            (attenuation + 9.).abs() < 0.1,
            "front protection {attenuation} dB"
        );

        let late = &side[2400..];
        let mut edc = vec![0_f64; late.len() + 1];
        for (i, y) in late.iter().enumerate().rev() {
            edc[i] = edc[i + 1] + f64::from(y[0]).powi(2) + f64::from(y[1]).powi(2);
        }
        assert!(edc[0] > 1e-4 && edc[late.len() - N] < edc[0] * 1e-6);
        let crossing = |db: f64| {
            edc.iter()
                .position(|x| *x <= edc[0] * 10_f64.powf(db / 10.))
                .unwrap()
        };
        let decay = 3. * (crossing(-25.) - crossing(-5.)) as f64 / FS;
        let active = &late[..crossing(-25.)];
        assert!(
            continuous_tail(active),
            "missing or duplicated 10 ms block in active tail at RT60={rt60}"
        );
        // Verify both dropped and duplicated blocks in the active tail are caught (G6).
        let mut missing = active.to_vec();
        missing[N / 2..N / 2 + N].fill([0.; 2]);
        assert!(!continuous_tail(&missing), "dropped block was not caught");
        if active.len() >= 2 * N {
            let mut duplicated = active.to_vec();
            let src_block = duplicated[..N].to_vec();
            duplicated[N..2 * N].copy_from_slice(&src_block);
            assert!(
                !continuous_tail(&duplicated),
                "duplicated block was not caught"
            );
        }
        // Sample-level concentration remains a transient diagnostic.
        for window in edc[..crossing(-25.)].windows(2) {
            assert!(
                10. * (window[0] / window[1]).log10() < 1.,
                "abrupt step in the first 25 dB of decay at RT60={rt60}"
            );
        }
        assert!(
            (decay / f64::from(rt60) - 1.).abs() < 0.15,
            "T20 extrapolation {decay} vs {rt60}"
        );
        // G6: Signed IC(f) from 500 Hz to 8 kHz on a headless isotropic fixture
        // must stay within 0.15 RMS of sinc(2*pi*f*d/c).
        let n = late.len().next_power_of_two();
        let [l, r] = [0, 1].map(|ear| spectrum(late.iter().map(|v| v[ear]), n));
        let centers = [
            500., 630., 800., 1000., 1250., 1600., 2000., 2500., 3150., 4000., 5000., 6300., 8000.,
        ];
        let mut sq_err = 0_f64;
        for center in centers {
            let lo = (center / 2_f64.powf(1. / 6.) * n as f64 / FS).round() as usize;
            let hi = (center * 2_f64.powf(1. / 6.) * n as f64 / FS).round() as usize;
            let (mut ll, mut rr, mut lr, mut expected) = (0., 0., 0., 0.);
            for i in lo..hi {
                ll += l[i].norm_sqr();
                rr += r[i].norm_sqr();
                lr += (l[i] * r[i].conj()).re;
                let kd = TAU * (i as f64 * FS / n as f64) * 0.175 / 343.;
                expected += kd.sin() / kd;
            }
            let ic = lr / (ll * rr).sqrt();
            expected /= (hi - lo) as f64;
            sq_err += (ic - expected).powi(2);
        }
        let ic_rms = (sq_err / centers.len() as f64).sqrt();
        assert!(
            ic_rms < 0.15,
            "RT60={rt60} late IC(f) RMS error {ic_rms:.4} >= 0.15"
        );
    }

    // G6: Short-time band-energy deviation across mixing time t_m (50 ms = 2400 samples)
    // stays below 0.5 dB on a smooth-decay broadband fixture.
    let mut cfg = dry(N, 1);
    cfg.hybrid.externalization = 1.;
    cfg.hybrid.rt60_mid_s = 0.28;
    let mut e_wet = engine(cfg.clone());
    let mut dry_cfg = cfg.clone();
    dry_cfg.hybrid.externalization = 0.;
    let mut e_dry = engine(dry_cfg);
    // Feed 150 ms of broadband noise to reach live steady state, then decay the
    // input smoothly at -1.5 dB per 10 ms block across t_m = 50 ms (averaged over
    // 4 independent trials to suppress stochastic noise variance).
    let mut rng = 0x9E37_79B9u32;
    let mut block_energy = [0_f64; 12];
    for _trial in 0..4 {
        e_wet.reset();
        e_dry.reset();
        for b in 0..27 {
            let pcm: [f32; N] = std::array::from_fn(|s| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let white = ((rng >> 8) as f32 / (1u32 << 24) as f32) * 2. - 1.;
                let env = if b < 15 {
                    1.0
                } else {
                    let t_blocks = (b - 15) as f32 + s as f32 / N as f32;
                    10_f32.powf(-0.075 * t_blocks)
                };
                white * env
            });
            let objs = [obj(&pcm, 90., 0.)];
            let f = frame(N, &objs, &[]);
            let y_wet = render(&mut e_wet, &f);
            let y_dry = render(&mut e_dry, &f);
            if b >= 15 {
                let slot = b - 15;
                for (w, d) in y_wet.iter().zip(&y_dry) {
                    let wl = f64::from(w[0]) - f64::from(d[0]);
                    let wr = f64::from(w[1]) - f64::from(d[1]);
                    block_energy[slot] += wl * wl + wr * wr;
                }
            }
        }
    }
    // Check 10 ms short-time energy across t_m (30..80 ms, i.e. blocks 3..8 after decay onset)
    // against a log-linear exponential decay fitted across blocks 2..12.
    let block_db: Vec<f64> = block_energy[2..12]
        .iter()
        .map(|&e| 10. * e.max(1e-30).log10())
        .collect();
    let n_pts = block_db.len() as f64;
    let mean_x = (n_pts - 1.) * 0.5;
    let mean_y = block_db.iter().sum::<f64>() / n_pts;
    let (mut num, mut den) = (0., 0.);
    for (i, &y) in block_db.iter().enumerate() {
        let dx = i as f64 - mean_x;
        num += dx * (y - mean_y);
        den += dx * dx;
    }
    let slope = num / den;
    for (i, &y) in block_db.iter().enumerate().skip(1).take(5) {
        let expected = mean_y + slope * (i as f64 - mean_x);
        let dev = (y - expected).abs();
        assert!(
            dev < 0.5,
            "mixing-time band-energy deviation {dev:.3} dB >= 0.5 dB at block {}",
            i + 2
        );
    }
}

#[test]
fn t8_room_early_reflections_track_head_pose_without_pumping_global_level() {
    let mut cfg = dry(N, 1);
    cfg.hybrid.externalization = 1.;
    cfg.hybrid.drr_front_protect_db = 9.;
    cfg.hybrid.rt60_mid_s = 0.28;

    let mut dry_cfg = cfg.clone();
    dry_cfg.hybrid.externalization = 0.;

    let mut x = [0.; N];
    x[0] = 1.;

    let render_wet = |pose: HeadPose, az: f64| -> Vec<[f32; 2]> {
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        slot.publish(pose);
        let mut e_wet = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        let mut e_dry = BinauralEngine::new(dry_cfg.clone(), slot).unwrap();
        let mut wet = Vec::new();
        for b in 0..8 {
            let pcm = if b == 0 { &x[..] } else { &[0.; N][..] };
            let objs = [obj(pcm, az, 0.)];
            let f = frame(N, &objs, &[]);
            let w = render(&mut e_wet, &f);
            let d = render(&mut e_dry, &f);
            wet.extend(w.iter().zip(&d).map(|(a, b)| [a[0] - b[0], a[1] - b[1]]));
        }
        wet
    };

    // 3DoF yaw: rotating head by +90° and -90° for a frontal source shifts early
    // interaural cues while keeping global wet energy invariant under world-space
    // drr_front_protect_db (no reverb pumping).
    let front_0 = render_wet(HeadPose::default(), 0.);
    let front_left = render_wet(yaw(FRAC_PI_2), 0.);
    let front_right = render_wet(yaw(-FRAC_PI_2), 0.);

    let total_energy =
        |v: &[[f32; 2]]| -> f64 { v.iter().flatten().map(|s| f64::from(*s).powi(2)).sum() };
    let e0 = total_energy(&front_0);
    let el = total_energy(&front_left);
    let er = total_energy(&front_right);
    assert!(
        (10. * (el / e0).log10()).abs() < 0.25 && (10. * (er / e0).log10()).abs() < 0.25,
        "head rotation pumped global wet energy: e0={e0:e}, el={el:e}, er={er:e}"
    );

    // Turning head left vs right must swap/shift early reflection interaural cues.
    let early_diff: f64 = front_left[..2400]
        .iter()
        .zip(&front_right[..2400])
        .map(|(a, b)| (f64::from(a[0] - b[0])).powi(2) + (f64::from(a[1] - b[1])).powi(2))
        .sum();
    assert!(
        early_diff > 1e-4,
        "3DoF head rotation did not shift early reflections (diff={early_diff:e})"
    );

    // 6DoF translation: moving listener closer to the left wall (-X) makes the
    // earliest wall reflection arrive sooner than at the room center.
    let shifted_pose = HeadPose {
        quat_xyzw: [0., 0., 0., 1.],
        pos_xyz_m: [-1.2, 0., 0.],
        timestamp_ns: 0,
        flags: 3, // TRACKING | POSITION_VALID
    };
    let center_ir = render_wet(HeadPose::default(), 90.);
    let shifted_ir = render_wet(shifted_pose, 90.);
    let first_arrival = |v: &[[f32; 2]]| -> usize {
        v.iter()
            .position(|p| p[0].abs().max(p[1].abs()) > 1e-4)
            .expect("missing early reflection")
    };
    let t_center = first_arrival(&center_ir);
    let t_shifted = first_arrival(&shifted_ir);
    assert!(
        t_shifted + 40 < t_center,
        "6DoF translation toward left wall did not advance early reflection: center={t_center}, shifted={t_shifted}"
    );
}

fn continuous_tail(active: &[[f32; 2]]) -> bool {
    let mut silent = 0;
    for &pair in active {
        if pair == [0.; 2] {
            silent += 1;
            if silent >= N {
                return false;
            }
        } else {
            silent = 0;
        }
    }
    // Also detect duplicated adjacent blocks (identical stereo N-sample slices).
    for pair in active.chunks_exact(N).collect::<Vec<_>>().windows(2) {
        if pair[0] == pair[1] && pair[0].iter().any(|&p| p != [0.; 2]) {
            return false;
        }
    }
    true
}

// Independent octave-rate random streams (Voss noise) per source.
fn pink(rng: &mut u32, octaves: &mut [f32; 10], index: usize) -> f32 {
    let mut white = || {
        *rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        *rng as i32 as f32 / i32::MAX as f32
    };
    if let Some(row) = octaves.get_mut((index + 1).trailing_zeros() as usize) {
        *row = white();
    }
    (octaves.iter().sum::<f32>() + white()) * 0.006
}

fn pink_programme_levels(cfg: &BinauralConfig, equal_loudness_match: bool) -> [f64; 3] {
    let mut engines = MODES.map(|mode| {
        room_engine(
            BinauralConfig {
                mode,
                equal_loudness_match,
                ..cfg.clone()
            },
            Arc::default(),
            Arc::default(),
        )
    });
    let mut audio: [Vec<[f32; 2]>; 3] = Default::default();
    let mut rng = 0x87a5_319d;
    let mut rows = [[0.; 10]; 16];
    for b in 0..150 {
        let channels: [[f32; N]; 16] = std::array::from_fn(|ch| {
            std::array::from_fn(|i| pink(&mut rng, &mut rows[ch], b * N + i))
        });
        // LFE has BS.1770 weight zero, so leave it out of the stereo meter.
        let beds: Vec<_> = BedChannel::BED_714
            .iter()
            .enumerate()
            .filter_map(|(i, &channel)| {
                (channel != BedChannel::LowFrequency).then_some(BedSlice {
                    channel,
                    pcm: &channels[i],
                })
            })
            .collect();
        let objects: Vec<_> = [25., -42., 154., -108.]
            .into_iter()
            .enumerate()
            .map(|(i, az)| ObjectSlice {
                slot_id: i as u32,
                ..obj(&channels[12 + i], az, -12. + i as f64 * 14.)
            })
            .collect();
        let f = frame(N, &objects, &beds);
        for (y, e) in audio.iter_mut().zip(&mut engines) {
            y.extend(render(e, &f));
        }
    }
    audio.each_ref().map(|x| metrics::integrated_lufs(x))
}

fn mode_spread(cfg: &BinauralConfig) -> f64 {
    let raw = pink_programme_levels(cfg, false);
    let lufs = pink_programme_levels(cfg, true);
    let profile = if cfg.hybrid.reference {
        "analytical"
    } else {
        "SADIE H7"
    };
    assert!(raw.iter().chain(&lufs).all(|x| x.is_finite()));
    let min = lufs.into_iter().fold(f64::INFINITY, f64::min);
    let max = lufs.into_iter().fold(f64::NEG_INFINITY, f64::max);
    assert!(min > -60. && max < 0., "mode loudness {lufs:?}");
    eprintln!(
        "pink {profile} {:?} {}OA room={}: {raw:?} → {lufs:?} LUFS, spread {:.4} LU",
        cfg.hybrid.decoder,
        cfg.hybrid.hoa_order,
        cfg.hybrid.externalization,
        max - min
    );
    max - min
}

fn check_mode_levels(mut cfg: BinauralConfig) {
    // Each render starts with the same seeded programme and measured-room
    // matrix. Vary only the spatial decoder, order and room depth. Report
    // every combination before enforcing the worst pairwise difference.
    let depth = cfg.hybrid.externalization;
    let mut worst = 0_f64;
    for decoder in [DecoderMode::BiMagLs, DecoderMode::MagLsPc] {
        cfg.hybrid.decoder = decoder;
        for order in [3, 4] {
            cfg.hybrid.hoa_order = order;
            for level in [0., depth] {
                cfg.hybrid.externalization = level;
                worst = worst.max(mode_spread(&cfg));
            }
        }
    }
    assert!(worst <= 0.5, "worst calibrated mode spread {worst} LU");
}

#[test]
fn t8_static_mode_levels_on_uncorrelated_pink_programme() {
    check_mode_levels(BinauralConfig::reference());
}

#[test]
fn t8_production_h7_mode_levels_dry_and_with_room() {
    check_mode_levels(BinauralConfig::default());
}

#[test]
fn t9_zero_allocations_full_scene_sofa_pose_room_and_mode_edits() {
    let mut cfg = profiled(N, 64);
    cfg.hybrid.externalization = 0.65;
    cfg.hybrid.hoa_order = 4;
    cfg.equal_loudness_match = true;
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let mut e = room_engine(cfg.clone(), slot.clone(), calls.clone());
    let initial_calls = calls.load(Ordering::Relaxed);
    let pcm: [f32; N] = std::array::from_fn(|i| 0.001 * sine(900., i));
    let mut objects: Vec<_> = (0..160)
        .map(|i| ObjectSlice {
            slot_id: i,
            gain: 0.3 + (i % 7) as f32 * 0.1,
            ..obj(&pcm, i as f64 * 13., (i % 47) as f64 - 18.)
        })
        .collect();
    let beds = BedChannel::BED_8144.map(|channel| BedSlice { channel, pcm: &pcm });
    let (mut l, mut r) = ([0.; N], [0.; N]);
    // Include the very first block, not just a warmed-up callback. No
    // cloning configuration paths or collecting the test's own output.
    allocations::start();
    for i in 0..1_000 {
        cfg.mode = MODES[(i / 11 + 1) % 3];
        cfg.hybrid.externalization = 0.1 * (1 + i % 9) as f32;
        cfg.hybrid.room_dims_m = [3. + (i % 7) as f32, 5., 2.8];
        cfg.hybrid.rt60_mid_s = 0.2 + 0.1 * (i % 4) as f32;
        cfg.crossfeed.feed_db = -(i as f32 % 11.);
        cfg.crossfeed.itd_us = 50. * (i % 9) as f32;
        assert!(e.update(&cfg));
        assert!(slot.publish(yaw(0.015 * i as f64)));
        objects[i % 160].generation += 1;
        let count = if i % 5 == 4 { 103 } else { 160 };
        let mut f = frame(N, &objects[..count], &beds);
        f.seq = i as u64;
        f.discontinuity = i % 127 == 126;
        e.process_block(&f, &mut l, &mut r).unwrap();
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        if i == 0 {
            let m = e.metrics();
            assert_eq!(
                (
                    m.active_direct_objects,
                    m.overflow_hoa_objects,
                    m.active_bed_channels
                ),
                (64, 96, 16)
            );
        }
        if i % 179 == 178 {
            e.reset()
        }
    }
    allocations::assert_none();
    assert!(calls.load(Ordering::Relaxed) - initial_calls > 250);
}

#[test]
fn t9_invalid_config_and_unprepared_profiles_fail_closed() {
    let mut e = engine(dry(N, 1));
    for bad in [
        |c: &mut BinauralConfig| c.block_frames = 0,
        |c: &mut BinauralConfig| c.block_frames = 4097,
        |c: &mut BinauralConfig| c.sample_rate = 0,
        |c: &mut BinauralConfig| c.hybrid.max_direct_objects = 65,
        |c: &mut BinauralConfig| c.hybrid.hoa_order = 5,
        |c: &mut BinauralConfig| c.hybrid.head_radius_m = f32::NAN,
        |c: &mut BinauralConfig| c.hybrid.room_dims_m[2] = f32::INFINITY,
        |c: &mut BinauralConfig| c.brir.decay_trim_s = Some(-0.1),
        |c: &mut BinauralConfig| c.brir.decay_trim_s = Some(f32::NAN),
        |c: &mut BinauralConfig| c.brir.decay_trim_s = Some(f32::INFINITY),
        |c: &mut BinauralConfig| c.crossfeed.itd_us = 401.,
    ] {
        let mut cfg = dry(N, 1);
        bad(&mut cfg);
        assert!(!cfg.valid());
        assert!(!e.update(&cfg));
        assert!(matches!(
            BinauralEngine::new(cfg, Arc::default()),
            Err(BinauralError::InvalidConfig(_))
        ));
    }
    let mut cfg = dry(N, 1);
    cfg.mode = MODES[2];
    assert!(!e.update(&cfg));
    assert!(matches!(
        BinauralEngine::new(cfg, Arc::default()),
        Err(BinauralError::BrirLoadFailed(_))
    ));
    let mut cfg = dry(N, 1);
    cfg.hybrid.sofa_path = Some(format!("{SOFA}.missing.sofa"));
    assert!(!e.update(&cfg));
    assert!(matches!(
        BinauralEngine::new(cfg, Arc::default()),
        Err(BinauralError::SofaLoadFailed(_))
    ));
    assert!(!e.update(&dry(128, 1)));
    // Scalar hot updates may omit a profile path but cannot swap in
    // unprepared data, even when a valid asset already exists on disk.
    assert!(!e.update(&profiled(N, 1)));
    let mut prepared = engine(profiled(N, 1));
    assert!(prepared.update(&dry(N, 1)));
    let ir = impulse(&mut prepared, [-1., 0., 0.]);
    let dc = |ear: usize| ir.iter().map(|x| f64::from(x[ear])).sum::<f64>();
    assert!((dc(0) / dc(1) - 7.).abs() < 0.01);
}

#[test]
fn t9_bad_scene_rejections_are_transactional_even_with_discontinuity() {
    use BinauralError::*;
    let mut e = engine(BinauralConfig::reference());
    let mut control = engine(BinauralConfig::reference());
    let mut pcm = [0.; N];
    pcm[N - 1] = 0.7;
    let good = [obj(&pcm, -59., 22.)];
    let valid = frame(N, &good, &[]);
    assert_eq!(render(&mut e, &valid), render(&mut control, &valid));
    let mut l = [1.; N];
    let mut r = [2.; N];
    let length_error = InvalidFrameLength {
        expected: N,
        got: N - 1,
    };
    assert_eq!(
        e.process_block(&valid, &mut l[..N - 1], &mut r),
        Err(length_error.clone())
    );
    assert_eq!(
        e.process_block(&valid, &mut l, &mut r[..N - 1]),
        Err(length_error.clone())
    );
    let mut reject = |mut f: SceneFrame<'_>, err: BinauralError| {
        f.discontinuity = true;
        assert_eq!(e.process_block(&f, &mut l, &mut r), Err(err));
        assert_eq!(l, [1.; N]);
        assert_eq!(r, [2.; N]);
    };
    reject(frame(N - 1, &[], &[]), length_error.clone());
    reject(
        frame(N, &[obj(&pcm[..N - 1], 0., 0.)], &[]),
        length_error.clone(),
    );
    let bed = BedSlice {
        channel: BedChannel::LowFrequency,
        pcm: &pcm,
    };
    reject(
        frame(
            N,
            &[],
            &[BedSlice {
                pcm: &pcm[..N - 1],
                ..bed
            }],
        ),
        length_error.clone(),
    );
    reject(
        SceneFrame {
            lfe: Some(&pcm[..N - 1]),
            ..frame(N, &[], &[])
        },
        length_error,
    );
    reject(frame(N, &[good[0], good[0]], &[]), InvalidScene);
    reject(
        frame(
            N,
            &[ObjectSlice {
                slot_id: 1 << 31,
                ..good[0]
            }],
            &[],
        ),
        InvalidScene,
    );
    reject(frame(N, &[], &[bed, bed]), InvalidScene);
    reject(
        SceneFrame {
            lfe: Some(&pcm),
            ..frame(N, &[], &[bed])
        },
        InvalidScene,
    );
    reject(frame(N, &[], &[bed; MAX_BED_CHANNELS + 1]), InvalidScene);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
        let mut x = pcm;
        x[N - 1] = bad;
        reject(frame(N, &[obj(&x, 0., 0.)], &[]), NonFiniteInput);
        reject(
            frame(
                N,
                &[ObjectSlice {
                    gain: bad,
                    ..good[0]
                }],
                &[],
            ),
            NonFiniteInput,
        );
        reject(
            frame(N, &[], &[BedSlice { pcm: &x, ..bed }]),
            NonFiniteInput,
        );
        reject(
            SceneFrame {
                lfe: Some(&x),
                ..frame(N, &[], &[])
            },
            NonFiniteInput,
        );
    }
    for bad in [1e308, -1e308, f64::NAN, f64::INFINITY] {
        for axis in 0..3 {
            let mut o = good[0];
            o.raw_xyz_m = [0.; 3];
            o.raw_xyz_m[axis] = bad;
            reject(frame(N, &[o], &[]), NonFiniteInput);
        }
    }
    // A rejected frame may neither reset existing history nor poison later
    // meters/voices. Exercise both a nonzero tail and a fresh valid frame.
    let blank = frame(N, &[], &[]);
    let tail = render(&mut control, &blank);
    assert!(tail.iter().flatten().any(|v| v.abs() > 0.01));
    assert_eq!(render(&mut e, &blank), tail);
    assert_eq!(render(&mut e, &valid), render(&mut control, &valid));
    let metrics = e.metrics();
    assert!(metrics.measured_ild_db.is_finite() && metrics.measured_ic.is_finite());
    assert_eq!(
        render(
            &mut e,
            &SceneFrame {
                discontinuity: true,
                ..valid
            }
        ),
        render(&mut engine(BinauralConfig::reference()), &valid)
    );
    e.reset();
    assert!(render(&mut e, &blank).iter().flatten().all(|&v| v == 0.));
}
