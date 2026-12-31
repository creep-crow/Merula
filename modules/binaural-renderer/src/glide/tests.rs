use super::*;
use crate::{BinauralConfig, DecoderMode, HeadPose, HybridSpatialConfig, assets};
use realfft::num_complex::Complex64;
use std::f64::consts::TAU;

const MODES: [DecoderMode; 2] = [DecoderMode::BiMagLs, DecoderMode::MagLsPc];

#[test]
fn shadow_margin_needs_a_sustained_dip_in_both_paths() {
    let mut ear = Ear::new();
    let mut power = vec![f32::NAN; FFT];
    let mut weights = vec![f32::NAN; FFT];
    let sample = |a, b| Bin {
        direct: C::new(a, 0.),
        bus: C::new(0., b),
        amplitude: [a, b],
        phase: 1.,
        detail: -0.125,
        ..Bin::default()
    };
    // Even a single strong bin in each 1 kHz window suppresses the
    // margin. Check each ear-side path independently and reuse scratch.
    for loud in [sample(0.1, 0.01), sample(0.01, 0.1)] {
        ear.source.fill(sample(0.01, 0.01));
        for bin in ear.source.iter_mut().step_by(WIDTH) {
            *bin = loud;
        }
        ear.protect_shadow(&mut power, &mut weights);
        assert!(
            ear.source
                .iter()
                .all(|q| q.lift == 0. && q.detail == -0.125)
        );
    }
    let loud = sample(0.25, 0.25);
    ear.source.fill(loud);
    let quiet = sample(0.01, 0.005);
    for begin in [64, 128, 224] {
        ear.source[begin..begin + WIDTH].fill(quiet);
        ear.source[begin].phase = 0.;
    }
    ear.protect_shadow(&mut power, &mut weights);
    for begin in [64, 128, 224] {
        let slow = ear.source[begin];
        let fast = ear.source[begin + 1];
        assert!(slow.lift > 0. && fast.lift > slow.lift);
        assert_eq!(slow.detail, quiet.detail);
        assert_eq!(fast.detail, 1.275 * quiet.detail);
        assert_eq!([fast.direct, fast.bus], [quiet.direct, quiet.bus]);
        assert_eq!(fast.amplitude, quiet.amplitude);
        assert_eq!(ear.source[begin - 1].lift, 0.);
        assert_eq!(ear.source[begin + WIDTH].lift, 0.);
    }
    ear.source.fill(loud);
    ear.protect_shadow(&mut power, &mut weights);
    assert!(
        ear.source
            .iter()
            .all(|q| q.lift == 0. && q.detail == loud.detail)
    );
}

#[test]
fn opposing_zeros_keep_their_full_relative_turn_between_fft_bins() {
    // Reciprocal roots have equal magnitude up to scale. The ratio of
    // their responses may turn through nearly 2π while the relative
    // phasors sampled at the ends of the bin look almost identical.
    let step = TAU / FFT as f64;
    for k in [32, 96, 143, 251, 303] {
        for fraction in [0.005, 0.25, 0.47, 0.5, 0.75, 0.995] {
            let centre = step * (k as f64 + fraction);
            for r in [0.999, 0.9999, 0.999_999_9] {
                let [a, b] = [r, 1. / r].map(|radius| {
                    (0..BINS)
                        .map(|j| {
                            let z = Complex64::from_polar(1., -step * j as f64);
                            let x = z * radius;
                            let y = (1. - 2. * centre.cos() * x + x * x) * z.powu(48);
                            C::new(y.re as f32, y.im as f32)
                        })
                        .collect::<Vec<_>>()
                });
                // The inner factors never cross the negative real axis.
                // Evaluate their analytic phases without unwrapping.
                let relative = |j: usize| {
                    let x = step * j as f64;
                    let p = [x - centre, x + centre]
                        .into_iter()
                        .map(|u| (1. - Complex64::from_polar(r, -u)).arg())
                        .sum::<f64>();
                    -2. * (x + p)
                };
                let turns = ((relative(k + 1) - relative(k)) / TAU).round() as i32;
                assert_eq!(winding::extra_turns(&a, &b, k), turns);
                assert_eq!(winding::extra_turns(&b, &a, k), -turns);
                assert_eq!(winding::extra_turns(&b, &b, k), 0);
            }
        }
    }
}

