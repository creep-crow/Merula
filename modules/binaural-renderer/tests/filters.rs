//! Public input/output checks. No access to the renderer's coefficients or state.
use nsp_binaural::{
    BedChannel, BedSlice, BinauralConfig, BinauralEngine, BinauralMode, CrossfeedConfig,
    SAMPLE_RATE_HZ, SceneFrame, hptf, metrics,
};
use rustfft::{FftPlanner, num_complex::Complex64};
use std::f64::consts::TAU;

const FS: f64 = SAMPLE_RATE_HZ as f64;
const FADE: usize = SAMPLE_RATE_HZ as usize / 50;
// Independent timing contract: the listener's head centre is 1 ms at 48 kHz.
const REFERENCE_FRAMES: usize = 48;

fn config(mode: BinauralMode, n: usize) -> BinauralConfig {
    BinauralConfig {
        mode,
        block_frames: n,
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    }
}

fn engine(c: &BinauralConfig) -> BinauralEngine {
    BinauralEngine::new(c.clone(), Default::default()).unwrap()
}

fn render(e: &mut BinauralEngine, input: &[f32]) -> Vec<[f32; 2]> {
    stereo(e, input, &vec![0.; input.len()])
}

fn stereo(e: &mut BinauralEngine, left: &[f32], right: &[f32]) -> Vec<[f32; 2]> {
    let mut l = vec![0.; left.len()];
    let mut r = vec![0.; right.len()];
    let scene = SceneFrame {
        seq: 0,
        frames: left.len(),
        discontinuity: false,
        objects: &[],
        beds: &[
            BedSlice {
                channel: BedChannel::FrontLeft,
                pcm: left,
            },
            BedSlice {
                channel: BedChannel::FrontRight,
                pcm: right,
            },
        ],
        lfe: None,
    };
    e.process_block(&scene, &mut l, &mut r).unwrap();
    l.into_iter().zip(r).map(|(l, r)| [l, r]).collect()
}

#[test]
fn crossfeed_mono_is_bit_transparent_and_stereo_mirrors_during_updates() {
    const N: usize = 157;
    let mut c = config(BinauralMode::ReferenceCrossfeed, N);
    let mut mono = engine(&c);
    let mut original = engine(&c);
    let mut mirror = engine(&c);
    let mut seed = 511;
    let mut timeline = vec![[0.; 2]; REFERENCE_FRAMES];
    for block in 0..24 {
        c.equal_loudness_match = block % 2 == 0;
        c.crossfeed.itd_us = (block * 67 % 401) as f32;
        c.crossfeed.feed_db = -((block * 3 % 13) as f32);
        for e in [&mut mono, &mut original, &mut mirror] {
            assert!(e.update(&c));
        }
        let left = noise(&mut seed, N);
        let right = noise(&mut seed, N);
        timeline.extend(left.iter().zip(&right).map(|(&l, &r)| [l, r]));
        let sum = stereo(&mut mono, &left, &left);
        assert_eq!(mono.tail_frames(), REFERENCE_FRAMES);
        let a = stereo(&mut original, &left, &right);
        let b = stereo(&mut mirror, &right, &left);
        for i in 0..N {
            let [l, r] = timeline[block * N + i];
            assert_eq!(sum[i], [l; 2]);
            assert_eq!(a[i], [b[i][1], b[i][0]]);
            assert!((a[i][0] + a[i][1] - (l + r)).abs() < 1e-7);
        }
    }
    let final_block = render(&mut mono, &[0.; N]);
    for (i, pair) in final_block.iter().enumerate() {
        let x = timeline.get(24 * N + i).map_or(0., |v| v[0]);
        assert_eq!(*pair, [x; 2]);
    }
    assert_eq!(mono.tail_frames(), 0);
}

fn spectrum(ir: &[f32], n: usize) -> Vec<Complex64> {
    let mut bins = vec![Complex64::default(); n];
    for (bin, &x) in bins.iter_mut().zip(ir) {
        bin.re = f64::from(x);
    }
    FftPlanner::new().plan_fft_forward(n).process(&mut bins);
    bins.truncate(n / 2 + 1);
    bins
}

