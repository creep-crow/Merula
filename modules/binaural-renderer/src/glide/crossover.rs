//! A local zero of the incoming bus can be narrower than the refinement
//! grid. At the low crossover, distinguish its tangent from its normal
//! using the actual stationary filter. The measurements here concern
//! deterministic impulses, never audio samples or block boundaries.
use super::{
    BILATERAL_INTERVALS, C, Design, Ear, FADE, REFERENCE_DELAY, SAMPLE_RATE_HZ, TAPS, Work, ZERO,
    mix,
};
use realfft::num_complex::Complex64 as Z;
use std::f64::consts::TAU;
const RATE: f64 = SAMPLE_RATE_HZ as f64;
const TIMES: usize = 10;
const MODES: usize = 6;
type Coeff = [f32; MODES];

pub(super) struct Plan {
    pub(super) windows: Vec<[f32; 3]>,
    pub(super) probes: [Vec<[f32; 4]>; 2],
}
impl Plan {
    pub(super) fn new() -> Self {
        let windows = (0..TAPS)
            .map(|i| {
                [64., 192., 320.].map(|center| {
                    let x = ((i as f64 - center) / 96.).clamp(-1., 1.);
                    (1. + (std::f64::consts::PI * x).cos()) as f32
                })
            })
            .collect();
        let probes = [1., -1.].map(|sign| {
            (0..TIMES)
                .flat_map(|j| {
                    (0..TAPS).map(move |i| {
                        let frame =
                            -96. + (64 * j) as f64 + sign * (i as f64 - REFERENCE_DELAY as f64);
                        let u = mix(frame / FADE as f64);
                        let pos = u * BILATERAL_INTERVALS as f64;
                        // Backward playback leaves the third neighbour
                        // out of the reconstruction below.
                        assert!(pos <= if sign < 0. { 2. } else { 3. });
                        let g = |k: f64| (1. - (pos - k).abs()).max(0.) as f32;
                        [-u as f32, g(1.), g(2.), g(3.)]
                    })
                })
                .collect()
        });
        Self { windows, probes }
    }
}

fn fit(ear: &Ear, mut hz: f64) -> Option<(f64, Z)> {
    // Remove common propagation from the derivative only. Keep the
    // fitted pressure in the original coordinates for the windows.
    let mut point = Z::default();
    let mut slope = Z::default();
    for _ in 0..4 {
        let step = Z::from_polar(1., -TAU * hz / RATE);
        let mut wave = Z::new(1., 0.);
        point = Z::default();
        slope = Z::default();
        for (i, (&a, &d)) in ear.guard.direct.iter().zip(&ear.dry_delta).enumerate() {
            let x = (f64::from(a) + f64::from(d)) * wave;
            point += x;
            slope += x * (i as f64 - REFERENCE_DELAY as f64);
            wave *= step;
        }
        slope = Z::new(slope.im, -slope.re) * (TAU / RATE);
        hz -= ((point.conj() * slope).re / slope.norm_sqr().max(1e-30)).clamp(-20., 20.);
    }
    if !(1995.0..=2055.0).contains(&hz)
        || point.norm_sqr() > slope.norm_sqr()
        || point.norm_sqr() < 1e-24
    {
        return None;
    }
    Some((hz, point))
}

#[inline(never)]
fn solve(gain: &[[C; MODES]; TIMES], drift: &[C; TIMES], depth: f32, limit: f32) -> Coeff {
    const SLOPE: f32 = 0.25;
    // The normal at a simple spectral minimum is orthogonal to its
    // tangent. Keep the drift inside the outward cone, leaving a small
    // fraction of the stationary minimum for residual error.
    let mut coefficients = [0.; MODES];
    for _ in 0..5 {
        for (row, &v) in gain.iter().zip(drift) {
            let mut error = v;
            let mut norm = 0.;
            for (&w, c) in row.iter().zip(coefficients) {
                error += w * c;
                norm += w.re * w.re;
            }
            let side = error.im.abs() - 0.05 * depth;
            if side <= SLOPE * error.re || norm < 1e-8 {
                continue;
            }
            let axial = ((error.re + SLOPE * side) / (1. + SLOPE * SLOPE)).max(0.);
            let delta = C::new(axial, (SLOPE * axial + 0.05 * depth).copysign(error.im)) - error;
            let mut power = 0.;
            for (k, &w) in coefficients.iter_mut().zip(row) {
                *k += (w * delta.conj()).re / norm;
                power += *k * *k;
            }
            if power > limit * limit {
                let scale = limit / power.sqrt();
                for k in &mut coefficients {
                    *k *= scale;
                }
            }
        }
    }
    coefficients
}