fn measured(mode: DecoderMode) -> (HybridSpatialConfig, assets::SpatialHead) {
    let cfg = HybridSpatialConfig {
        decoder: mode,
        ..BinauralConfig::default().hybrid
    };
    let (head, _) = assets::prepare(&cfg, 480).unwrap();
    (cfg, head)
}

fn impulse<'a>(
    head: &'a assets::SpatialHead,
    config: &'a HybridSpatialConfig,
    pose: &'a HeadPose,
) -> SpatialInput<'a> {
    SpatialInput {
        id: 7,
        pcm: &[1.],
        gain: 1.,
        world: [0., 0., -1.],
        pose,
        head,
        config,
    }
}

// Horner evaluation in double precision, independent of the projector and
// the FFT grid used to prepare the knots.
fn pressure(h: impl DoubleEndedIterator<Item = f32>, hz: f64) -> Complex64 {
    let z = Complex64::from_polar(1., -TAU * hz / f64::from(SAMPLE_RATE_HZ));
    h.rev()
        .fold(Complex64::default(), |v, x| v * z + f64::from(x))
}

#[test]
fn measured_glide_preserves_dc_first_moment_and_low_band_between_knots() {
    for mode in MODES {
        let (mut config, head) = measured(mode);
        let model = head.glider.as_ref().unwrap();
        let profile = head.profile.as_ref().unwrap();
        let mut work = Work::new(model);
        let mut g = Glide::new();
        let (mut dc, mut first, mut low, mut high) = (0_f64, 0_f64, 0_f64, 0_f64);
        for order in [3, 4] {
            config.hoa_order = order;
            for i in 0..96 {
                let az = (i as f64 * 2.399_963_229_728_653) as f32;
                let el = (1. - (2. * i as f32 + 1.) / 96.).asin();
                let kernel = profile.kernel(az, el, config.head_radius_m);
                let pose = HeadPose::default();
                let input = impulse(&head, &config, &pose);
                // Visit all intervals with nonintegral weights at off-grid poses.
                let weight = ((i * 37 % 96) as f32 + 0.37) / 96.;
                for reverse in [false, true] {
                    g.reset();
                    let mut h = [[0.; 2]; TAPS];
                    g.render(
                        model,
                        &mut work,
                        &input,
                        Target {
                            kernel: &kernel,
                            direction: [az, el],
                            distance: 1.,
                            reverse,
                            weights: &[weight],
                        },
                        &mut h[..1],
                    );
                    g.drain(&mut h[1..]);
                    for ear in 0..2 {
                        dc = dc.max(pressure(h.iter().map(|x| x[ear]), 0.).norm());
                        first = first.max(
                            h.iter()
                                .enumerate()
                                .map(|(i, x)| i as f64 * f64::from(x[ear]))
                                .sum::<f64>()
                                .abs(),
                        );
                        for hz in (1..=60)
                            .map(|k| k as f64 * 25.)
                            .chain([31.5, 907.4, 4000., 8000., 12500., 16000.])
                        {
                            let v = pressure(h.iter().map(|x| x[ear]), hz);
                            assert!(v.is_finite());
                            if hz <= 1500. {
                                low = low.max(v.norm());
                            } else {
                                high = high.max(v.norm());
                            }
                        }
                    }
                }
            }
        }
        eprintln!(
            "{mode:?} 96 directions, DC {dc}, first moment {first}, LF {} dB, HF {high}",
            20. * low.log10()
        );
        assert!(dc < 1e-6 && first < 1e-4);
        assert!(20. * low.log10() < -90. && high > 1e-3);
    }
}

