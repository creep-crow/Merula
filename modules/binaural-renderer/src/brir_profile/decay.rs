//! Estimate the decay on the control thread. A single envelope per speaker
//! protects the interaural level difference throughout the tail.

use crate::SAMPLE_RATE_HZ;
use std::f64::consts::PI;

const FS: usize = SAMPLE_RATE_HZ as usize;
pub(super) const PRE_ROLL: usize = FS / 1000;

/// A joint two-ear Lundeby fit for one emitter before optional RT shortening.
#[derive(Debug, Clone, Copy)]
pub struct DecayEstimate {
    pub noise_power: f64,
    pub rt60_s: f64,
    /// Fractional intersection relative to the prepared matrix origin.
    pub intersection: f64,
}

/// Search above the leading noise as well as at −50 dB relative to this
/// ear's own peak. A quiet first arrival can precede a much louder bounce.
/// An uncertain onset should cost a little extra pre-roll, not lost sound.
pub(super) fn arrival(ir: &[f32]) -> Option<usize> {
    let peak = ir.iter().fold(0_f32, |m, x| m.max(x.abs()));
    let candidate = ir.iter().position(|x| x.abs() > peak * 10_f32.powf(-2.5))?;
    if candidate == 0 {
        return Some(0);
    }
    // A median ignores isolated transients. Check both ends of the
    // lead-in so a weak attack filling the first ms does not mask itself.
    let median = |samples: &[f32]| {
        let mut window = [0.; PRE_ROLL];
        for (x, y) in window.iter_mut().zip(samples) {
            *x = y.abs();
        }
        let (_, level, _) =
            window[..samples.len()].select_nth_unstable_by(samples.len() / 2, f32::total_cmp);
        *level
    };
    let lead = median(&ir[..candidate.min(PRE_ROLL)]);
    let before = median(&ir[candidate.saturating_sub(PRE_ROLL)..candidate]);
    let floor = lead.min(before);
    if candidate > PRE_ROLL && floor > 0. {
        // A sustained signal present at tap zero leaves no measurable
        // pre-roll. Use the last tenth, not just the often-windowed end,
        // as a conservative cross-check before discarding the beginning.
        let tail = &ir[ir.len() * 9 / 10..];
        let rms =
            (tail.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
        if f64::from(ir[0].abs().min(lead)) > 8. * rms {
            return Some(0);
        }
    }
    let first = ir[..candidate]
        .iter()
        .position(|x| x.abs() > 8. * floor)
        .unwrap_or(candidate);
    if floor > 0. {
        // A wavefront can persist below the isolated peak gate. Inspect
        // only samples BEFORE that peak so a strong reflection cannot
        // also fire the weaker detector through a straddling window.
        // Use 10 dB over the robust floor in an 8-sample (1/6 ms) window.
        const N: usize = 8;
        let limit = N as f64 * 10. * f64::from(floor).powi(2);
        if let Some(i) = ir[..first]
            .windows(N)
            .position(|w| w.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() > limit)
        {
            // Align to the first distinguishable tap, not the window end.
            let leading = ir[i..i + N]
                .iter()
                .position(|x| x.abs() > 2. * floor)
                .unwrap_or(0);
            return Some(i + leading);
        }
    }
    Some(first)
}

fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len() as f64
}

fn fit(energy: &[f64], window: usize, noise: f64) -> Option<DecayEstimate> {
    let mut n = 0.;
    let (mut sx, mut sy, mut sxx, mut sxy, mut syy) = (0., 0., 0., 0., 0.);
    for (index, block) in energy.chunks_exact(window).enumerate() {
        let power = mean(block);
        if power <= 10. * noise {
            break;
        }
        let x = (index as f64 + 0.5) * window as f64;
        let y = 10. * power.log10();
        n += 1.;
        sx += x;
        sy += y;
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
    }
    // A few isolated echoes or flat background noise do not establish an RT.
    if n < 4. {
        return None;
    }
    let xy = n * sxy - sx * sy;
    let xx = n * sxx - sx * sx;
    let yy = n * syy - sy * sy;
    let slope = xy / xx;
    if slope >= 0. || -slope * (n - 1.) * (window as f64) < 10. || xy * xy < 0.8 * xx * yy {
        return None;
    }
    let intercept = (sy - slope * sx) / n;
    Some(DecayEstimate {
        noise_power: noise,
        rt60_s: -60. / (slope * FS as f64),
        intersection: (10. * noise.log10() - intercept) / slope,
    })
}

