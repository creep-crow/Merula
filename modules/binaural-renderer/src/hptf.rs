//! Control thread only. Real cepstrum with a causal lifter.
use rustfft::{FftPlanner, num_complex::Complex32 as C};
use std::f64::consts::PI;

pub(crate) fn minimum_phase_with_planner(
    planner: &mut FftPlanner<f32>,
    magnitude: &[f32],
    taps: usize,
) -> Vec<f32> {
    let n = magnitude.len();
    let mut spectrum: Vec<_> = magnitude
        .iter()
        .map(|v| C::new(v.max(1e-6).ln(), 0.))
        .collect();
    let inv = planner.plan_fft_inverse(n);
    inv.process(&mut spectrum);
    for (i, v) in spectrum.iter_mut().enumerate() {
        let weight = if i == 0 || i * 2 == n {
            1.
        } else if i * 2 < n {
            2.
        } else {
            0.
        };
        *v = C::new(weight * v.re / n as f32, 0.);
    }
    planner.plan_fft_forward(n).process(&mut spectrum);
    for v in &mut spectrum {
        *v = v.exp();
    }
    inv.process(&mut spectrum);
    spectrum
        .iter()
        .take(taps)
        .map(|x| x.re / n as f32)
        .collect()
}
/// Single measurement, uniformly spaced in Hz from DC through 24 kHz, in dB.
/// The returned causal impulse belongs in the downstream headphone EQ.
pub fn inverse(measured_db: &[f32], taps: usize) -> Option<Vec<f32>> {
    if !(2..=65536).contains(&taps)
        || measured_db.len() < 2
        || !measured_db.iter().all(|x| x.is_finite())
    {
        return None;
    }
    // Integrate the piecewise-linear measurement curve. Fractional bounds
    // avoid stair steps on coarse measurement grids and at the Nyquist edge.
    let last = measured_db.len() - 1;
    let db = |i: usize| f64::from(measured_db[i]).clamp(-60., 60.);
    let mut sums = vec![0.; measured_db.len()];
    for i in 1..=last {
        sums[i] = sums[i - 1] + (db(i - 1) + db(i)) * 0.5;
    }
    let integral = |p: f64| {
        let i = (p as usize).min(last - 1);
        let t = p - i as f64;
        sums[i] + t * (db(i) + 0.5 * t * (db(i + 1) - db(i)))
    };
    let n = (taps * 8).next_power_of_two().max(4096);
    let mut mag = vec![1.; n];
    let narrow = 2f64.powf(1. / 24.);
    for i in 0..=n / 2 {
        let center = i as f64 * last as f64 / (n / 2) as f64;
        let average = |ratio: f64| {
            if i == 0 {
                return db(0);
            }
            let lo = center / ratio;
            let hi = (center * ratio).min(last as f64);
            (integral(hi) - integral(lo)) / (hi - lo)
        };
        // Blend 1/12-octave and two-octave smoothers over 6–8 kHz. Both
        // the weight and its slope are continuous at the band edges.
        let hz = i as f64 * 48000. / n as f64;
        let t = (hz.clamp(6000., 8000.) / 6000.).ln() / (8f64 / 6.).ln();
        let blend = t * t * (3. - 2. * t);
        let measured = average(narrow) * (1. - blend) + average(2.) * blend;
        mag[i] = 10f64.powf((-measured).clamp(-60., 6.) / 20.) as f32;
        mag[(n - i) % n] = mag[i];
    }
    let mut result = minimum_phase_with_planner(&mut FftPlanner::new(), &mag, taps);
    // The normalized autocorrelation of a sine window has a nonnegative
    // frequency kernel. Tapering with it controls truncation ripple locally
    // without moving a remote 0 dB passband to compensate one narrow peak.
    for (i, x) in result.iter_mut().enumerate() {
        let t = i as f64 / taps as f64;
        let (s, c) = (PI * t).sin_cos();
        *x *= ((1. - t) * c + s / PI) as f32;
    }
    Some(result)
}
