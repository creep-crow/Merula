//! A smooth two-branch control, injected as ordinary FOA samples. Calibration
//! sees the network and pulse layout, never the output or the crossfade
//! coefficients under test. All measured frames traverse Room::add, including
//! the production delay rings, live FDN, DVN and overlapping reads.
use super::{Bridge, Readout};
use crate::room::{
    Room,
    late::{project, scatter::Network, velvet::Velvet},
    prepare_room,
};
use crate::{BinauralConfig, HeadPose};
use rustfft::{Fft, FftPlanner, num_complex::Complex64 as C};
use std::f64::consts::{FRAC_PI_2, TAU};

const N: usize = 65_536;
const WINDOW: usize = 480;
const FS: f64 = 48_000.;
const LAST: usize = 48 + 700 + 48; // The deepest wall is 5 m, including ear margin.
const DEFAULT_MIX: usize = 48 + 2400;
const FITTED_MIX: usize = 48 + 1152;
const XFADE: usize = 320;
const STEP: usize = 32;
const BANDS: [f64; 5] = [500., 1000., 2000., 4000., 8000.];
const STRIDE: usize = 8192;
type Spectrum = Vec<C>;

// Independently form both expected transfer rows of the coupling. The
// specular paths are deliberately unexcited on this smooth control.
fn calibration(ear: usize, fft: &dyn Fft<f64>, mix: usize) -> [[Spectrum; 2]; 4] {
    let layout = Bridge::new();
    let read = Readout::new(0.28, LAST);
    let mut coupling = vec![C::default(); N];
    for i in 0..10 {
        let ap = if i == 0 {
            0.68
        } else {
            (1. - 0.68_f64.powi(2)) * (-0.68_f64).powi(i as i32 - 1)
        };
        coupling[mix - i * STEP].re = ap * (FRAC_PI_2 * i as f64 / 10.).cos();
    }
    let norm = coupling.iter().map(|v| v.norm_sqr()).sum::<f64>().sqrt();
    for v in &mut coupling {
        *v /= norm;
    }
    fft.process(&mut coupling);

    std::array::from_fn(|channel| {
        let mut basis = [0.; 4];
        basis[channel] = 1.;
        let injection = project(basis);
        let mut wall = vec![C::default(); N];
        for i in 1..=(mix - LAST) / STEP {
            let ray = &layout.rays[i];
            let lag = mix - i * STEP + ray.jitter[ear];
            let theta = FRAC_PI_2 * (i as f64 / 10.).min(1.);
            wall[lag].re += theta.sin() * f64::from(injection[i * 5 % 8] * ray.sign * read.scatter);
        }
        fft.process(&mut wall);

        // Characterise the physical network separately from the timing
        // and mixing logic. A full period also settles its longest pole.
        let mut fdn = Network::new();
        let mut dvn = Velvet::new();
        let mut tail = vec![C::default(); N];
        for (t, z) in tail.iter_mut().enumerate() {
            let x = if t == 0 { injection } else { [0.; 8] };
            let field = fdn.step(t, x);
            let p = dvn.pickup(t, x, field)[ear];
            z.re = f64::from(p[1] * read.gains[0] + p[2] * read.gains[1]);
        }
        fft.process(&mut tail);
        for (z, &h) in tail.iter_mut().zip(&coupling) {
            *z *= h;
        }
        [wall, tail]
    })
}

fn control(mix: usize) -> (Spectrum, Spectrum, Vec<f64>) {
    let mut a = vec![C::default(); N];
    let mut b = a.clone();
    let mut reference = vec![0.; N];
    for (band, frequency) in BANDS.into_iter().enumerate() {
        for t in 0..STRIDE {
            let index = band * STRIDE + t;
            let phase = (t as f64 - 1600.) / FS;
            let env = 10_f64.powf(-3. * phase / 0.28);
            let (s, c) = (TAU * frequency * phase).sin_cos();
            let u = ((t as f64 - (mix - XFADE) as f64) / XFADE as f64).clamp(0., 1.);
            let (late, early) = (u * FRAC_PI_2).sin_cos();
            a[index].re = early * env * c;
            b[index].re = late * env * s;
            reference[index] = env * c;
        }
    }
    (a, b, reference)
}