#[test]
fn crossfeed_corner_settings_preserve_mid_no_side_boost_or_reversal() {
    let mut impulse = vec![0.; 4096];
    impulse[0] = 1.;
    let mut c = config(BinauralMode::ReferenceCrossfeed, impulse.len());
    for angle_deg in [15., 45.] {
        for feed_db in [-12., 0.] {
            for lowpass_hz in [400., 1500.] {
                for itd_us in [0., 400.] {
                    c.crossfeed = CrossfeedConfig {
                        angle_deg,
                        feed_db,
                        lowpass_hz,
                        itd_us,
                    };
                    let ir = render(&mut engine(&c), &impulse);
                    assert!(ir[..REFERENCE_FRAMES].iter().all(|y| *y == [0.; 2]));
                    // Remove only the common propagation delay. Leaving it in
                    // would rotate a valid side response through both half-planes.
                    let side: Vec<_> = ir[REFERENCE_FRAMES..]
                        .iter()
                        .zip(&impulse)
                        .map(|([l, r], x)| {
                            assert!((l + r - x).abs() < 2e-7);
                            l - r
                        })
                        .collect();
                    let h = spectrum(&side, 8192);
                    assert!(h[0].re < 0.8, "missing crossfeed: {:?}", c.crossfeed);
                    assert!((h.last().unwrap().re - 1.).abs() < 2e-6);
                    let mut prev = 0.;
                    for (i, x) in h.into_iter().enumerate() {
                        // Re(Hside) = |Hdirect|² - |Hcross|² at unity mid gain.
                        assert!(
                            x.re >= -2e-6 && x.norm() <= 1.000002,
                            "{:?} bin {i}: {x}",
                            c.crossfeed
                        );
                        assert!(
                            x.norm() >= prev - 2e-6,
                            "comb ripple: {:?} bin {i}",
                            c.crossfeed
                        );
                        prev = x.norm();
                    }
                }
            }
        }
    }
}

#[test]
fn crossfeed_controls_add_the_requested_low_frequency_delay_and_keep_feed_level() {
    let mut impulse = vec![0.; 4096];
    impulse[0] = 1.;
    let mut c = config(BinauralMode::ReferenceCrossfeed, impulse.len());
    let mut baseline = 0.;
    for us in [0., 150., 220., 400.] {
        c.crossfeed.itd_us = us;
        let ir = render(&mut engine(&c), &impulse);
        // First moment of a real impulse response gives its group delay at DC.
        let moments = [0, 1].map(|ear| {
            let mut dc = 0.;
            let mut moment = 0.;
            for (i, pair) in ir.iter().enumerate() {
                dc += f64::from(pair[ear]);
                moment += i as f64 * f64::from(pair[ear]);
            }
            (dc, moment / dc)
        });
        let feed_db = 20. * (moments[1].0 / moments[0].0).log10();
        assert!((feed_db - f64::from(c.crossfeed.feed_db)).abs() < 0.001);
        let mid_delay = (moments[0].0 * moments[0].1 + moments[1].0 * moments[1].1)
            / (moments[0].0 + moments[1].0);
        assert!((mid_delay - REFERENCE_FRAMES as f64).abs() < 1e-5);
        let delay = (moments[1].1 - moments[0].1) * 1e6 / FS;
        if us == 0. {
            baseline = delay;
        }
        assert!((delay - baseline - f64::from(us)).abs() < 0.1);
    }
}

#[test]
fn crossfeed_live_retarget_is_continuous_and_settles() {
    const N: usize = 137;
    let mut c = config(BinauralMode::ReferenceCrossfeed, N);
    let mut e = engine(&c);
    let signal = [0.125; N];
    for _ in 0..12 {
        render(&mut e, &signal);
    }
    let mut previous = render(&mut e, &signal)[N - 1];
    for (degrees, feed, hz, itd) in [(15., 0., 1500., 0.), (45., -12., 400., 400.)] {
        c.crossfeed = CrossfeedConfig {
            angle_deg: degrees,
            feed_db: feed,
            lowpass_hz: hz,
            itd_us: itd,
        };
        assert!(e.update(&c));
        for pair in render(&mut e, &signal) {
            assert!((pair[0] - previous[0]).abs() < 5e-5);
            assert!((pair[0] + pair[1] - signal[0]).abs() < 1e-7);
            previous = pair;
        }
    }
    for _ in 0..10 {
        render(&mut e, &signal);
    }
    assert!(render(&mut e, &signal)[N - 1][1] < 0.023);
}