#[test]
fn opposite_phasors_survive_unequal_levels_and_mid_fade_reversal() {
    // A four-sample separation gives exactly opposite phases at 6 kHz.
    // Carry sine and cosine independently, including the pre-existing
    // endpoint arrivals. A simple coherent crossfade would pass through zero.
    for mode in MODES {
        let (_, head) = measured(mode);
        let model = head.glider.as_ref().unwrap();
        let mut w = Work::new(model);
        for ratio in [0.125_f32, 0.5, 1., 2., 8.] {
            let (a, b) = (1. / ratio.max(1.), ratio.min(1.));
            let pulse = |lag: usize, gain| {
                let mut x = [0.; 64];
                x[lag] = gain;
                x
            };
            let left = pulse(46, a);
            let right = pulse(50, a);
            let bus_l = pulse(50, b);
            let bus_r = pulse(46, b);
            let peak = FADE * 2 / 3;
            let mut path = vec![0.; TAPS];
            path.extend(
                (1..=peak)
                    .chain((0..peak).rev())
                    .chain(1..=FADE)
                    .map(|i| mix(i as f64 / FADE as f64) as f32),
            );
            path.extend([1.; TAPS]);
            let mut power = vec![[0_f64; 2]; path.len()];
            for offset in [0., FRAC_PI_2] {
                let x: Vec<_> = (0..path.len())
                    .map(|i| (TAU * i as f64 / 8. + offset).cos() as f32)
                    .collect();
                let mut g = Glide::new();
                g.start(model.design, &mut w, [&left, &right], [&bus_l, &bus_r]);
                let mut out = vec![[0.; 2]; path.len()];
                let mut start = 0;
                for (end, reverse) in [
                    (TAPS + peak, false),
                    (TAPS + 2 * peak, true),
                    (path.len(), false),
                ] {
                    g.add(
                        model.design,
                        &mut w,
                        (&x[start..end], 1.),
                        &path[start..end],
                        reverse,
                        &mut out[start..end],
                    );
                    start = end;
                }
                assert_eq!(g.remaining, 0);
                assert_eq!(out[..TAPS], [[0.; 2]; TAPS]);
                assert_eq!(out.last(), Some(&[0.; 2]));
                for i in TAPS..path.len() {
                    for (ear, (da, db)) in [(46, 50), (50, 46)].into_iter().enumerate() {
                        let y = out[i][ear]
                            + x[i - da] * a * (1. - path[i - da])
                            + x[i - db] * b * path[i - db];
                        power[i][ear] += f64::from(y).powi(2);
                    }
                }
            }
            let floor = f64::from(a.min(b)).powi(2);
            let mut worst = 0_f64;
            for block in power[TAPS..].windows(48) {
                for e in 0..2 {
                    let mean = block.iter().map(|x| x[e]).sum::<f64>() / 48.;
                    assert!(mean.is_finite() && mean > 0.);
                    worst = worst.max(10. * (floor / mean).log10());
                }
            }
            eprintln!("{mode:?} ratio {ratio}, dip {worst}");
            assert!(worst < 1.5);
        }
    }
}

// The entire band traverses a segment at one common interpolation time.
// Minimize the sum of squared complex pressures, never the sum of minima.
fn segment_power<const N: usize>(a: &[Complex64; N], b: &[Complex64; N]) -> f64 {
    let d: [_; N] = std::array::from_fn(|i| b[i] - a[i]);
    let dot = a.iter().zip(d).map(|(x, y)| (x * y.conj()).re).sum::<f64>();
    let norm = d.iter().map(Complex64::norm_sqr).sum::<f64>();
    let t = (-dot / norm.max(1e-30)).clamp(0., 1.);
    let power = a
        .iter()
        .zip(d)
        .map(|(x, y)| (x + t * y).norm_sqr())
        .sum::<f64>();
    assert!(power.is_finite());
    power / N as f64
}

#[test]
fn simultaneous_band_power_rejects_broad_loss_and_separates_staggered_nulls() {
    let one = Complex64::new(1., 0.);
    let zero = Complex64::default();
    assert_eq!(segment_power(&[one, one], &[-one, -one]), 0.);
    assert_eq!(segment_power(&[one, zero], &[zero, one]), 0.25);
    assert_eq!(segment_power(&[one; 64], &[one; 64]), 1.);
    let mut narrow = [one; 64];
    narrow[31] = -one;
    assert_eq!(segment_power(&[one; 64], &narrow), 63. / 64.);
}

