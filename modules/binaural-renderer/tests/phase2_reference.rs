//! P2.1 controls. Drive only the public scene input and observe the L/R output.
//! All measurements use 480-frame callbacks and the 48 kHz transport clock.
use nsp_binaural::{
    BedChannel, BedSlice, BinauralConfig, BinauralEngine, BinauralMode, CrossfeedConfig,
    ObjectSlice, SceneFrame,
};
use rustfft::{Fft, FftPlanner, num_complex::Complex64 as C};
use std::f64::consts::PI;

const N: usize = 480;
const FS: f64 = 48_000.;
const ORIGIN: usize = 48;
const FFT: usize = 8 * N;
const ERROR: f64 = 2e-7;
type Stereo = [f32; 2];

fn crossfeed() -> BinauralConfig {
    BinauralConfig {
        mode: BinauralMode::ReferenceCrossfeed,
        block_frames: N,
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    }
}

fn render(
    engine: &mut BinauralEngine,
    objects: &[ObjectSlice<'_>],
    beds: &[BedSlice<'_>],
    lfe: Option<&[f32]>,
) -> Vec<Stereo> {
    let scene = SceneFrame {
        seq: 0,
        frames: N,
        discontinuity: false,
        objects,
        beds,
        lfe,
    };
    let (mut l, mut r) = ([f32::NAN; N], [f32::NAN; N]);
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    l.into_iter().zip(r).map(|(l, r)| [l, r]).collect()
}

// Excite at the final sample, then read one entire spectrum's worth of
// response starting *exactly* at the head centre. Never hunt for a new
// maximum to realign a defective delay. LFE is deliberately undelayed.
fn impulse(engine: &mut BinauralEngine, input: &[(BedChannel, f32)]) -> Vec<Stereo> {
    engine.reset();
    let signals: Vec<_> = input
        .iter()
        .map(|&(_, v)| {
            let mut pulse = [0.; N];
            pulse[N - 1] = v;
            pulse
        })
        .collect();
    let beds: Vec<_> = input
        .iter()
        .zip(&signals)
        .map(|(&(channel, _), pcm)| BedSlice { channel, pcm })
        .collect();
    let first = render(engine, &[], &beds, None);
    let lfe = input[0].0 == BedChannel::LowFrequency;
    let delay = if lfe { 0 } else { ORIGIN };
    let tail = engine.tail_frames();
    assert!((delay..FFT).contains(&tail));
    let mut all = first;
    for _ in 0..=FFT / N {
        all.extend(render(engine, &[], &[], None));
    }
    let start = N - 1 + delay;
    assert!(all[..start].iter().all(|v| *v == [0.; 2]));
    assert!(all[N + tail..].iter().all(|v| *v == [0.; 2]));
    assert_eq!(engine.tail_frames(), 0);
    all[start..start + FFT].to_vec()
}

// Independent frequency-domain reference for the two side shelves.
// The first corner is prewarped to fc; the extra cross/direct group delay
// at DC determines the second time constant. No renderer state recurrence.
fn side(c: &CrossfeedConfig, bin: usize) -> C {
    if bin == FFT / 2 {
        return C::new(1., 0.);
    }
    let feed = (10f64.powf(f64::from(c.feed_db) / 20.) * f64::from(c.angle_deg).to_radians().cos()
        / (PI / 6.).cos())
    .min(1.);
    let dc = (1. - feed) / (1. + feed);
    let tau = 1. / (2. * FS * (PI * f64::from(c.lowpass_hz) / FS).tan());
    let dt = 2. * f64::from(c.itd_us) * 1e-6 / (1. + feed);
    let s = C::new(0., 2. * FS * (PI * bin as f64 / FFT as f64).tan());
    let shelf = |t| (dc + s * t) / (1. + s * t);
    (shelf(tau) + shelf(tau + dt)) * 0.5
}

fn errors(fft: &dyn Fft<f64>, cfg: &CrossfeedConfig, ir: &[Stereo], [l, r]: [f64; 2]) -> [f64; 2] {
    let spectrum = |ear: usize| {
        let mut y: Vec<_> = ir.iter().map(|v| C::new(v[ear].into(), 0.)).collect();
        fft.process(&mut y);
        y
    };
    let (left, right) = (spectrum(0), spectrum(1));
    let mut worst = [0_f64; 2];
    for bin in 0..=FFT / 2 {
        let mid = left[bin] + right[bin];
        let diff = left[bin] - right[bin];
        let expected = (l - r) * side(cfg, bin);
        worst[0] = worst[0].max((mid - (l + r)).norm());
        worst[1] = worst[1].max((diff - expected).norm());
    }
    worst
}

#[test]
fn p21a_native_bed_impulses_have_the_specified_gain_and_origin() {
    let cfg = crossfeed();
    let mut engine = BinauralEngine::new(cfg.clone(), Default::default()).unwrap();
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    // Independent Windows 8.1.4.4 left-pan coefficients. FL/FR are the
    // actual stereo inputs. Bottom speakers use elevation -30 degrees.
    let rear = 0.5_f64.sqrt();
    let bottom = (3_f64 / 8.).sqrt();
    let pan = [
        1., -1., 0., 0., 1., -1., rear, -rear, 0.5, -0.5, 0.5, -0.5, bottom, -bottom, bottom,
        -bottom, 0.,
    ];
    for (i, (channel, p)) in BedChannel::BED_8144.into_iter().zip(pan).enumerate() {
        assert_eq!(channel as u32, 1 << (i + 1));
        let ir = impulse(&mut engine, &[(channel, 1.)]);
        if channel == BedChannel::LowFrequency {
            assert_eq!(ir[0], [1.; 2]);
            assert!(ir[1..].iter().all(|&y| y == [0.; 2]));
            continue;
        }
        let gains = [((1. + p) * 0.5).sqrt(), ((1. - p) * 0.5).sqrt()];
        let e = errors(&*fft, &cfg.crossfeed, &ir, gains);
        assert!(
            e.iter().all(|&x| x < ERROR),
            "{channel:?} mid/side errors {e:?}"
        );
    }
}

#[test]
fn p21b_mid_and_side_follow_the_complex_transfer_across_the_full_band() {
    use BedChannel::{FrontLeft as L, FrontRight as R};
    let mut cfg = crossfeed();
    let mut engine = BinauralEngine::new(cfg.clone(), Default::default()).unwrap();
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    let mut settings = vec![cfg.crossfeed.clone()];
    for lowpass_hz in [500., 550., 600., 650., 700.] {
        for itd_us in [150., 180., 210., 240., 270., 300.] {
            for (angle_deg, feed_db) in [(15., 0.), (30., -4.5), (45., -12.)] {
                settings.push(CrossfeedConfig {
                    angle_deg,
                    feed_db,
                    lowpass_hz,
                    itd_us,
                });
            }
        }
    }
    for angle_deg in [15., 45.] {
        for feed_db in [-12., 0.] {
            for lowpass_hz in [400., 1500.] {
                for itd_us in [0., 400.] {
                    settings.push(CrossfeedConfig {
                        angle_deg,
                        feed_db,
                        lowpass_hz,
                        itd_us,
                    });
                }
            }
        }
    }
    let mut peak = [0_f64; 2];
    for c in &settings {
        cfg.crossfeed = c.clone();
        assert!(engine.update(&cfg));
        for right in [1., -1., 0.] {
            let ir = impulse(&mut engine, &[(L, 1.), (R, right)]);
            let e = errors(&*fft, c, &ir, [1., f64::from(right)]);
            assert!(
                e.iter().all(|&x| x < ERROR),
                "{c:?}, R={right}, mid/side errors {e:?}"
            );
            peak = [peak[0].max(e[0]), peak[1].max(e[1])];
        }
    }
    println!(
        "{} settings, {} bins, peak complex mid/side errors {peak:?}",
        settings.len(),
        FFT / 2 + 1
    );
}

#[test]
fn p21b_reference_rejects_gain_polarity_and_single_frame_faults() {
    let cfg = crossfeed();
    let mut engine = BinauralEngine::new(cfg.clone(), Default::default()).unwrap();
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    let ir = impulse(
        &mut engine,
        &[(BedChannel::FrontLeft, 1.), (BedChannel::FrontRight, 1.)],
    );
    let measure = |y: &[Stereo]| errors(&*fft, &cfg.crossfeed, y, [1.; 2])[0];
    assert_eq!(measure(&ir), 0.);
    for gain in [0.99, -1.] {
        let mut corrupted = ir.clone();
        corrupted[0] = [gain; 2];
        assert!(measure(&corrupted) > 0.01);
    }
    let mut shifted = ir;
    shifted.rotate_right(1);
    assert!(measure(&shifted) > 3.99);
}

#[test]
fn p21b_live_edits_preserve_mid_and_retarget_side_without_a_jump() {
    // Both shelves see constant input at steady state. Pole edits cannot
    // disturb their settled low-pass outputs, revealing the gain ramp.
    let beds = [
        BedSlice {
            channel: BedChannel::FrontLeft,
            pcm: &[0.75; N],
        },
        BedSlice {
            channel: BedChannel::FrontRight,
            pcm: &[-0.25; N],
        },
    ];
    let mut cfg = crossfeed();
    let mut engine = BinauralEngine::new(cfg.clone(), Default::default()).unwrap();
    for _ in 0..8 {
        render(&mut engine, &[], &beds, None);
    }
    let mut expected = vec![side(&cfg.crossfeed, 0).re; ORIGIN];
    let mut output = Vec::new();
    // Interrupt the first 20 ms ramp halfway, complete the next two.
    for (hz, us, db, blocks) in [
        (500., 150., 0., 1),
        (700., 300., -12., 2),
        (600., 225., -4.5, 3),
    ] {
        cfg.crossfeed.lowpass_hz = hz;
        cfg.crossfeed.itd_us = us;
        cfg.crossfeed.feed_db = db;
        assert!(engine.update(&cfg));
        let from = *expected.last().unwrap();
        let to = side(&cfg.crossfeed, 0).re;
        for i in 1..=blocks * N {
            expected.push(from + (to - from) * (i as f64 / 960.).min(1.));
        }
        for _ in 0..blocks {
            output.extend(render(&mut engine, &[], &beds, None));
        }
    }
    for (i, ([l, r], gain)) in output.into_iter().zip(expected).enumerate() {
        let (l, r) = (f64::from(l), f64::from(r));
        assert!((l + r - 0.5).abs() < ERROR, "mid at {i}");
        assert!(
            (l - r - gain).abs() < ERROR,
            "side at {i}: {} vs {gain}",
            l - r
        );
    }
}

// Each block excites one native directional bed and the same moving
// object. K=0 and K=1 force that object through B and A respectively.
// Two simultaneous histories test that changing a muted room cannot
// disturb either dry path or move the independent LFE into the tail.
#[test]
fn p21a_h7_dry_motion_survives_bypassed_room_edits_and_independent_lfe() {
    for k in [0, 1] {
        let mut cfg = BinauralConfig {
            block_frames: N,
            equal_loudness_match: false,
            ..Default::default()
        };
        cfg.hybrid.externalization = 0.;
        cfg.hybrid.max_direct_objects = k;
        let mut dry = BinauralEngine::new(cfg.clone(), Default::default()).unwrap();
        let mut edited = BinauralEngine::new(cfg.clone(), Default::default()).unwrap();
        let mut response = Vec::new();
        for (i, channel) in BedChannel::BED_8144
            .into_iter()
            .filter(|&c| c != BedChannel::LowFrequency)
            .enumerate()
        {
            let mut pair = [0.; N];
            pair[7 + 19 * i] = 0.375;
            pair[N - 1] = -0.25;
            let objects = [ObjectSlice {
                slot_id: 7,
                generation: 1,
                raw_xyz_m: [(i as f64 - 7.) / 8., 0.25, -1.],
                gain: 0.625,
                pcm: &pair,
            }];
            let mut pulse = [0.; N];
            pulse[N - 1 - 7 * i] = 0.125;
            let beds = [BedSlice {
                channel,
                pcm: &pulse,
            }];
            let bass: [f32; N] =
                std::array::from_fn(|t| 0.125 * ((i * N + t) as f64 * PI / 400.).sin() as f32);
            cfg.hybrid.room_dims_m[0] = 2.5 + 0.5 * i as f32;
            cfg.hybrid.drr_front_protect_db = i as f32;
            assert!(edited.update(&cfg));
            let a = render(&mut dry, &objects, &beds, None);
            let b = render(&mut edited, &objects, &beds, Some(&bass));
            assert_eq!(dry.metrics().active_direct_objects, k as u32);
            assert_eq!(dry.metrics().overflow_hoa_objects, (1 - k) as u32);
            for ((pair, actual), x) in a.iter().zip(b).zip(bass) {
                assert_eq!(pair.map(|v| v + x), actual);
            }
            response.extend(a);
        }
        let tail = dry.tail_frames();
        assert_eq!(tail, edited.tail_frames());
        assert!((ORIGIN..2 * N).contains(&tail), "dry tail {tail}");
        let end = response.len() + tail;
        for _ in 0..3 {
            let a = render(&mut dry, &[], &[], None);
            assert_eq!(a, render(&mut edited, &[], &[], None));
            response.extend(a);
        }
        assert!(response[end..].iter().flatten().all(|x| x.abs() < 1e-7));
        assert!(
            response[end - tail..end]
                .iter()
                .flatten()
                .any(|x| x.abs() > 0.01)
        );
        for ear in 0..2 {
            let energy = response
                .iter()
                .map(|v| f64::from(v[ear]).powi(2))
                .sum::<f64>();
            let peak = response
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a[ear].abs().total_cmp(&b[ear].abs()))
                .unwrap();
            let moment = response
                .iter()
                .enumerate()
                .map(|(i, v)| i as f64 * f64::from(v[ear]).powi(2))
                .sum::<f64>()
                / energy;
            // The sweep starts to the left and crosses to the right.
            // Both the peak and energy centroid must move with the source.
            assert!(energy > 0.5);
            assert_eq!(peak.0 < 8 * N, ear == 0);
            assert_eq!(moment < (8 * N) as f64, ear == 0);
            println!(
                "K={k} ear={ear} tail={tail} energy={energy} peak=({}, {}) centroid={moment}",
                peak.0, peak.1[ear]
            );
        }
    }
}