#[test]
fn crossfeed_end_of_stream_retains_every_nonzero_sample_across_splits() {
    for n in [1, 17, 48, 97, 480] {
        check_crossfeed_end(n, false);
        check_crossfeed_end(n, true);
    }
}

fn check_crossfeed_end(n: usize, pending_edit: bool) {
    let mut c = config(BinauralMode::ReferenceCrossfeed, n);
    c.crossfeed.lowpass_hz = 1500.;
    c.crossfeed.itd_us = 0.;
    let mut e = engine(&c);
    assert_eq!(e.tail_frames(), 0);
    let mut impulse = vec![0.; n];
    impulse[n - 1] = 1.;
    assert!(render(&mut e, &impulse).iter().all(|y| *y == [0.; 2]));
    if pending_edit {
        let mut slow = c.clone();
        slow.crossfeed.lowpass_hz = 400.;
        slow.crossfeed.itd_us = 400.;
        assert!(e.update(&slow));
    }
    let tail = e.tail_frames();
    assert!((REFERENCE_FRAMES + 1..4800).contains(&tail));
    let mut actual = 0;
    let silence = vec![0.; n];
    for b in 0..tail.div_ceil(n) + 2 {
        let y = render(&mut e, &silence);
        for (i, &pair) in y.iter().enumerate() {
            let elapsed = b * n + i + 1;
            if elapsed < REFERENCE_FRAMES {
                assert_eq!(pair, [0.; 2]);
            } else if elapsed == REFERENCE_FRAMES {
                assert!((pair[0] + pair[1] - 1.).abs() < 2e-7);
            } else {
                assert_eq!(pair[0], -pair[1]);
            }
            if pair != [0.; 2] {
                actual = elapsed;
            }
        }
    }
    assert!(
        actual > REFERENCE_FRAMES && actual <= tail,
        "{n}-frame blocks: {actual} frames needed, {tail} reported"
    );
    if !pending_edit {
        assert!(tail - actual <= 2);
    }
    assert_eq!(e.tail_frames(), 0);
}

fn noise(seed: &mut u32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|_| {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *seed as i32 as f32 / i32::MAX as f32 * 0.3
        })
        .collect()
}

#[test]
fn room_live_edits_follow_continuous_blends_and_settle_on_latest_settings() {
    const N: usize = 241;
    let mut start = config(BinauralMode::DynamicHybridSpatial, N);
    start.hybrid.externalization = 1.;
    start.hybrid.rt60_mid_s = 0.1;
    let mut next = start.clone();
    next.hybrid.room_dims_m = [2.5, 12., 3.];
    next.hybrid.rt60_mid_s = 0.8;
    let mut latest = start.clone();
    latest.hybrid.room_dims_m = [9., 2.5, 10.];
    latest.hybrid.rt60_mid_s = 0.2;
    let mut dry = latest.clone();
    dry.hybrid.externalization = 0.;
    let mut e = engine(&start);
    let mut refs = [&start, &next, &latest, &dry].map(engine);
    let mut seed = 18;
    for _ in 0..18 {
        let x = noise(&mut seed, N);
        render(&mut e, &x);
        for r in &mut refs {
            render(r, &x);
        }
    }
    let mut wet_difference = 0f32;
    for block in 0..14 {
        if block == 0 {
            assert!(e.update(&next));
        } else if block == 1 {
            assert!(e.update(&latest));
        } else if block == 9 {
            assert!(e.update(&dry));
        }
        let x = noise(&mut seed, N);
        let y = render(&mut e, &x);
        let [a, b, c, d] = refs.each_mut().map(|r| render(r, &x));
        for (i, pair) in y.iter().enumerate() {
            let j = block * N + i;
            let (from, to, elapsed) = if j < FADE {
                (a[i], b[i], j)
            } else if block < 9 {
                (b[i], c[i], j - FADE)
            } else {
                (c[i], d[i], j - 9 * N)
            };
            for ear in 0..2 {
                let diff = (to[ear] - from[ear]).abs();
                wet_difference = wet_difference.max(diff);
                let since_start = (pair[ear] - from[ear]).abs();
                let to_end = (pair[ear] - to[ear]).abs();
                // Bound the slope and endpoint without prescribing the exact envelope.
                assert!(since_start + to_end <= diff + 2e-6);
                let t = ((elapsed + 1) as f32 / FADE as f32).min(1.);
                assert!(since_start <= 1.6 * t * diff + 2e-6);
                assert!(
                    to_end <= 1.6 * (1. - t) * diff + 2e-6,
                    "room gain at sample {j}, ear {ear}: {} to {} via {}",
                    from[ear],
                    to[ear],
                    pair[ear]
                );
            }
        }
    }
    assert!(wet_difference > 0.01);
    assert_eq!(e.tail_frames(), refs[3].tail_frames());
}