// Solve a two-row least-norm pressure calibration at each frequency. This
// makes both paths deliver known decaying quadratures at one ear. The other
// ear is measured independently. This is test-only stimulus generation.
fn stimulus(ear: usize, mix: usize) -> (Vec<[f32; 4]>, Vec<f64>, Vec<f64>) {
    let (mut a, mut b, reference) = control(mix);
    let target = a.iter().zip(&b).map(|(x, y)| x.re + y.re).collect();
    let mut planner = FftPlanner::new();
    let fft = planner.plan_fft_forward(N);
    let inv = planner.plan_fft_inverse(N);
    let rows = calibration(ear, fft.as_ref(), mix);
    fft.process(&mut a);
    fft.process(&mut b);
    let mut samples = vec![[0.; 4]; N];
    let mut spectra: [Spectrum; 4] = std::array::from_fn(|_| vec![C::default(); N]);
    for k in 0..=N / 2 {
        let mut ee = 0.;
        let mut ll = 0.;
        let mut el = C::default();
        for [e, l] in &rows {
            ee += e[k].norm_sqr();
            ll += l[k].norm_sqr();
            el += e[k] * l[k].conj();
        }
        let det = ee * ll - el.norm_sqr();
        assert!(det > 1e-12 * ee * ll);
        let u = (a[k] * ll - b[k] * el) / det;
        let v = (b[k] * ee - a[k] * el.conj()) / det;
        for (out, [e, l]) in spectra.iter_mut().zip(&rows) {
            let x = e[k].conj() * u + l[k].conj() * v;
            out[k] = x;
            if k != 0 && k != N / 2 {
                out[N - k] = x.conj();
            }
        }
    }
    for (channel, mut bins) in spectra.into_iter().enumerate() {
        inv.process(&mut bins);
        for (frame, value) in samples.iter_mut().zip(bins) {
            let level = value.re / N as f64;
            assert!(level.is_finite() && level.abs() < 1e6);
            frame[channel] = level as f32;
        }
    }
    (samples, reference, target)
}

fn worst_window(signal: &[f64], control: &[f64]) -> f64 {
    let power = |x: &[f64]| x.iter().map(|s| s * s).sum::<f64>();
    signal
        .windows(WINDOW)
        .zip(control.windows(WINDOW))
        .map(|(x, y)| {
            let d = 10. * (power(x) / power(y)).log10();
            assert!(!d.is_nan());
            d.abs()
        })
        .fold(0., f64::max)
}

#[test]
fn g6_room_handoff_meets_continuous_reference_across_arbitrary_block_splits() {
    check_handoff(DEFAULT_MIX);
}

#[test]
fn g6_fitted_room_handoff_meets_continuous_reference_across_arbitrary_block_splits() {
    check_handoff(FITTED_MIX);
}

fn check_handoff(mix: usize) {
    let mut worst_db = 0_f64;
    let mut worst_residual = 0_f64;
    for ear in 0..2 {
        let (drive, reference, target) = stimulus(ear, mix);
        let mut cfg = BinauralConfig::reference().hybrid;
        cfg.externalization = 1.;
        let mut room = Room::new_precomputed(&cfg, prepare_room(&cfg));
        if mix != DEFAULT_MIX {
            assert!(room.banks[0].late.set_mixing_frame(mix));
        }
        assert_eq!(room.banks[0].late.mixing_frame(), mix);
        let mut render = |chunk: usize| {
            let mut out = vec![[0.; 2]; N];
            for (send, y) in drive.chunks(chunk).zip(out.chunks_mut(chunk)) {
                room.add(send, y, &HeadPose::default());
            }
            out.into_iter()
                .map(|x| f64::from(x[ear]))
                .collect::<Vec<_>>()
        };
        // First period primes the running delays. Neither measured period
        // resets, so the two callback sizes hit different switch phases.
        render(480);
        for block in [127, 480] {
            let output = render(block);
            for (band, frequency) in BANDS.into_iter().enumerate() {
                let switch = band * STRIDE + mix;
                let range = switch - XFADE - WINDOW..switch + WINDOW;
                let observed = &output[range.clone()];
                let smooth = &reference[range.clone()];
                let residual = observed
                    .iter()
                    .zip(&target[range])
                    .map(|(x, y)| (x - y).abs())
                    .fold(0., f64::max);
                let db = worst_window(observed, smooth);
                worst_db = worst_db.max(db);
                worst_residual = worst_residual.max(residual);
                assert!(
                    db < 0.5 && residual < 1e-4,
                    "mix={mix} ear={ear} block={block} Hz={frequency} dB={db} residual={residual}"
                );
                let mut missing = observed.to_vec();
                missing[WINDOW..2 * WINDOW].fill(0.);
                assert!(worst_window(&missing, smooth) > 0.5);
                let mut duplicated = observed.to_vec();
                duplicated.copy_within(..WINDOW, WINDOW);
                assert!(worst_window(&duplicated, smooth) > 0.5);
            }
        }
    }
    eprintln!(
        "G6 live room 10 ms windows: worst={worst_db:.6} dB sample residual={worst_residual:.3e} mix={mix}"
    );
}