#[test]
fn low_elevation_crossover_survives_every_linear_segment() {
    // Stopping the shared LF fit at 1.5 kHz used to reverse phase near
    // these two H7 notches. Test each ear at its own crossover regression.
    for mode in MODES {
        let (mut config, head) = measured(mode);
        let model = head.glider.as_ref().unwrap();
        let profile = head.profile.as_ref().unwrap();
        let mut work = Work::new(model);
        let mut g = Glide::new();
        for order in [3, 4] {
            config.hoa_order = order;
            let pose = HeadPose::default();
            let input = impulse(&head, &config, &pose);
            for (degrees, ear, hz) in [(40_f32, 0, 2000.), (160., 1, 2500.)] {
                let (az, el) = (degrees.to_radians(), (-81_f32).to_radians());
                let radius = config.head_radius_m;
                let position = Position {
                    direction: [az, el],
                    radius,
                    dvf_radius: radius,
                    order,
                    distance: 1.,
                };
                g.rebuild(
                    model,
                    &mut work,
                    &input,
                    &profile.kernel(az, el, radius),
                    position,
                );
                // Equal midpoint quadrature across the complete 1 ERB.
                // Both regression bands have spacing below 5 Hz.
                let width = 24.7 * (1. + 0.00437 * hz);
                let freqs: [_; 64] =
                    std::array::from_fn(|i| hz + width * ((i as f64 + 0.5) / 64. - 0.5));
                let a = freqs.map(|f| pressure(work.direct[ear].iter().copied(), f));
                let b = freqs.map(|f| pressure(work.bus[ear].iter().copied(), f));
                let floor = segment_power(&a, &a).min(segment_power(&b, &b));
                assert!(floor > 1e-10);
                for reverse in [false, true] {
                    let mut h = [[0.; 2]; TAPS];
                    let mut previous = a;
                    let mut minimum = floor;
                    for k in 1..=model.design.intervals {
                        g.ears[ear].knot(model.design, &mut work, k, reverse, &mut h, ear);
                        let u = k as f64 / model.design.intervals as f64;
                        let current = std::array::from_fn(|i| {
                            a[i] * (1. - u)
                                + b[i] * u
                                + pressure(h.iter().map(|x| x[ear]), freqs[i])
                        });
                        minimum = minimum.min(segment_power(&previous, &current));
                        previous = current;
                    }
                    let loss = 10. * (floor / minimum).log10();
                    eprintln!(
                        "{mode:?} {order}OA {degrees}° reverse={reverse} 1 ERB dip {loss} dB"
                    );
                    assert!(
                        loss < 1.5,
                        "{mode:?} {order}OA {degrees}° reverse={reverse} 1 ERB dip {loss} dB"
                    );
                }
            }
        }
    }
}