#[test]
fn room_reset_discards_wrapped_history_and_pending_edits() {
    const N: usize = 2048;
    let mut c = config(BinauralMode::DynamicHybridSpatial, N);
    let mut e = engine(&c);
    for _ in 0..34 {
        render(&mut e, &[0.25; N]);
    }
    c.hybrid.rt60_mid_s = 0.1;
    assert!(e.update(&c));
    c.hybrid.rt60_mid_s = 0.8;
    c.hybrid.room_dims_m = [2.5, 3., 5.];
    assert!(e.update(&c));
    e.reset();
    let mut fresh = engine(&c);
    assert_eq!(e.tail_frames(), fresh.tail_frames());
    for x in [[0.; N], [0.125; N], [0.; N]] {
        assert_eq!(render(&mut e, &x), render(&mut fresh, &x));
    }
}

#[test]
fn room_size_changes_move_the_first_image_by_fractional_samples_on_each_axis() {
    const N: usize = 2400;
    let mut c = config(BinauralMode::DynamicHybridSpatial, N);
    // The shared decoder FIR can overlap the first reflection in a small
    // room. Subtract the isolated dry path before taking its first moment.
    c.hybrid.externalization = 0.;
    let mut dry = engine(&c);
    c.hybrid.externalization = 1.;
    let mut impulse = [0.; N];
    impulse[0] = 1.;
    let mut baseline = render(&mut dry, &impulse);
    baseline.extend(render(&mut dry, &[0.; N]));
    for axis in 0..3 {
        for width in [2.6, 8., 10.] {
            // A millimetre moves a wall return by only 0.14 samples. Read
            // its centre of mass before the two more distant axes arrive.
            for d in [width, width + 0.001] {
                c.hybrid.room_dims_m = [4.2, 5., 2.8];
                c.hybrid.room_dims_m[axis] = d;
                let mut e = engine(&c);
                let mut y = render(&mut e, &impulse);
                y.extend(render(&mut e, &[0.; N]));
                let origin = REFERENCE_FRAMES as f64 + f64::from(d) * FS / 343.;
                // Opposite side-wall returns have opposite ear delays.
                // Resolve them separately, including the short all-pass
                // and absorption tails. The other two pairs are median.
                let lateral = f64::from(c.hybrid.head_radius_m) * FS / 343.;
                let shifts: &[f64] = if axis == 0 {
                    &[-lateral, lateral]
                } else {
                    &[0.]
                };
                for &shift in shifts {
                    for ear in 0..2 {
                        let expected = origin + shift;
                        let center = expected.round() as usize;
                        let mut moment = 0.;
                        let mut mass = 0.;
                        for (i, pair) in y.iter().enumerate().skip(center - 4).take(16) {
                            // Refer pressure to one metre before checking
                            // gain, since the image has 1/d distance loss.
                            let reflection =
                                (f64::from(pair[ear]) - f64::from(baseline[i][ear])) * f64::from(d);
                            mass += reflection;
                            moment += i as f64 * reflection;
                        }
                        assert!(mass > 0.01, "axis {axis} at {d} m, ear {ear}: {mass}");
                        assert!(
                            (moment / mass - expected).abs() < 0.001,
                            "axis {axis} at {d} m, ear {ear}: {} vs {expected}",
                            moment / mass
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn largest_room_reports_the_last_nonzero_sample_across_wrap() {
    const N: usize = 1021;
    let mut c = config(BinauralMode::DynamicHybridSpatial, N);
    c.hybrid.externalization = 1.;
    c.hybrid.room_dims_m = [11.; 3];
    c.hybrid.rt60_mid_s = 0.8;
    let mut e = engine(&c);
    for _ in 0..60 {
        render(&mut e, &[0.; N]);
    }
    let mut impulse = [0.; N];
    impulse[N - 1] = 1.;
    render(&mut e, &impulse);
    let tail = e.tail_frames();
    let expected = REFERENCE_FRAMES as f64 + ((11.0_f64 / 343.0).max(0.050) + 0.8) * FS;
    assert!(
        (tail as f64 - expected).abs() < FS * 0.010,
        "reported {tail} frames"
    );
    let mut actual = 0;
    for block in 0..tail.div_ceil(N) + 2 {
        let y = render(&mut e, &[0.; N]);
        if let Some(i) = y.iter().rposition(|pair| *pair != [0.; 2]) {
            actual = block * N + i + 1;
        }
    }
    assert_eq!(actual, tail);
}

#[test]
fn headphone_inverse_validates_grid_interpolates_and_preserves_flat_levels() {
    for curve in [&[][..], &[0.], &[0., f32::NAN], &[f32::INFINITY, -1.]] {
        assert!(hptf::inverse(curve, 512).is_none());
    }
    for taps in [0, 1, 65537, usize::MAX] {
        assert!(hptf::inverse(&[0., 0.], taps).is_none());
    }
    for taps in [2, 3, 157, 1024, 65536] {
        let ir = hptf::inverse(&[0., 0.], taps).unwrap();
        assert_eq!(ir.len(), taps);
        assert!((ir[0] - 1.).abs() < 1e-6);
        assert!(ir[1..].iter().all(|x| x.abs() < 1e-6));
    }
    let ir = hptf::inverse(&[0., 12.], 1024).unwrap();
    let h = spectrum(&ir, 48000);
    for hz in [1000, 2000, 3000, 4000, 5000] {
        let actual = 20. * h[hz].norm().log10();
        assert!((actual + hz as f64 / 2000.).abs() < 0.05, "{hz}: {actual}");
    }
}

#[test]
fn headphone_inverse_bounds_gain_between_design_bins() {
    let mut curve = vec![0.; 24001];
    curve[0..=350].fill(-30.);
    curve[1901..=2211].fill(-20.);
    curve[2240..=2261].fill(15.);
    curve[11500] = -60.;
    for taps in [2, 17, 127, 333, 1024, 4095] {
        let ir = hptf::inverse(&curve, taps).unwrap();
        let h = spectrum(&ir, 131072);
        assert!(h.iter().all(|bin| bin.norm() < 10f64.powf(6.05 / 20.)));
        if taps >= 333 {
            for hz in [1000, 5000, 11500] {
                let db = 20. * h[(hz * 131072) / 48000].norm().log10();
                assert!(db.abs() < 0.2, "{taps} taps, {hz} Hz: {db} dB");
            }
        }
    }
}

#[test]
fn meters_reject_silence_and_measure_calibrated_stereo_without_poisoning() {
    let mut samples: Vec<_> = (0..48000)
        .map(|i| [0.1 * (TAU * i as f64 / 48.).sin() as f32; 2])
        .collect();
    let level = metrics::integrated_lufs(&samples);
    assert!((level + 20.).abs() < 0.05, "{level}");
    assert_eq!(
        metrics::integrated_lufs(&samples[..19199]),
        f64::NEG_INFINITY
    );
    let (ild, ic) = metrics::correlation(&samples);
    assert!(ild.abs() < 1e-6 && (ic - 1.).abs() < 1e-6);
    samples[0] = [f32::NAN, f32::INFINITY];
    assert!((metrics::integrated_lufs(&samples) - level).abs() < 1e-6);
    assert_eq!(metrics::correlation(&samples), (ild, ic));
    samples.fill([f32::from_bits(1); 2]);
    assert_eq!(metrics::integrated_lufs(&samples), f64::NEG_INFINITY);
    assert_eq!(metrics::correlation(&samples), (0., 0.));
    let (ild, ic) = metrics::correlation(&[[2e-16, -1e-16]; 480]);
    assert!((ild - 6.0206).abs() < 0.001 && ic == -1.);
}