fn lundeby(energy: &[f64]) -> Option<DecayEstimate> {
    let end = energy.len();
    // Require at least four complete initial 30 ms windows. Subdividing a
    // short filter into smaller bins can misclassify resampler ringing as
    // an actual room decay and cut a valid impulse or reflection.
    let mut window = FS * 30 / 1000;
    if end < 4 * window {
        return None;
    }
    // Last 10% for the initial stationary noise estimate. A digital zero
    // floor gives a fit but cannot trim samples at an artificial noise knee.
    let mut noise = mean(&energy[end * 9 / 10..]).max(f64::MIN_POSITIVE);
    let mut estimate = fit(energy, window, noise)?;
    for _ in 0..5 {
        // Three integration windows per 10 dB of attenuation.
        let ten_db = estimate.rt60_s * FS as f64 / 6.;
        window = ((ten_db / 3.).round() as usize).clamp(PRE_ROLL / 2, end / 8);
        let after = (estimate.intersection + ten_db).ceil() as usize;
        if after < end - window {
            noise = mean(&energy[after..]).max(f64::MIN_POSITIVE);
        }
        let next = fit(energy, window, noise)?;
        let delta = (next.intersection - estimate.intersection).abs();
        estimate = next;
        if delta < PRE_ROLL as f64 {
            break;
        }
    }
    Some(estimate)
}

/// Returns the measured energy before the optional shortening. Keeping the
/// normalization independent of user trim avoids boosting the direct sound.
pub(super) fn shape(
    ir: &mut [Vec<f32>; 2],
    onset: usize,
    trim: Option<f32>,
) -> (f64, Option<DecayEstimate>) {
    let count = ir[0].len().max(ir[1].len());
    let mut energy = vec![0_f64; count];
    for ear in ir.iter() {
        for (p, x) in energy.iter_mut().zip(ear) {
            *p += f64::from(*x).powi(2);
        }
    }
    let peak = energy
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |x| x.0);
    let start = (onset + PRE_ROLL).max(peak);
    let Some(mut fit) = energy.get(start..).and_then(lundeby) else {
        return (energy.iter().sum(), None);
    };
    fit.intersection += start as f64;
    let mut end = (fit.intersection.ceil() as usize).min(count);
    // Only crop if the recording extends into the estimated noise floor.
    // Preserve late discrete reflections that violate the fitted decay.
    if end < start + PRE_ROLL
        || count - end < PRE_ROLL
        || energy[end..].iter().any(|v| *v > 100. * fit.noise_power)
    {
        end = count;
    }
    let fade = if end < count {
        PRE_ROLL.min(end - start)
    } else {
        0
    };
    let mut total = energy[..start].iter().sum::<f64>();
    // A zero-second user trim means "fade out at the fitted intersection".
    // Keep the reciprocal finite so this remains a normal bounded ramp in
    // debug and release builds rather than relying on an infinity -> zero
    // floating-point conversion.
    let ratio = trim.filter(|t| f64::from(*t) < fit.rt60_s).map_or(1., |t| {
        let trim_s = f64::from(t.abs()).max(1. / FS as f64);
        let extra = trim_s.recip() - 1. / fit.rt60_s;
        10_f64.powf(-3. * extra / FS as f64)
    });
    let mut weight = 1.;
    for (index, p) in energy[..end].iter().enumerate().skip(start) {
        let hann = if index >= end - fade {
            0.5 - 0.5 * (PI * (end - 1 - index) as f64 / fade as f64).cos()
        } else {
            1.
        };
        total += p * hann * hann;
        for ear in ir.iter_mut() {
            if let Some(x) = ear.get_mut(index) {
                *x *= (hann * weight) as f32;
            }
        }
        weight *= ratio;
    }
    for ear in ir.iter_mut() {
        ear.truncate(end);
    }
    (total, Some(fit))
}
