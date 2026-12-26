//! Control thread only. Real cepstrum with a causal lifter.
use rustfft::{FftPlanner, num_complex::Complex32 as C};
pub(crate) fn minimum_phase(magnitude: &[f32], taps: usize) -> Vec<f32> {
    let n = magnitude.len();
    let mut planner = FftPlanner::new();
    let mut spectrum: Vec<_> = magnitude
        .iter()
        .map(|v| C::new(v.max(1e-6).ln(), 0.))
        .collect();
    let inv = planner.plan_fft_inverse(n);
    inv.process(&mut spectrum);
    for (i, v) in spectrum.iter_mut().enumerate() {
        let weight = if i == 0 || i == n / 2 {
            1.
        } else if i < n / 2 {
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
/// Input is uniform, DC through Nyquist in dB, at 48 kHz.
pub fn inverse(measured_db: &[f32], taps: usize) -> Option<Vec<f32>> {
    if !(2..=65536).contains(&taps)
        || measured_db.len() < 2
        || !measured_db.iter().all(|x| x.is_finite())
    {
        return None;
    }
    let n = (taps * 8).next_power_of_two();
    let mut mag = vec![1.; n];
    let mut sums = vec![0f64; measured_db.len() + 1];
    for (i, v) in measured_db.iter().enumerate() {
        sums[i + 1] = sums[i] + f64::from(*v);
    }
    for i in 0..=n / 2 {
        let idx = i * (measured_db.len() - 1) / (n / 2);
        let db = if i * 48000 > 10000 * n {
            let end = (2 * idx + 1).min(measured_db.len());
            ((sums[end] - sums[idx / 2]) / (end - idx / 2) as f64) as f32
        } else {
            measured_db[idx]
        };
        mag[i] = 10f32.powf((-db).clamp(-60., 6.) / 20.);
        mag[(n - i) % n] = mag[i];
    }
    let mut result = minimum_phase(&mag, taps);
    let mut actual = vec![C::default(); n];
    for (c, x) in actual.iter_mut().zip(&result) {
        c.re = *x;
    }
    FftPlanner::new().plan_fft_forward(n).process(&mut actual);
    let scale = (10f32.powf(0.3) / actual.iter().map(|x| x.norm()).fold(0., f32::max)).min(1.);
    for x in &mut result {
        *x *= scale;
    }
    Some(result)
}