#[inline(never)]
pub(super) fn settle(
    ear: &mut Ear,
    plan: &Design,
    w: &mut Work,
    reverse: bool,
    seed: f32,
    limit: f32,
) {
    let Some((hz, point)) = fit(ear, f64::from(seed)) else {
        return;
    };
    // The active bridge and its immediate neighbours fit in the
    // existing FFT scratch. shape() never invokes this endpoint fit.
    const {
        assert!(super::FFT >= 2 * TAPS && super::BINS >= TAPS);
    }
    w.left[..TAPS].copy_from_slice(&w.time[..TAPS]);
    ear.shape(plan, w, plan.intervals - 2, reverse);
    w.left[TAPS..2 * TAPS].copy_from_slice(&w.time[..TAPS]);
    if !reverse {
        ear.shape(plan, w, plan.intervals - 3, reverse);
    }
    let Some(design) = &plan.guard.tail_bus else {
        unreachable!()
    };
    let probes = &design.probes[usize::from(reverse)];
    let mut wave = point.conj() / point.norm();
    let step = Z::from_polar(1., -TAU * hz / RATE);
    for z in &mut w.aux[..TAPS] {
        *z = C::new(wave.re as f32, wave.im as f32);
        wave *= step;
    }
    let drift = std::array::from_fn(|t| {
        let mut value = ZERO;
        for (i, q) in probes[t * TAPS..(t + 1) * TAPS].iter().enumerate() {
            value += w.aux[i]
                * (q[0] * ear.dry_delta[i]
                    + q[1] * w.left[i]
                    + q[2] * w.left[TAPS + i]
                    + q[3] * w.time[i]);
        }
        value
    });
    w.time[..TAPS].copy_from_slice(&w.left[..TAPS]);
    // Projection and arrival-time weighting do not commute. Measure
    // each of the six real, LF-null basis responses before the fit.
    let mut gain = [[ZERO; MODES]; TIMES];
    let mut scales = [0.; MODES];
    let residual = &mut w.guard.residual;
    for (j, scale) in scales.iter_mut().enumerate() {
        for (i, v) in residual.iter_mut().enumerate() {
            let q = w.aux[i];
            *v = design.windows[i][j % 3] * (if j < 3 { q.re } else { q.im });
        }
        plan.reject_low(residual, &mut w.tmp);
        let power = residual.iter().map(|x| x * x).sum::<f32>();
        *scale = 1. / power.max(1e-12).sqrt();
        for (row, block) in gain.iter_mut().zip(probes.chunks_exact(TAPS)) {
            for (i, q) in block.iter().enumerate() {
                row[j] += w.aux[i] * (q[1] * residual[i]);
            }
            row[j] *= *scale;
        }
    }
    let coefficients = solve(&gain, &drift, point.norm() as f32, limit);
    for (i, v) in residual.iter_mut().enumerate() {
        let mut total = 0.;
        for j in 0..3 {
            total += design.windows[i][j]
                * (w.aux[i].re * coefficients[j] * scales[j]
                    + w.aux[i].im * coefficients[3 + j] * scales[3 + j]);
        }
        *v = total;
    }
    plan.reject_low(residual, &mut w.tmp);
    for (x, y) in w.time.iter_mut().zip(residual.iter()) {
        *x += *y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_crossover_uses_only_the_available_knots() {
        let plan = Plan::new();
        for (reverse, probes) in plan.probes.iter().enumerate() {
            assert_eq!(probes.len(), TIMES * TAPS);
            for &[dry, first, second, third] in probes {
                assert!((-1.0..=0.).contains(&dry));
                assert!(first >= 0. && second >= 0. && third >= 0.);
                assert!(first + second + third <= 1. + f32::EPSILON);
                let position = -dry * BILATERAL_INTERVALS as f32;
                assert!((first + 2. * second + 3. * third - position).abs() < 5e-7);
                if reverse == 1 {
                    assert_eq!(third, 0.);
                }
            }
        }
    }

    #[test]
    fn zero_fit_and_inconsistent_probes_stay_bounded() {
        let mut ear = Ear::new();
        assert!(fit(&ear, 2025.).is_none());
        // A zero on either side of the crossover must not trigger a fit.
        for target in [1850., 2200.] {
            ear.dry_delta[REFERENCE_DELAY..REFERENCE_DELAY + 3].copy_from_slice(&[
                1.,
                (-2. * (TAU * target / RATE).cos()) as f32,
                1.,
            ]);
            assert!(fit(&ear, target).is_none());
        }
        let drift = [C::new(-1., 1.); TIMES];
        let empty = [[ZERO; MODES]; TIMES];
        assert_eq!(solve(&empty, &drift, 0., 1.), [0.; MODES]);
        let opposed = std::array::from_fn(|i| {
            let sign = if i % 2 == 0 { -1. } else { 1. };
            [C::new(sign, 0.); MODES]
        });
        for limit in [0., 1e-5, 0.1] {
            let v = solve(&opposed, &drift, 0.001, limit);
            let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            assert!(norm <= limit * (1. + 4. * f32::EPSILON));
            if limit > 0. {
                assert!(norm > 0.);
            }
        }
    }
}