#[test]
fn shared_scratch_fft_and_short_runs_match_emission_time_convolution() {
    let (head, _) = assets::prepare(&BinauralConfig::default().hybrid, 480).unwrap();
    let model = head.glider.as_ref().unwrap();
    let plan = model.design;
    let mut w = Work::new(model);
    let mut g = Glide::new();
    let mut a = [0.; 128];
    a[41] = 0.8;
    a[79] = -0.3;
    let mut b = [0.; 128];
    b[45] = -0.5;
    b[93] = 0.23;
    g.start(plan, &mut w, [&a, &b], [&b, &a]);
    // Read just three design knots. The scalar oracle deposits each input's
    // whole response at its own timestamp, with no block, ring or FFT.
    let knots = [5, 6, 7].map(|k| {
        let mut h = vec![[0.; 2]; TAPS];
        for (e, ear) in g.ears.iter_mut().enumerate() {
            ear.knot(plan, &mut w, k, false, &mut h, e);
        }
        h
    });
    let mut path = Vec::new();
    for (j, n) in [95, 96, 97, 384, 385, 1, 192, 4096].into_iter().enumerate() {
        path.extend((0..n).map(|i| {
            (5.125 + (j % 2) as f32 + 0.75 * i as f32 / n as f32) / plan.intervals as f32
        }));
    }
    let pcm: Vec<_> = (0..path.len())
        .map(|i| (i as f32 * 0.317 + 0.49).cos())
        .collect();
    let gain = -0.25;
    let mut expected = vec![[0_f64; 2]; path.len() + TAPS + 9];
    for (i, (&u, &x)) in path.iter().zip(&pcm).enumerate() {
        let t = f64::from(u) * plan.intervals as f64 - 5.;
        let k = t as usize;
        let alpha = t - k as f64;
        for (j, (left, right)) in knots[k].iter().zip(&knots[k + 1]).enumerate() {
            for e in 0..2 {
                let v = (1. - alpha) * f64::from(left[e]) + alpha * f64::from(right[e]);
                expected[i + j][e] += v * f64::from(x * gain);
            }
        }
    }
    assert!(expected.iter().flatten().any(|v| v.abs() > 1e-3));
    let initial = [0.25, -0.125];
    let mut other = Glide::new();
    other.start(plan, &mut w, [&b, &a], [&a, &b]);
    for n in [1, 95, 96, 97, 384, 480, 4096] {
        g.reset();
        assert_eq!(g.remaining, 0);
        g.start(plan, &mut w, [&a, &b], [&b, &a]);
        let mut out = vec![initial; expected.len()];
        let mut throwaway = vec![[0.; 2]; n];
        for ((x, p), y) in pcm.chunks(n).zip(path.chunks(n)).zip(out.chunks_mut(n)) {
            // Another voice can occupy these FFT scratch buffers between calls.
            other.add(plan, &mut w, (x, gain), p, true, &mut throwaway[..x.len()]);
            g.add(plan, &mut w, (x, gain), p, false, &mut y[..x.len()]);
        }
        assert_eq!(g.remaining, TAPS - 1);
        let tail = &mut out[pcm.len()..];
        g.drain(&mut tail[..TAPS - 2]);
        assert_eq!(g.remaining, 1);
        g.add(
            plan,
            &mut w,
            (&[1.], 0.),
            &[0.5],
            false,
            &mut tail[TAPS - 2..TAPS - 1],
        );
        assert_eq!(g.remaining, 0);
        g.drain(tail);
        let mut peak = 0_f64;
        for (y, h) in out.iter().zip(&expected) {
            for e in 0..2 {
                let error = f64::from(y[e]) - f64::from(initial[e]) - h[e];
                assert!(error.is_finite());
                peak = peak.max(error.abs());
            }
        }
        eprintln!("split {n}, residual {peak}");
        assert!(peak < 1e-6);
        // Leave a nonempty tail for the next reset. A stale ring would
        // contaminate the first samples of the next pass.
        g.add(plan, &mut w, (&[1.], 1.), &[0.5], false, &mut out[..1]);
        assert_eq!(g.remaining, TAPS - 1);
    }
}

// A moving filter is linear in PCM when the pose and routing timeline
// are fixed. A zero-valued block must not choose a different boundary
// kernel for the first nonzero input of the following block.
#[test]
fn pose_changes_after_silence_preserve_superposition() {
    for mode in MODES {
        let (cfg, head) = measured(mode);
        let model = head.glider.as_ref().unwrap();
        let profile = head.profile.as_ref().unwrap();
        let mut work = Work::new(model);
        let pose = HeadPose::default();
        for reverse in [false, true] {
            for n in [31, 127, 480] {
                let mut run = |first: f32, second: f32| {
                    let mut g = Glide::new();
                    let mut output = vec![[0.; 2]; 2 * n + TAPS];
                    let mut pcm = vec![0.; 2 * n];
                    pcm[n - 1] = first;
                    pcm[n] = second;
                    for (block, angle) in [-45_f32, 60.].into_iter().enumerate() {
                        let az = angle.to_radians();
                        let kernel = profile.kernel(az, 0., cfg.head_radius_m);
                        let start = block * n;
                        let weights: Vec<_> = (start + 1..=start + n)
                            .map(|i| {
                                let t = mix(i as f64 / FADE as f64);
                                if reverse { (1. - t) as f32 } else { t as f32 }
                            })
                            .collect();
                        let input = SpatialInput {
                            pcm: &pcm[start..start + n],
                            ..impulse(&head, &cfg, &pose)
                        };
                        g.render(
                            model,
                            &mut work,
                            &input,
                            Target {
                                kernel: &kernel,
                                direction: [az, 0.],
                                distance: 1.,
                                reverse,
                                weights: &weights,
                            },
                            &mut output[start..start + n],
                        );
                    }
                    g.drain(&mut output[2 * n..]);
                    output
                };
                let x = run(0.3, 0.);
                let y = run(0., -0.5);
                let xy = run(0.3, -0.5);
                let error = x
                    .iter()
                    .flatten()
                    .zip(y.iter().flatten())
                    .zip(xy.iter().flatten())
                    .map(|((x, y), xy)| (x + y - xy).abs())
                    .fold(0_f32, f32::max);
                assert!(xy.iter().flatten().any(|x| x.abs() > 1e-8));
                assert!(
                    error < 1e-6,
                    "{mode:?} reverse={reverse} frames={n} error={error}"
                );
            }
        }
    }
}

