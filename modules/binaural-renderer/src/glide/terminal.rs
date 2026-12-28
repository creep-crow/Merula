//! Match the pressure slope near the endpoints of a handoff. A stationary
//! minimum can survive interpolation yet disappear when different taps
//! carry different emission times. No source samples or history are used.
use super::{Bin, C, FADE, FFT, SAMPLE_RATE_HZ, TAPS, Work, ZERO, design::Design, magnitude, mix};
use crate::direct_path::REFERENCE_DELAY;

// Below this fraction of the first target pressure a fitted direct
// minimum receives the full projection budget.
const DEEP: f32 = 1. / 16.;

struct Arrival {
    weights: Vec<f32>,
    window: Vec<f32>,
    first: usize,
}

pub(super) struct Plan {
    direct: [Arrival; 2],
    bus_tail: Arrival,
    bus_center: Arrival,
    pub(super) settle: super::settle::Plan,
}

impl Plan {
    pub(super) fn new(intervals: usize) -> Self {
        // At entry, favor the early direct lobe. On return, match the
        // later tail that remains after the direct lobe has arrived.
        let build = |time: f64, sign: f64, first: usize, len: usize| {
            let mut weights: Vec<_> = (0..TAPS)
                .map(|i| {
                    let t = time + sign * (REFERENCE_DELAY as f64 - i as f64);
                    (mix(t / FADE as f64) * intervals as f64) as f32
                })
                .collect();
            let mut window: Vec<_> = (0..len)
                .map(|i| (std::f64::consts::PI * i as f64 / len as f64).sin().powi(2) as f32)
                .collect();
            let sum = window.iter().sum::<f32>();
            let dot = window
                .iter()
                .zip(&weights[first..])
                .map(|(a, b)| a * b)
                .sum::<f32>();
            for w in &mut weights {
                *w *= sum / dot;
            }
            for x in &mut window {
                *x *= 2.0 / sum;
            }
            Arrival {
                weights,
                window,
                first,
            }
        };
        Self {
            direct: [build(192., 1., 0, 120), build(48., -1., 192, 192)],
            settle: super::settle::Plan::new(intervals),
            // A stable but nearly tangential zero is most vulnerable
            // as the fade ends. Center the window half a reference
            // delay before the endpoint and halfway along the bus tail.
            bus_center: build(REFERENCE_DELAY as f64 / 2., -1., 3 * TAPS / 8, TAPS / 2),
            // Inspect the late bus lobe a quarter of an impulse after
            // the common origin, when earlier arrivals have settled.
            bus_tail: build(-(TAPS as f64) / 4., -1., TAPS / 2, TAPS / 2),
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Minimum {
    cycles: f32,
    normal: C,
    score: f32,
    limit: f32,
    slope: f32,
    strength: f32,
    stable_bus: bool,
}

#[inline]
fn quadrature(z: C) -> C {
    C::new(-z.im, z.re)
}

// A zero close to the unit circle can sit between two FFT samples.
// If the refined tangent changes side, protect the last arrivals.
// A consistent sign can still leave enough tangential pressure to
// cancel a weak shoulder just before the fade ends. Keep one minimum,
// giving priority to sign changes, then to proximity to zero.
pub(super) fn remember_bus_minimum(
    best: &mut Option<Minimum>,
    plan: &Design,
    k: usize,
    a: C,
    b: C,
    tangent: C,
    [coarse, sign]: [f32; 2],
) {
    let power = tangent.norm_sqr();
    if power < 1e-20 {
        return;
    }
    let u = (-(b.conj() * tangent).re / power).clamp(-0.5, 0.5);
    let score = magnitude(b + tangent * u);
    let stable_bus = coarse == sign;
    if best.is_some_and(|candidate| {
        if candidate.stable_bus == stable_bus {
            candidate.score <= score
        } else {
            stable_bus
        }
    }) {
        return;
    }
    let normal = -quadrature(tangent) * plan.cis((k * REFERENCE_DELAY) as f32 / FFT as f32);
    *best = Some(Minimum {
        cycles: (k as f32 + u) / FFT as f32,
        normal: normal * (sign / magnitude(normal)),
        score,
        limit: 0.5 * (magnitude(a) / plan.intervals as f32 + magnitude(b)).min(0.05),
        slope: 0.3,
        strength: 1.,
        stable_bus,
    });
}

// On the bilateral bus the nearest FFT value need not be on the
// same side of a curved notch as its minimum. Project onto the local
// tangent, then compute the normal from the quadratic at that offset.
pub(super) fn bilateral_minimum(
    best: &mut Option<Minimum>,
    plan: &Design,
    k: usize,
    a: C,
    bus: &[C],
    carrier: C,
) {
    let b = bus[k];
    // Less than one sixteenth of the stationary direct pressure.
    if b.norm_sqr() >= a.norm_sqr() / 256. {
        return;
    }
    let l = bus[k - 1] * carrier.conj();
    let r = bus[k + 1] * carrier;
    let slope = (r - l) * 0.5;
    let projection = b.conj() * slope;
    let power = slope.norm_sqr();
    // Check whether the tangent line passes within one eighth
    // of the sampled bus magnitude from the origin.
    if projection.im * projection.im >= b.norm_sqr() * power / 64. {
        return;
    }
    let u = (-projection.re / power.max(1e-20)).clamp(-0.5, 0.5);
    let bend = u * (r + l - 2. * b);
    let tangent = slope + bend;
    let minimum = b + u * (slope + 0.5 * bend);
    let sign = (minimum.conj() * tangent).im.signum();
    // The bilateral continuation takes its side from phase winding.
    // There is no shared-bus side switch to handle here. Use the
    // shoulder window with the fitted normal in both slots.
    remember_bus_minimum(best, plan, k, a, b, tangent, [sign; 2]);
}

pub(super) fn last_arrivals(plan: &Design, source: &[Bin]) -> [(f32, f32); 4] {
    strongest(plan, source, true, true).map(|m| (m.cycles, 2. * m.limit))
}
fn strongest(plan: &Design, source: &[Bin], reverse: bool, late: bool) -> [Minimum; 4] {
    let shared_return = reverse && plan.intervals == super::SINGLE_INTERVALS;
    let count = if shared_return || late { 4 } else { 2 };
    let bilateral_probe = late && !shared_return;
    let cutoff = if bilateral_probe {
        DEEP
    } else if shared_return {
        0.25
    } else {
        1. / 6.
    };
    let mut best = [Minimum {
        score: f32::INFINITY,
        ..Minimum::default()
    }; 4];
    let inverse = 1.0 / plan.intervals as f32;
    let start = 3500 * FFT / SAMPLE_RATE_HZ as usize + 1;
    let end = 16800 * FFT / SAMPLE_RATE_HZ as usize;
    let pressure =
        |k: usize| source[k].direct * plan.cis((k * REFERENCE_DELAY) as f32 / FFT as f32);
    for k in start..=end {
        let q = &source[k];
        let level = q.direct.norm_sqr();
        let bus = q.bus.norm_sqr();
        let [x, y] = q.amplitude;
        if bilateral_probe {
            // Bound the raw and extended direct pressure in units of
            // the first interval's contribution from the bus.
            if level >= bus * inverse * inverse || x >= 3. * inverse * y {
                continue;
            }
        } else if late {
            if level >= bus / 16. || x >= 0.34 * y {
                continue;
            }
        } else if reverse {
            if level >= bus / 1024. || x >= y / 16. {
                continue;
            }
        } else if level >= bus / 16. || x >= 0.4 * y {
            continue;
        }
        let left = source[k - 1].direct.norm_sqr();
        let right = source[k + 1].direct.norm_sqr();
        if level >= left.min(right)
            || level
                >= (if late && shared_return { 0.8_f32 } else { 0.65 }).powi(2) * left.max(right)
        {
            continue;
        }
        // The radial derivative is normal to the angular tangent. Locate
        // the minimum of a local quadratic in fractional-bin coordinates.
        let [l, z, r] = [k - 1, k, k + 1].map(pressure);
        let tangent = (r - l) * 0.5;
        let curve = r + l - 2. * z;
        let step = |a: C, b: C| (a.conj() * b).re / b.norm_sqr().max(1e-20);
        let mut u = (-step(z, tangent)).clamp(-0.65, 0.65);
        let at = |v: f32| z + v * (tangent + (0.5 * v) * curve);
        for _ in 0..2 {
            u = (u - step(at(u), tangent + u * curve)).clamp(-0.65, 0.65);
        }
        let normal = -quadrature(tangent + u * curve);
        let target = x + inverse * y;
        let minimum = magnitude(at(u));
        let ratio = minimum / target.max(1e-12);
        if late && shared_return {
            if ratio >= 0.375 || (ratio >= 0.02 && (level >= 0.10 * 0.10 * bus || x >= 0.20 * y)) {
                continue;
            }
        } else if ratio >= cutoff {
            continue;
        }
        let score = if reverse { minimum } else { ratio };
        if score < best[count - 1].score && normal.norm_sqr() > 1e-20 {
            let trim = if reverse { 1. } else { DEEP / ratio.max(DEEP) };
            let mut slot = count - 1;
            while slot > 0 && score < best[slot - 1].score {
                best[slot] = best[slot - 1];
                slot -= 1;
            }
            best[slot] = Minimum {
                cycles: (k as f32 + u) / FFT as f32,
                normal: normal / magnitude(normal),
                score,
                limit: 0.5 * trim * target,
                // On return, a deeper zero leaves less room to rotate
                // across the notch while the direct tail is fading in.
                slope: if reverse { 0.1 + 2.0 * ratio } else { 0.3 },
                stable_bus: false,
                // A broader, shallower minimum tolerates tangential
                // pressure. Do not overcorrect its nearby frequencies.
                strength: if shared_return {
                    (1. - 2. * ratio).max(0.5)
                } else {
                    1.
                },
            };
        }
    }
    best
}

#[inline(never)]
pub(super) fn match_slope(
    plan: &Design,
    source: &[Bin],
    delta: &[f32],
    reverse: bool,
    bus: Option<Minimum>,
    work: &mut Work,
) {
    let (best, arrival, direction) = if let Some(minimum) = bus {
        (
            [
                minimum,
                Minimum::default(),
                Minimum::default(),
                Minimum::default(),
            ],
            if minimum.stable_bus {
                &plan.terminal.bus_center
            } else {
                &plan.terminal.bus_tail
            },
            -1.,
        )
    } else {
        (
            strongest(plan, source, reverse, false),
            &plan.terminal.direct[usize::from(reverse)],
            1.,
        )
    };
    if best[0].limit == 0. {
        return;
    }
    let residual = work.left.first_chunk_mut::<TAPS>().unwrap();
    residual.fill(0.);
    let mut changed = false;
    for m in best {
        if m.limit == 0. {
            break;
        }
        let origin = plan.cis(m.cycles * REFERENCE_DELAY as f32) * m.normal.conj();
        let step = plan.cis(-m.cycles);
        let mut wave = origin;
        let mut pressure = ZERO;
        let inverse = direction / plan.intervals as f32;
        for ((&weight, &dry), &bridge) in arrival.weights.iter().zip(delta).zip(&work.time) {
            pressure += wave * (weight * (bridge + inverse * dry));
            wave *= step;
        }
        // Project the emerging pressure onto the cone |imag| <= slope * real.
        // This bounds cancellation against either side of a linear notch.
        let h = pressure.im.abs();
        if h <= m.slope * pressure.re {
            continue;
        }
        let x = ((pressure.re + m.slope * h) / (1. + m.slope * m.slope)).max(0.);
        let mut error = C::new(x, (m.slope * x).copysign(pressure.im)) - pressure;
        if m.stable_bus {
            // Moving to the cone boundary at the nominal sample alone
            // can still cross the notch during the surrounding arrivals.
            // Reserve one correction radius along the outward normal,
            // retaining the same total pressure bound.
            error.re += magnitude(error);
        }
        let mut strength = m.strength;
        if reverse && plan.intervals == super::SINGLE_INTERVALS {
            let fraction = magnitude(pressure) / m.score.max(1e-16);
            // A small scattered contribution cannot justify forcing a new
            // phase through a measured null. Fade control in as it approaches
            // half the pressure at the estimated stationary minimum.
            strength *= (4. * fraction - 1.).clamp(0., 1.);
        }
        let lift = error * ((m.limit / magnitude(error).max(m.limit)) * strength);
        // A shared direct lobe can arrive before the main correction.
        // If the projection saturates, add only the outward normal to
        // the early taps. This preserves the limit on tangential motion.
        if !reverse && bus.is_none() && plan.intervals == super::SINGLE_INTERVALS {
            let budget = m.limit * m.limit;
            let surplus = error.norm_sqr() - budget;
            // Fade the early lobe out over the first octave above the
            // full-budget threshold. Shallower minima do not need the
            // wider bandwidth of the short window.
            if surplus > 0. && m.score < 2. * DEEP {
                let depth = (2. - m.score / DEEP).min(1.);
                // Halving the Hann length doubles its normalization.
                // Cap the extra radial pressure at 1.5 times the limit,
                // or at most three quarters of the first target.
                let outward = 3. * depth * surplus.min(budget).sqrt();
                let mut radial = origin;
                for (v, &w) in residual.iter_mut().zip(arrival.window.iter().step_by(2)) {
                    *v += (w * outward) * radial.re;
                    radial *= step;
                }
            }
        }
        wave = origin * plan.cis(-m.cycles * arrival.first as f32);
        for (v, &weight) in residual[arrival.first..].iter_mut().zip(&arrival.window) {
            *v += weight * (wave.conj() * lift).re;
            wave *= step;
        }
        changed = true;
    }
    if changed {
        plan.reject_low(residual, &mut work.tmp);
        for (value, &correction) in work.time.iter_mut().zip(residual.iter()) {
            *value += correction;
        }
    }
}
