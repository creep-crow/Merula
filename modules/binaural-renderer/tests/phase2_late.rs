//! End-to-end room checks. The impulse passes through the normal spatial
//! renderer. Only the synthetic headless diffuse return is compared with
//! sinc. Measured BRIRs and head-shadowed direct paths need other references.
use nsp_binaural::{BedChannel, BedSlice, BinauralConfig, BinauralEngine, ObjectSlice, SceneFrame};
use rustfft::{FftPlanner, num_complex::Complex64};
use std::f64::consts::TAU;

const FS: f64 = 48_000.;
const START: usize = 48 + 2400;
const FFT: usize = 65_536;
const BANDS: usize = 12;

fn impulse(rt60: f32, frames: usize, offset: usize) -> Vec<[f32; 2]> {
    render(rt60, frames, offset, None)
}

fn render(rt60: f32, frames: usize, offset: usize, ray: Option<[f64; 3]>) -> Vec<[f32; 2]> {
    let mut cfg = BinauralConfig::reference();
    cfg.block_frames = frames;
    cfg.equal_loudness_match = false;
    cfg.hybrid.drr_front_protect_db = 0.;
    cfg.hybrid.rt60_mid_s = rt60;
    cfg.hybrid.externalization = 1.;
    let mut engine = BinauralEngine::new(cfg, Default::default()).unwrap();
    let mut output = Vec::new();
    let mut mono = vec![0.; frames];
    let (mut l, mut r) = (vec![0.; frames], vec![0.; frames]);
    let end = START + (rt60 * FS as f32).round() as usize;
    for b in 0..=(end + offset + 2 * frames) / frames {
        if b == offset / frames {
            mono[offset % frames] = 1.;
        }
        let object = [ObjectSlice {
            slot_id: 0,
            generation: 1,
            gain: 1.,
            raw_xyz_m: ray.unwrap_or([0., 0., -1.]),
            pcm: &mono,
        }];
        let bed = [BedSlice {
            channel: BedChannel::FrontCenter,
            pcm: &mono,
        }];
        let scene = SceneFrame {
            frames,
            seq: b as u64,
            discontinuity: false,
            objects: if ray.is_some() { &object } else { &[] },
            beds: if ray.is_none() { &bed } else { &[] },
            lfe: None,
        };
        engine.process_block(&scene, &mut l, &mut r).unwrap();
        if b == offset / frames {
            assert_eq!(engine.tail_frames(), end);
        }
        output.extend(l.iter().zip(&r).map(|(&l, &r)| [l, r]));
        mono.fill(0.);
    }
    assert_eq!(
        output.iter().rposition(|y| *y != [0.; 2]),
        Some(offset + end)
    );
    // The default 5 m long axis gives a 700-frame last centred wall.
    // Reject a missing scattering interval even if the late field alone
    // happens to have the right decay.
    let bridge = &output[offset + 796..offset + START];
    assert!(
        bridge
            .windows(128)
            .all(|window| { window.iter().flatten().any(|s| s.abs() > 1e-7) })
    );
    output[offset + START..=offset + end].to_vec()
}

// Integrate complex cross power and both auto powers *before* dividing.
// Twelve contiguous, nonoverlapping third-octave bands cover 500..8000 Hz.
// Also sweep octave centres independently in the pre-existing T8 check.
fn signed_bands(signals: &[&[[f32; 2]]]) -> ([f64; BANDS], [f64; BANDS]) {
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    let mut ll = [0.; BANDS];
    let mut rr = [0.; BANDS];
    let mut lr = [0.; BANDS];
    let mut theory = [0.; BANDS];
    let mut count = [0.; BANDS];
    for &signal in signals {
        let [left, right] = [0, 1].map(|ear| {
            let mut bins = vec![Complex64::default(); FFT];
            let mut energy = 0.;
            for (bin, pair) in bins.iter_mut().zip(signal) {
                bin.re = f64::from(pair[ear]);
                energy += bin.re * bin.re;
            }
            fft.process(&mut bins);
            // Real one-sided spectrum: count DC and Nyquist once. A
            // duplicated endpoint breaks the time-domain power identity.
            let positive = bins[1..FFT / 2].iter().map(|x| x.norm_sqr()).sum::<f64>();
            let spectral =
                (2. * positive + bins[0].norm_sqr() + bins[FFT / 2].norm_sqr()) / FFT as f64;
            assert!((energy - spectral).abs() < 1e-11 * energy);
            bins
        });
        for i in 0..=FFT / 2 {
            let f = i as f64 * FS / FFT as f64;
            if !(500.0..8000.0).contains(&f) {
                continue;
            }
            let band = (3. * (f / 500.).log2()).floor() as usize;
            let kd = TAU * f * 0.175 / 343.;
            ll[band] += left[i].norm_sqr();
            rr[band] += right[i].norm_sqr();
            lr[band] += (left[i] * right[i].conj()).re;
            theory[band] += kd.sin() / kd;
            count[band] += 1.;
        }
    }
    (
        std::array::from_fn(|i| lr[i] / (ll[i] * rr[i]).sqrt()),
        std::array::from_fn(|i| theory[i] / count[i]),
    )
}