// The oracle takes the original eager path on every pose change.
// Check the whole convolution and tail, including an empty block, a
// return to the previous pose, reversals and the exact drain boundary.
#[test]
fn deferred_pose_matches_eager_knots_across_reversals_and_drain() {
    for mode in MODES {
        let (mut config, head) = measured(mode);
        let model = head.glider.as_ref().unwrap();
        let profile = head.profile.as_ref().unwrap();
        let mut work = Work::new(model);
        let mut lazy = Glide::new();
        let mut eager = Glide::new();
        let mut overflow = Glide::shared();
        let mut unrelated = Glide::shared();
        let pose = HeadPose::default();
        let mut deferred = 0;
        for step in 0_usize..180 {
            let n = [1, 31, 97, 127, 480, 384, 383, 385, 4096][step / 5 % 9];
            let az = [0.13, -0.9, 0.13, -0.9, 0.24][step % 5];
            let el = -0.36;
            config.hoa_order = if step / 11 % 2 == 0 { 3 } else { 4 };
            let radius = config.head_radius_m;
            let kernel = profile.kernel(az, el, radius);
            let position = Position {
                direction: [az, el],
                radius,
                dvf_radius: radius,
                order: config.hoa_order,
                distance: 1.,
            };
            let pcm = (0..n)
                .map(|i| match step / 5 % 4 {
                    0 if i >= 1 => 0.,
                    1 if i % 11 == 0 => 0.,
                    _ => ((i + step) as f32 * 0.33).cos(),
                })
                .collect::<Vec<_>>();
            let input = SpatialInput {
                pcm: &pcm,
                gain: if step % 17 == 0 { 0. } else { -0.5 },
                ..impulse(&head, &config, &pose)
            };
            let reverse = step % 2 == 0;
            let weights = (0..n)
                .map(|i| {
                    let k = if step % 5 == 4 && i >= n / 2 { 9. } else { 6. };
                    (k + 0.25) / model.design.intervals as f32
                })
                .collect::<Vec<_>>();
            let mut actual = vec![[0.; 2]; n];
            let mut expected = actual.clone();
            lazy.render(
                model,
                &mut work,
                &input,
                Target {
                    kernel: &kernel,
                    direction: position.direction,
                    distance: 1.,
                    reverse,
                    weights: &weights,
                },
                &mut actual,
            );
            // A different source borrows the same pair between calls.
            // Change its direction, order of traversal and output history.
            let mut scratch = vec![[0.; 2]; n];
            for (g, a, rev) in [
                (&mut unrelated, -az, !reverse),
                (&mut overflow, az, reverse),
            ] {
                let k = profile.kernel(a, el, radius);
                scratch.fill([0.; 2]);
                g.render(
                    model,
                    &mut work,
                    &input,
                    Target {
                        kernel: &k,
                        direction: [a, el],
                        distance: 1.,
                        reverse: rev,
                        weights: &weights,
                    },
                    &mut scratch,
                );
                assert!(g.ears.is_empty());
            }
            assert_eq!(scratch, actual, "{mode:?} overflow at {step}");
            if eager.position != Some(position) {
                eager.rebuild(model, &mut work, &input, &kernel, position);
            }
            eager.add(
                model.design,
                &mut work,
                (&pcm, input.gain),
                &weights,
                reverse,
                &mut expected,
            );
            // Visit every interval of trailing silence, including blocks
            // that have no signal at all. Production skips to the last.
            let start = pcm
                .iter()
                .rposition(|&x| input.gain != 0. && x != 0.)
                .map_or(0, |i| i + 1);
            for &v in &weights[start..] {
                let k = (v * model.design.intervals as f32) as usize;
                eager.fill_knot(model.design, &mut work, k, reverse);
                eager.fill_knot(model.design, &mut work, k + 1, reverse);
            }
            deferred += usize::from(lazy.position != eager.position);
            assert_eq!(lazy.remaining, eager.remaining);
            assert!(
                actual
                    .iter()
                    .flatten()
                    .zip(expected.iter().flatten())
                    .all(|(x, y)| (x - y).abs() <= 1e-6 * (1. + x.abs().max(y.abs()))),
                "{mode:?}, step {step}"
            );
        }
        assert!(deferred > 0);
        let mut actual = [[0.; 2]; TAPS];
        let mut expected = actual;
        lazy.drain(&mut actual);
        eager.drain(&mut expected);
        assert_eq!(actual, expected);
        actual.fill([0.; 2]);
        overflow.drain(&mut actual);
        assert_eq!(actual, expected);
    }
}

