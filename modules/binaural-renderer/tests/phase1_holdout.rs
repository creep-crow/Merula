//! End-to-end checks using the synthetic SOFA training files only. The
//! 2OA fit control and truncated coverage test live in solver::holdout.
use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, DecoderMode,
    HeadPose, ObjectSlice, SceneFrame, sofa::Profile,
};
use rustfft::num_complex::Complex64;
use std::{f64::consts::TAU, sync::Arc};

#[path = "support/diffuse_power.rs"]
mod diffuse_power;
#[path = "support/holdout_sphere.rs"]
mod sphere;

const N: usize = 480;
const MODES: [DecoderMode; 2] = [DecoderMode::MagLsPc, DecoderMode::BiMagLs];

fn frame() -> SceneFrame<'static> {
    SceneFrame {
        seq: 0,
        frames: N,
        discontinuity: false,
        objects: &[],
        beds: &[],
        lfe: None,
    }
}

fn render(engine: &mut BinauralEngine, scene: &SceneFrame<'_>) -> [[f32; 2]; N] {
    let mut l = [f32::NAN; N];
    let mut r = [f32::NAN; N];
    engine.process_block(scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    std::array::from_fn(|i| [l[i], r[i]])
}

fn transfer(ir: &[[f32; 2]], hz: f64) -> [Complex64; 2] {
    let z = Complex64::from_polar(1., -TAU * hz / 48_000.);
    [0, 1].map(|ear| {
        ir.iter()
            .rev()
            .fold(Complex64::default(), |h, pair| h * z + f64::from(pair[ear]))
    })
}

// A left/right magnitude swap preserves joint diffuse power. Compare
// against both ear assignments at every frequency so a good band average
// cannot conceal a reversal. Keep the actual phases in the ITD check.
#[derive(Default, Clone, Copy)]
struct Band {
    power: f64,
    squared_error: f64,
    mirrored_error: f64,
}

impl Band {
    fn measure(&mut self, response: [Complex64; 2], expected: [f64; 2]) -> [f64; 2] {
        let level = response.map(|h| h.norm());
        let errors = |a: [f64; 2]| [0, 1].map(|ear| 20. * (a[ear] / expected[ear]).log10());
        let actual = errors(level);
        let mirror = errors([level[1], level[0]]);
        assert!(actual.into_iter().chain(mirror).all(f64::is_finite));
        self.power += response[0].norm_sqr() + response[1].norm_sqr();
        self.squared_error += actual[0].powi(2) + actual[1].powi(2);
        self.mirrored_error += mirror[0].powi(2) + mirror[1].powi(2);
        actual
    }

    fn diffuse_db(self) -> f64 {
        10. * (self.power / sphere::TEST_ROWS as f64).log10()
    }

    fn prefers_original_ear_order(self) -> bool {
        self.squared_error < self.mirrored_error
    }
}

#[test]
fn directional_check_rejects_reversed_ears_at_identical_diffuse_power() {
    for order in [3, 4] {
        let mut normal = Band::default();
        let mut flipped = Band::default();
        for [_, side, _] in sphere::withheld() {
            let expected = sphere::pressure(order, side);
            let [l, r] = expected.map(Complex64::from);
            normal.measure([l, r], expected);
            flipped.measure([r, l], expected);
        }
        assert!(normal.diffuse_db().abs() <= 1.5);
        assert_eq!(normal.power, flipped.power);
        assert!(normal.prefers_original_ear_order());
        assert!(!flipped.prefers_original_ear_order());
    }
}

#[test]
fn diffuse_gate_distinguishes_a_spectral_zero_from_broad_attenuation() {
    let mut flat = diffuse_power::DiffusePower::default();
    flat.add([1.], 0.5);
    flat.add([0., -1.], 0.5);
    assert!(flat.worst_erb_db() < 1e-12);
    let mut broad = diffuse_power::DiffusePower::default();
    broad.add([1.], 0.5);
    assert!((broad.worst_erb_db() - 10. * 2_f64.log10()).abs() < 1e-12);

    // Remove exactly one conjugate DFT pair at the lower G5 centre.
    let h: Vec<_> = (0..960)
        .map(|i| {
            let x = (TAU * 2000. * f64::from(i) / 48_000.).cos();
            [(f64::from(i == 0) - 2. * x / 960.) as f32, 0.]
        })
        .collect();
    assert!(transfer(&h, 2000.)[0].norm() < 1e-6);
    let mut narrow = diffuse_power::DiffusePower::default();
    narrow.add(h.iter().map(|v| v[0]), 1.);
    assert!(narrow.worst_erb_db() < 1.5);
}

fn check_path(engine: &mut BinauralEngine, cfg: &BinauralConfig, direct: bool) {
    let order = cfg.hybrid.hoa_order;
    let mut impulse = [0.; N];
    impulse[0] = 1.;
    let mut max_itd = 0_f64;
    let mut bands = [Band::default(); 17];
    let mut diffuse = diffuse_power::DiffusePower::default();
    let mut peak = 0_f64;
    let mut peak_at = (0., 0., 0, 0);
    for [front, side, up] in sphere::withheld() {
        let source = ObjectSlice {
            slot_id: 0,
            generation: 1,
            raw_xyz_m: [-side, up, -front],
            gain: 1.,
            pcm: &impulse,
        };
        let samples = render(
            engine,
            &SceneFrame {
                objects: &[source],
                discontinuity: true,
                ..frame()
            },
        );
        let m = engine.metrics();
        assert_eq!(m.active_direct_objects, u32::from(direct));
        assert_eq!(m.overflow_hoa_objects, u32::from(!direct));
        let tail = render(engine, &frame());
        let ir: Vec<_> = samples.into_iter().chain(tail).collect();
        for ear in 0..2 {
            diffuse.add(ir.iter().map(|x| x[ear]), 1. / sphere::TEST_ROWS as f64);
        }
        let expected = sphere::pressure(order, side);
        let lag = 3. * 0.0875 * side / 343.;
        for hz in [31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500.] {
            let [l, r] = transfer(&ir, hz);
            let drift = (l * r.conj() * Complex64::from_polar(1., -TAU * hz * lag)).arg();
            max_itd = max_itd.max(1e6 * drift.abs() / (TAU * hz));
        }
        for (i, band) in bands.iter_mut().enumerate() {
            let hz = 2000 + i * 125;
            let errors = band.measure(transfer(&ir, hz as f64), expected);
            for (ear, error) in errors.into_iter().enumerate() {
                if error.abs() > peak.abs() {
                    peak = error;
                    peak_at = (
                        side.atan2(front).to_degrees(),
                        up.asin().to_degrees(),
                        ear,
                        hz,
                    );
                }
            }
        }
    }
    let worst = diffuse.worst_erb_db();
    let sampled = bands
        .iter()
        .map(|b| b.diffuse_db().abs())
        .fold(0., f64::max);
    let count = (sphere::TEST_ROWS * 2 * bands.len()) as f64;
    let rms = (bands.iter().map(|b| b.squared_error).sum::<f64>() / count).sqrt();
    let mirrored = (bands.iter().map(|b| b.mirrored_error).sum::<f64>() / count).sqrt();
    let (az, el, ear, hz) = peak_at;
    let ear = ["L", "R"][ear];
    let decoder = cfg.hybrid.decoder;
    eprintln!(
        "synthetic {order}OA {decoder:?} direct={direct} held={} ITD={max_itd:.4} us \
         RMS={rms:.4} peak={:.4} diffuse_ERB={worst:.4} sampled={sampled:.4} dB mirrored_RMS={mirrored:.4} \
         signed_peak={peak:+.4} dB az={az:.5} el={el:.5} ear={ear} hz={hz}",
        sphere::TEST_ROWS,
        peak.abs()
    );
    assert!(max_itd < 20.);
    assert!(worst <= 1.5);

    // Fixture-specific RMS and absolute peak regression limits in dB.
    // G5 independently constrains diffuse power above. The single-bus
    // fit includes propagation phase and has greater directional error.
    let (rms_limit, peak_limit) = match (direct, decoder, order) {
        (true, _, _) => (0.05, 0.1),
        (false, DecoderMode::BiMagLs, _) => (0.2, 0.8),
        (false, DecoderMode::MagLsPc, 3) => (1.5, 7.5),
        (false, DecoderMode::MagLsPc, 4) => (2.3, 8.0),
        _ => unreachable!(),
    };
    assert!(rms < rms_limit, "directional RMS {rms} dB");
    assert!(
        peak.abs() < peak_limit,
        "peak {peak} dB at {az}°, {el}°, {ear}, {hz} Hz"
    );
    for (i, band) in bands.iter().enumerate() {
        assert!(
            band.prefers_original_ear_order(),
            "directional mismatch at {} Hz",
            2000 + i * 125
        );
    }
}

#[test]
fn g5_ten_in_eleven_spherical_head_holdout() {
    for order in [3, 4] {
        let path = format!(
            "{}/tests/data/holdout-{order}oa.sofa",
            env!("CARGO_MANIFEST_DIR")
        );
        let profile = Profile::load(&path).unwrap();
        assert_eq!(profile.measurements().len(), sphere::TEST_ROWS * 10);
        for mode in MODES {
            let mut cfg = BinauralConfig {
                equal_loudness_match: false,
                ..Default::default()
            };
            cfg.hybrid.sofa_path = Some(path.clone());
            cfg.hybrid.decoder = mode;
            cfg.hybrid.hoa_order = order;
            cfg.hybrid.near_field_dvf = false;
            cfg.hybrid.externalization = 0.;
            cfg.hybrid.max_direct_objects = 0;
            let mut engine = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
            check_path(&mut engine, &cfg, false);
            cfg.hybrid.max_direct_objects = 1;
            assert!(engine.update(&cfg));
            check_path(&mut engine, &cfg, true);
        }
    }
}

#[test]
fn g2_lfe_is_bit_exact_over_a_full_turn_with_an_active_rotation_control() {
    let bass: [f32; N] =
        std::array::from_fn(|i| (0.2 * (TAU * (i as f64 + 0.5) / N as f64).sin()) as f32);
    let lfe = [BedSlice {
        channel: BedChannel::LowFrequency,
        pcm: &bass,
    }];
    let pilot = [BedSlice {
        channel: BedChannel::FrontCenter,
        pcm: &bass,
    }];
    for (mode, order) in MODES.into_iter().flat_map(|m| [(m, 3), (m, 4)]) {
        let mut cfg = BinauralConfig::default();
        cfg.hybrid.decoder = mode;
        cfg.hybrid.hoa_order = order;
        cfg.hybrid.externalization = 1.;
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut only = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        cfg.hybrid.externalization = 0.;
        let mut witness = BinauralEngine::new(cfg, slot.clone()).unwrap();
        for step in 0..=72 {
            let (s, c) = (TAU * step as f64 / 144.).sin_cos();
            assert!(slot.publish(HeadPose {
                quat_xyzw: [0., 0., s as f32, c as f32],
                timestamp_ns: 1 + step * 10_000_000,
                flags: 1,
                ..Default::default()
            }));
            // Alternate the separate input and the native bed label.
            let scene = if step % 2 == 0 {
                SceneFrame {
                    seq: step,
                    beds: &lfe,
                    ..frame()
                }
            } else {
                SceneFrame {
                    seq: step,
                    lfe: Some(&bass),
                    ..frame()
                }
            };
            let y = render(&mut only, &scene);
            for (pair, x) in y.into_iter().zip(bass) {
                assert_eq!(pair.map(f32::to_bits), [x.to_bits(); 2]);
            }
            assert_eq!(only.metrics().active_bed_channels, 0);
            let control = render(
                &mut witness,
                &SceneFrame {
                    seq: step,
                    beds: &pilot,
                    ..frame()
                },
            );
            // A fixed centre speaker has to cross from right to left.
            if matches!(step, 18 | 54) {
                let energy = [0, 1].map(|ear| {
                    control
                        .iter()
                        .map(|x| f64::from(x[ear]).powi(2))
                        .sum::<f64>()
                });
                eprintln!(
                    "{mode:?} {order}OA turning control yaw={} L/R energy={energy:?}",
                    step * 5
                );
                if step == 18 {
                    assert!(energy[1] > energy[0]);
                } else {
                    assert!(energy[0] > energy[1]);
                }
            }
        }
        for _ in 0..=only.tail_frames().div_ceil(N) {
            assert_eq!(render(&mut only, &frame()), [[0.; 2]; N]);
        }
    }
}