fn error(ic: [f64; BANDS], target: [f64; BANDS]) -> f64 {
    (ic.into_iter()
        .zip(target)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        / BANDS as f64)
        .sqrt()
}

// Independent octave-centred pressure probes. Sum energy over the two
// ears and the six directions before the Schroeder reverse integration.
fn band_decay(rays: &[Vec<[f32; 2]>; 6], frequency: f64) -> f64 {
    let omega = TAU * frequency / FS;
    let alpha = omega.sin() / (2. * 2_f64.sqrt());
    let mut energy = vec![0.; rays[0].len()];
    for ray in rays {
        for ear in [0, 1] {
            let (mut x1, mut x2, mut y1, mut y2) = (0., 0., 0., 0.);
            for (power, pair) in energy.iter_mut().zip(ray) {
                let x = f64::from(pair[ear]);
                let y =
                    (alpha * (x - x2) + 2. * omega.cos() * y1 - (1. - alpha) * y2) / (1. + alpha);
                *power += y * y;
                (x2, x1, y2, y1) = (x1, x, y1, y);
            }
        }
    }
    for i in (0..energy.len() - 1).rev() {
        energy[i] += energy[i + 1];
    }
    let at = |db: f64| {
        energy
            .iter()
            .position(|&e| e < energy[0] * 10f64.powf(db / 10.))
            .unwrap()
    };
    3. * (at(-25.) - at(-5.)) as f64 / FS
}

#[test]
fn g6_signed_coherence_and_decay_in_the_rendered_diffuse_field() {
    for rt in [0.1, 0.15, 0.2, 0.28, 0.4, 0.56, 0.8] {
        let signal = impulse(rt, 480, 0);
        let (measured, expected) = signed_bands(&[&signal]);
        let rms = error(measured, expected);
        let mut edc = vec![0.; signal.len() + 1];
        for (i, &[l, r]) in signal.iter().enumerate().rev() {
            edc[i] = edc[i + 1] + f64::from(l).powi(2) + f64::from(r).powi(2);
        }
        let at = |db: f64| {
            edc.iter()
                .position(|e| *e <= edc[0] * 10f64.powf(db / 10.))
                .unwrap()
        };
        let decay = 3. * (at(-25.) - at(-5.)) as f64 / FS;
        eprintln!(
            "RT60={rt:.3} T20 fit={decay:.6} stereo power={:.7} signed IC rms={rms:.6}",
            edc[0]
        );
        assert!((decay / f64::from(rt) - 1.).abs() < 0.15);
        assert!((edc[0] / 0.026 - 1.).abs() < 0.03);
        assert!(rms < 0.15, "{measured:?} vs {expected:?}");
        if rt == 0.28 {
            // Exercise the same analysis with genuinely damaged samples.
            let mono: Vec<_> = signal.iter().map(|s| [s[0]; 2]).collect();
            let flipped: Vec<_> = signal.iter().map(|s| [s[0], -s[1]]).collect();
            assert!(error(signed_bands(&[&mono]).0, expected) > 0.15);
            assert!(error(signed_bands(&[&flipped]).0, expected) > 0.15);
        }
    }
}

#[test]
fn g6_isotropic_field_uses_power_averaging_before_coherence() {
    // Equal-area octahedral quadrature is exact for the quadratic products
    // of the first-order input basis. Excite the six rays separately; a
    // coherent sum before computing the spectra would erase all dipoles.
    for rt in [0.1, 0.15, 0.2, 0.28, 0.4, 0.56, 0.8] {
        let rays: [_; 6] = std::array::from_fn(|i| {
            let mut xyz = [0.; 3];
            xyz[i / 2] = if i % 2 == 0 { 1. } else { -1. };
            render(rt, 480, 479, Some(xyz))
        });
        for pair in rays.chunks_exact(2) {
            let dipole = pair[0]
                .iter()
                .flatten()
                .zip(pair[1].iter().flatten())
                .map(|(a, b)| f64::from(a - b).powi(2))
                .sum::<f64>();
            assert!(dipole > 0.01, "collapsed directional input: {dipole}");
        }
        let (actual, expected) = signed_bands(&rays.each_ref().map(Vec::as_slice));
        let rms = error(actual, expected);
        let t20 = [500., 1000., 2000., 4000., 8000., 16000.].map(|f| band_decay(&rays, f));
        eprintln!("isotropic RT60={rt:.3} signed IC rms={rms:.6} octave T20 {t20:.6?}");
        assert!(rms < 0.15, "{actual:?} vs {expected:?}");
        assert!(t20.iter().all(|d| (d / f64::from(rt) - 1.).abs() < 0.15));
        assert!(t20[5] < t20[0], "missing high-frequency absorption");
    }
}

#[test]
fn moving_the_impulse_across_callbacks_preserves_every_tail_sample() {
    // START straddles a callback boundary for each of these timelines.
    let reference = impulse(0.28, 480, 0);
    for (frames, offset) in [(127, 126), (480, 479), (1021, 2005)] {
        let shifted = impulse(0.28, frames, offset);
        assert_eq!(shifted.len(), reference.len());
        for (i, (actual, expected)) in shifted.iter().zip(&reference).enumerate() {
            assert_eq!(actual, expected, "block={frames} lag={i}");
        }
    }
}