// Intervals skipped during silence must not change the kernels seen by a
// later impulse. These low-elevation handoffs activate the pressure guard.
#[test]
fn knot_order_and_silent_gaps_preserve_the_same_impulse() {
    for mode in MODES {
        let (mut config, head) = measured(mode);
        config.hoa_order = 3;
        let pose = HeadPose::default();
        let model = head.glider.as_ref().unwrap();
        let plan = model.design;
        let profile = head.profile.as_ref().unwrap();
        let mut work = Work::new(model);
        let radius = config.head_radius_m;
        let mut voice = Glide::new();
        // The last three also cover closely spaced weak-ear minima and
        // a near-tangential shared response. Exercising knot 1 can require
        // regenerating knot 2, including its low-frequency projection.
        for (degrees, elevation) in [
            (-150_f32, -81_f32),
            (30., -81.),
            (-55., -81.),
            (-75., -81.),
            (-63.4, -60.),
        ] {
            let (az, el) = (degrees.to_radians(), elevation.to_radians());
            let kernel = profile.kernel(az, el, radius);
            let position = Position {
                direction: [az, el],
                radius,
                dvf_radius: radius,
                order: 3,
                distance: 1.,
            };
            voice.reset();
            voice.rebuild(
                model,
                &mut work,
                &impulse(&head, &config, &pose),
                &kernel,
                position,
            );
            let direct = work.direct.clone();
            let bus = work.bus.clone();
            for reverse in [false, true] {
                let n = plan.intervals;
                let mut kernels = vec![vec![[0.; 2]; TAPS]; n + 1];
                for i in 0..=n {
                    let k = if reverse { n - i } else { i };
                    for (ear, h) in voice.ears.iter_mut().enumerate() {
                        h.knot(plan, &mut work, k, reverse, &mut kernels[k], ear);
                    }
                }
                let mut row = vec![[0.; 2]; TAPS];
                for i in 0..=n {
                    // Coprime to both 17 and 49.
                    let k = (11 * i + 3) % (n + 1);
                    for (ear, h) in voice.ears.iter_mut().enumerate() {
                        h.knot(plan, &mut work, k, !reverse, &mut row, ear);
                        h.knot(plan, &mut work, k, reverse, &mut row, ear);
                    }
                    assert_eq!(row, kernels[k], "{mode:?} reverse={reverse} knot={k}");
                }

                let path = (1..=FADE)
                    .map(|i| {
                        let m = mix(i as f64 / FADE as f64);
                        if reverse { (1. - m) as f32 } else { m as f32 }
                    })
                    .collect::<Vec<_>>();
                let mut render = |x: &[f32], chunk: usize| {
                    let mut g = Glide::new();
                    g.start(
                        plan,
                        &mut work,
                        [&direct[0], &direct[1]],
                        [&bus[0], &bus[1]],
                    );
                    let mut out = vec![[0.; 2]; FADE + TAPS];
                    for ((pcm, weights), y) in x
                        .chunks(chunk)
                        .zip(path.chunks(chunk))
                        .zip(out[..FADE].chunks_mut(chunk))
                    {
                        g.add(plan, &mut work, (pcm, 1.), weights, reverse, y);
                    }
                    g.drain(&mut out[FADE..]);
                    out
                };
                let sparse = (0..FADE)
                    .map(|i| if i % 293 == 73 { 1. } else { 0. })
                    .collect::<Vec<f32>>();
                let pilot = (0..FADE)
                    .map(|i| 0.05 + 0.04 * (i as f32 * 0.073).cos())
                    .collect::<Vec<_>>();
                let sum = sparse
                    .iter()
                    .zip(&pilot)
                    .map(|(a, b)| a + b)
                    .collect::<Vec<_>>();
                let a = render(&sparse, 97);
                let b = render(&pilot, 480);
                let z = render(&sum, 480);
                let error = a
                    .iter()
                    .flatten()
                    .zip(b.iter().flatten())
                    .zip(z.iter().flatten())
                    .map(|((a, b), z)| (a + b - z).abs())
                    .fold(0_f32, f32::max);
                assert!(error < 3e-6, "{mode:?} reverse={reverse} error={error}");
            }
        }
    }
}

#[test]
fn projected_guard_keeps_the_shoulder_and_rejects_high_frequency_leakage() {
    let plan = Design::new(SINGLE_INTERVALS);
    let mut tmp = [[0.; HALF]; 2];
    let mut original = [0.; TAPS];
    original[REFERENCE_DELAY] = 0.5;
    for centre in [REFERENCE_DELAY, HALF, TAPS - REFERENCE_DELAY] {
        for phase in [0.3_f64, 1.2] {
            let mut correction = std::array::from_fn(|i| {
                let t = i as f64 - centre as f64;
                let tone = |hz: f64| (TAU * hz * t / f64::from(SAMPLE_RATE_HZ) + phase).cos();
                ((-((t / 24.).powi(2))).exp() * (0.05 * tone(2650.) + 0.025 * tone(9310.))) as f32
            });
            plan.reject_low(&mut correction, &mut tmp);
            let mut out: [f32; TAPS] = std::array::from_fn(|i| original[i] + correction[i]);
            plan.limit_guard(&mut out, &original, &mut tmp);
            let residual: [f32; TAPS] = std::array::from_fn(|i| out[i] - original[i]);
            let response = |x: &[f32], hz| pressure(x.iter().copied(), hz).norm();
            let ratio = response(&residual, 2650.) / response(&correction, 2650.);
            assert!((0.96..1.04).contains(&ratio));
            assert!(response(&residual, 9310.) < 0.03 * response(&correction, 9310.));
            let first = residual
                .iter()
                .enumerate()
                .map(|(i, &x)| i as f64 * f64::from(x))
                .sum::<f64>();
            assert!(response(&residual, 0.) < 1e-6 && first.abs() < 1e-4);
            for k in 1..=60 {
                assert!(response(&residual, k as f64 * 25.) < 10_f64.powf(-90. / 20.));
            }
        }
    }
}

#[test]
fn phase_unwrap_matches_per_bin_rounding_at_ties_and_after_many_turns() {
    let mut seed = 0x6d6f_6f6eu32;
    for j in 0..32 {
        let mut actual = [0_f32; BINS];
        for (i, v) in actual.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = match j {
                0 => [0., 0.5, -0., -0.5, 0., f32::from_bits(1)][i % 6],
                1 => [-0.5, -0.25, 0., 0.25][i % 4],
                2 => [0.5, 0.25, 0., -0.25][i % 4],
                3 => [0.5_f32.next_down(), -0., -0.5_f32, -0.5_f32.next_down()][i % 4],
                _ => seed as i32 as f32 / 4294967296.,
            };
        }
        let mut expected = actual;
        for k in 1..BINS {
            expected[k] += (expected[k - 1] - expected[k]).round();
        }
        unwrap_phase(&mut actual);
        for (a, b) in actual.iter().zip(expected) {
            assert!((a - b).abs() <= 1e-6 * (1. + a.abs().max(b.abs())));
        }
    }
}
