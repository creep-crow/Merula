//! A near-zero endpoint response can rotate by half a turn in a fraction
//! of one bin. Check the two shoulders and the last scattered arrivals
//! before accepting a segment next to either endpoint. No input samples
//! enter the fit, including during silence or a reversal.
use super::{
    Design, Ear, FADE, REFERENCE_DELAY, SAMPLE_RATE_HZ, SINGLE_INTERVALS, TAPS, Work, mix, terminal,
};
use realfft::num_complex::Complex64 as Z;
use std::f64::consts::TAU;

const N: usize = 3;
const MAX_TIMES: usize = 7;
const MAX_FREQS: usize = 7;
const RATE: f64 = SAMPLE_RATE_HZ as f64;

struct Slice {
    /// Blend coefficients of B-A and the first two knots, by input tap.
    weights: Vec<[f64; 3]>,
    gain: [f64; N],
    center: [f64; N],
}

#[derive(Clone, Copy, PartialEq)]
enum Boundary {
    LeaveDirect,
    ReturnToDirect,
    ArriveAtBus,
    LeaveBus,
}

struct Probe {
    opposition: f64,
    bus: bool,
    window: Vec<[f64; N]>,
    slices: Vec<Slice>,
    offsets: &'static [f64],
}

pub(super) struct Plan {
    transition: Probe,
    early: Probe,
    standard: Probe,
    narrow: Probe,
    arrive: Probe,
    depart: Probe,
    deep: Probe,
}

impl Probe {
    fn new(intervals: usize, centers: [usize; N], times: &[f64], offsets: &'static [f64]) -> Self {
        Self::build(intervals, centers, times, offsets, Boundary::ReturnToDirect)
    }
    fn build(
        intervals: usize,
        centers: [usize; N],
        times: &[f64],
        offsets: &'static [f64],
        boundary: Boundary,
    ) -> Self {
        assert!(times.len() <= MAX_TIMES && offsets.len() <= MAX_FREQS);
        let window: Vec<_> = (0..TAPS)
            .map(|i| {
                centers.map(|mid| {
                    let half = (TAPS - mid).min(TAPS / 4).min(mid);
                    if i.abs_diff(mid) >= half {
                        return 0.;
                    }
                    let x = (i as f64 - mid as f64) / half as f64;
                    (0.5 * TAU * x).cos().mul_add(0.5, 0.5) / half as f64
                })
            })
            .collect();
        let slices = times
            .iter()
            .map(|t| {
                let mut gain = [0.; N];
                let mut center = [0.; N];
                let weights = (0..TAPS)
                    .map(|i| {
                        let lag = i as f64 - REFERENCE_DELAY as f64;
                        let emission =
                            if matches!(boundary, Boundary::LeaveBus | Boundary::LeaveDirect) {
                                t - lag
                            } else {
                                t + lag
                            };
                        let w = mix(emission / FADE as f64);
                        let u = w * intervals as f64;
                        if boundary == Boundary::LeaveDirect {
                            // At entry, w.time still contains the first knot.
                            // The second-knot coefficient must be exactly zero.
                            assert!(u <= 1.);
                        } else if boundary == Boundary::ReturnToDirect {
                            assert!(u < 2. && (intervals == SINGLE_INTERVALS || u <= 1.));
                        } else {
                            // Use the second knot as a bounded slope estimate
                            // for distant taps. These probes predict risk only.
                            // Playback always uses the actual adjacent kernels.
                            assert!(u < 6.);
                        }
                        let first = (1. - (u - 1.).abs()).max(0.);
                        for j in 0..N {
                            let v = window[i][j] * first;
                            gain[j] += v;
                            center[j] += v * lag;
                        }
                        [w, first, (u - 1.).max(0.)]
                    })
                    .collect();
                for j in 0..N {
                    center[j] /= gain[j].max(1e-24);
                }
                Slice {
                    weights,
                    gain,
                    center,
                }
            })
            .collect();
        Self {
            bus: matches!(boundary, Boundary::LeaveBus | Boundary::ArriveAtBus),
            opposition: 0.08,
            window,
            slices,
            offsets,
        }
    }
}

impl Plan {
    pub(super) fn new(intervals: usize) -> Self {
        // Near the transition, late corrections can rotate after
        // rejection of the low band. Cover the last reference delay
        // on either side of the endpoint and keep the shoulders
        // within three measured widths of the stationary minimum.
        let mut transition = Probe::new(
            intervals,
            [160, 260, 336],
            &[-144., -48., 0., 48., 96.],
            &[0., 1., -1., 2., -2., 3., -3.],
        );
        transition.opposition = 0.;
        let early = Probe::build(
            intervals,
            [16, 40, 88],
            &[32., 64., 112., 160., 224.],
            &[0., 1., -1., 4., -4., 16., -16.],
            Boundary::LeaveDirect,
        );
        // Match the first-knot support of each decoder. The wider
        // bilateral interval lets a pressure reversal occur later.
        // Sample from both shoulders in units of local notch width.
        let band = &[0., 1., -1., 3., -3., 8., -8.];
        let arrive = if intervals == SINGLE_INTERVALS {
            Probe::build(
                intervals,
                [32, 128, 344],
                &[-192., -48., 48., 144., 216., 288.],
                band,
                Boundary::ArriveAtBus,
            )
        } else {
            Probe::build(
                intervals,
                [32, 128, 344],
                &[-144., 0., 96., 216., 360., 480., 512.],
                band,
                Boundary::ArriveAtBus,
            )
        };
        let depart = Probe::build(
            intervals,
            [24, 96, 192],
            &[48., 96., 144., 192., 264., 336.],
            band,
            Boundary::LeaveBus,
        );
        let deep = Probe::build(
            intervals,
            [160, 290, 368],
            &[-200., -144., -96., -48., 0., 48., 96.],
            band,
            Boundary::ArriveAtBus,
        );
        if intervals == SINGLE_INTERVALS {
            Self {
                transition,
                early,
                arrive,
                depart,
                deep,
                standard: Probe::new(
                    intervals,
                    [160, 320, 368],
                    &[-96., 0., 96.],
                    &[0., 1., -1., 3., -3.],
                ),
                narrow: Probe::new(
                    intervals,
                    [160, 290, 368],
                    &[-240., -144., -48., 48., 96.],
                    &[0., 1., -1., 4., -4., 16., -16.],
                ),
            }
        } else {
            // Prealignment clusters most arrivals around the direct
            // origin. For a nearly vanishing endpoint, include the
            // later tail as well as that central time slice.
            Self {
                transition,
                early,
                arrive,
                depart,
                deep,
                standard: Probe::new(intervals, [160, 290, 368], &[-48., 0., 48.], &[0., 1., -1.]),
                narrow: Probe::new(
                    intervals,
                    [160, 290, 368],
                    &[-192., -96., 0., 48., 96.],
                    &[0., 1., -1., 4., -4., 16., -16.],
                ),
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Constraint {
    tangent: [Z; N],
    bound: f64,
    scale: f64,
}
pub(super) struct Scratch {
    first: Vec<f32>,
    motion: Vec<[f64; MAX_TIMES]>,
    rows: Vec<Constraint>,
}
impl Scratch {
    pub(super) fn new() -> Self {
        Self {
            first: vec![0.; TAPS],
            motion: vec![[0.; MAX_TIMES]; TAPS],
            rows: vec![Constraint::default(); MAX_TIMES * MAX_FREQS],
        }
    }
}

#[inline]
fn cis(x: f64) -> Z {
    let (s, c) = x.sin_cos();
    Z::new(c, s)
}
fn carrier(hz: f64) -> (Z, Z) {
    let w = TAU * hz / RATE;
    (cis(w * REFERENCE_DELAY as f64), cis(-w))
}

// Refine in hertz using the true FIR. A quadratic through three FFT
// samples alone can put the apparent notch on the wrong side.
fn refine(hz: f64, a: &[f32]) -> (f64, f64, f64) {
    let (hz, mag, width, _) = refine_direction(hz, a, 32.);
    (hz, mag, width)
}

// The de-rotated angular derivative gives the side of the direct minimum.
// Use the same search as the bus, accepting the direct path's wider step.
pub(super) fn outside(a: &[f32], bin: f32) -> bool {
    refine_direction(f64::from(bin) * RATE / super::FFT as f64, a, 32.).3 < 0.
}

#[inline(never)]
pub(super) fn refine_direction(mut hz: f64, a: &[f32], step_limit: f64) -> (f64, f64, f64, f32) {
    let mut sign = 0.;
    let mut mag = 0.;
    let mut width = 0.;
    for _ in 0..3 {
        let (mut phase, step) = carrier(hz);
        let mut value = Z::default();
        let mut slope = Z::default();
        for (i, &v) in a.iter().take(TAPS).enumerate() {
            let x = phase * f64::from(v);
            value += x;
            slope += x * (i as f64 - REFERENCE_DELAY as f64);
            phase *= step;
        }
        slope = Z::new(slope.im, -slope.re) * (TAU / RATE);
        mag = value.norm();
        width = mag / slope.norm().max(1e-24);
        let product = value.conj() * slope;
        sign = if product.im < 0. { -1. } else { 1. };
        hz -= (product.re / slope.norm_sqr().max(1e-36)).clamp(-step_limit, step_limit);
    }
    (hz, mag, width, sign)
}

fn dot(a: &[Z; N], b: &[Z; N]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x.conj() * y).re).sum()
}

// Project onto the violated half spaces in a fixed order. Restrict
// the vector norm on every update, including inconsistent constraints.
fn project(rows: &[Constraint], limit: f64) -> [Z; N] {
    let mut v = [Z::default(); N];
    for _ in 0..3 {
        for row in rows {
            let error = row.bound - dot(&row.tangent, &v);
            if error > 0. {
                for (a, b) in v.iter_mut().zip(row.tangent) {
                    *a += b * (error * row.scale);
                }
                let power = dot(&v, &v);
                if power > limit * limit {
                    let scale = limit / power.sqrt();
                    for a in &mut v {
                        *a *= scale;
                    }
                }
            }
        }
    }
    v
}

#[inline(never)]
fn fit(
    probe: &Probe,
    hz: f64,
    width: f64,
    limit: f64,
    ear: &Ear,
    w: &mut Work,
    shoulder: bool,
) -> bool {
    let mut crossing = !shoulder;
    let x = &mut w.settle;
    let count = probe.slices.len();
    let fcount = probe.offsets.len();
    let direction = if probe.bus { -1. } else { 1. };
    for (i, s) in probe.slices.iter().enumerate() {
        for (j, (frame, k)) in x.motion.iter_mut().zip(&s.weights).enumerate() {
            frame[i] = direction * k[0] * f64::from(ear.dry_delta[j])
                + k[1] * (f64::from(x.first[j]) + f64::from(w.left[j]))
                + k[2] * f64::from(w.time[j]);
        }
    }
    let rows = &mut x.rows[..count * fcount];
    for (col, &offset) in probe.offsets.iter().enumerate() {
        let freq = offset * width;
        let (mut phase, step) = carrier(hz + freq);
        let mut a = Z::default();
        let mut b = [Z::default(); MAX_TIMES];
        for ((row, &v), &diff) in x
            .motion
            .iter()
            .zip(ear.guard.direct.as_slice())
            .zip(&ear.dry_delta)
        {
            let endpoint = if probe.bus {
                f64::from(v) + f64::from(diff)
            } else {
                f64::from(v)
            };
            a += phase * endpoint;
            for (response, &val) in b[..count].iter_mut().zip(row) {
                *response += phase * val;
            }
            phase *= step;
        }
        let unit = a.conj() / a.norm().max(1e-20);
        for (i, s) in probe.slices.iter().enumerate() {
            // A small displacement from each modulation center changes
            // its phase by the first moment of the weighted Hann window.
            let tangent = std::array::from_fn(|j| {
                (s.gain[j] * unit * cis(-TAU / RATE * freq * s.center[j])).conj()
            });
            // Bound the component opposing the endpoint as a fraction
            // of its magnitude. The measured moving window is the final
            // test since the constraints are sampled and gain limited.
            let bound = -probe.opposition * a.norm() - (unit * b[i]).re;
            if !crossing && (a + b[i]).norm_sqr() < 0.75 * a.norm_sqr() {
                crossing = true;
            }
            rows[i * fcount + col] = Constraint {
                tangent,
                bound,
                scale: 1. / dot(&tangent, &tangent).max(1e-15),
            };
        }
    }
    if !crossing || !rows.iter().any(|r| r.bound > 0.) {
        return false;
    }
    let coefficients = project(rows, limit);
    let (mut phase, step) = carrier(hz);
    for (&weight, y) in probe.window.iter().zip(&mut w.left) {
        let mut z = Z::default();
        for i in 0..N {
            z += coefficients[i] * weight[i];
        }
        *y += (2. * (z * phase.conj()).re) as f32;
        phase *= step;
    }
    true
}

#[inline(never)]
pub(super) fn settle(ear: &mut Ear, plan: &Design, w: &mut Work) {
    let candidates = terminal::last_arrivals(plan, ear);
    let count = candidates.iter().take_while(|m| m.1 > 0.).count();
    if count == 0 {
        return;
    }
    w.settle.first.copy_from_slice(&w.time[..TAPS]);
    let shared = plan.intervals == SINGLE_INTERVALS;
    // The wider bilateral interval covers every late probe. Only shared
    // routing needs a second knot and the neighbouring-minimum sweep.
    if shared {
        ear.shape(plan, w, 2, true);
    }
    w.left[..TAPS].fill(0.);
    let mut refined = [(0., 0., 0., 0.); 4];
    for (slot, (cycles, goal)) in refined.iter_mut().zip(candidates) {
        if goal <= 0. {
            break;
        }
        let (hz, mag, width) = refine(f64::from(cycles) * RATE, ear.guard.direct.as_slice());
        let goal = f64::from(goal);
        *slot = (hz, mag, width, goal);
    }
    // A late, short window may reach a neighbouring minimum. A return
    // sweep corrects interactions using the already accumulated delta.
    let visits = if shared { 2 * count - 1 } else { count };
    let mut corrected = false;
    for j in 0..visits {
        let i = if j < count { j } else { 2 * count - 2 - j };
        let (hz, mag, width, goal) = refined[i];
        let probes = &plan.terminal.settle;
        let threshold = if shared { 0.04 } else { 0.01 };
        let (probe, lo) = if hz < 3500. + 0.5 * RATE / super::FFT as f64 {
            (&probes.transition, 0.05)
        } else if mag < threshold * goal {
            (&probes.narrow, 0.05)
        } else {
            (&probes.standard, if shared { 2. } else { 0.05 })
        };
        corrected |= fit(probe, hz, width.clamp(lo, 24.), 0.25 * goal, ear, w, false);
    }
    // Only the shared model touched the second knot. For a clean
    // bilateral return the original first knot is still in w.time.
    if !shared && !corrected {
        return;
    }
    let residual = w.left.first_chunk_mut::<TAPS>().unwrap();
    plan.reject_low(residual, &mut w.tmp);
    for ((y, x), d) in w.time.iter_mut().zip(&w.settle.first).zip(residual) {
        *y = x + *d;
    }
}

// At entry only the first internal knot contributes. Use the same
// pressure constraints in forward time with earlier arrival windows.
#[inline(never)]
pub(super) fn depart(ear: &Ear, plan: &Design, w: &mut Work, k: usize) {
    let q = &ear.source[k];
    let goal = f64::from(q.amplitude[0] + q.amplitude[1] / (plan.intervals as f32));
    let (hz, _, width) = refine(
        k as f64 * RATE / super::FFT as f64,
        ear.guard.direct.as_slice(),
    );
    w.settle.first.copy_from_slice(&w.time[..TAPS]);
    w.left[..TAPS].fill(0.);
    if fit(
        &plan.terminal.settle.early,
        hz,
        width.clamp(0.03, 30.),
        0.25 * goal,
        ear,
        w,
        !ear.direct_notches.reversed(k),
    ) {
        let residual = w.left.first_chunk_mut::<TAPS>().unwrap();
        plan.reject_low(residual, &mut w.tmp);
        for (y, d) in w.time.iter_mut().zip(residual) {
            *y += *d;
        }
    }
}

// Use the identical constrained solver for K-1, exchanging the two
// endpoints. Reconstruct K-2 from the frozen pose on demand so silence,
// direction reversals and cache history cannot change the result.
#[inline(never)]
pub(super) fn bus(
    ear: &mut Ear,
    plan: &Design,
    w: &mut Work,
    spot: terminal::Point,
    reverse: bool,
) {
    let model = &plan.terminal.settle;
    let (probe, floor, limit) = if reverse {
        (&model.depart, 0.01, 1.)
    } else if plan.intervals == SINGLE_INTERVALS && spot.width < 0.2 {
        // A very narrow shared-bus zero is most vulnerable in the tail.
        // Bilateral support is wider and must include the earlier probes.
        (&model.deep, 0.0005, 0.6)
    } else {
        (&model.arrive, 0.015, 0.6)
    };
    w.settle.first.copy_from_slice(&w.time[..TAPS]);
    ear.shape(plan, w, plan.intervals - 2, reverse);
    w.left[..TAPS].fill(0.);
    if fit(
        probe,
        spot.hz,
        spot.width.clamp(floor, 24.),
        limit * spot.goal,
        ear,
        w,
        false,
    ) {
        let residual = w.left.first_chunk_mut::<TAPS>().unwrap();
        plan.reject_low(residual, &mut w.tmp);
        for ((y, x), d) in w.time.iter_mut().zip(&w.settle.first).zip(residual) {
            *y = x + *d;
        }
    } else {
        w.time[..TAPS].copy_from_slice(&w.settle.first);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitted_minimum_tracks_a_delayed_off_grid_conjugate_pair() {
        for hz in [3511.75, 7376.25, 11487.43, 15618.7] {
            // FIR roots on the unit circle. Derive the expected frequency
            // from the actual quantized coefficient, independent of the fit.
            let middle = (-2. * (TAU * hz / RATE).cos()) as f32;
            let target = (-0.5 * f64::from(middle)).acos() * RATE / TAU;
            for at in [0, REFERENCE_DELAY, 111] {
                let mut ir = [0.; TAPS];
                ir[at..at + 3].copy_from_slice(&[1., middle, 1.]);
                for offset in [-10., 10.] {
                    let (fit, depth, width) = refine(target + offset, &ir);
                    assert!((fit - target).abs() < 1e-5, "{at} {target} {fit}");
                    assert!(depth < 1e-7 && width < 1e-3);
                }
            }
        }
    }

    #[test]
    fn fitted_side_distinguishes_interior_and_exterior_zeros() {
        let bin = 133.375;
        for radius in [0.999_f64, 1.001] {
            let mut ir = [0.; TAPS];
            let mid = -2. * radius * (TAU * bin / super::super::FFT as f64).cos();
            ir[REFERENCE_DELAY..REFERENCE_DELAY + 3].copy_from_slice(&[
                1.,
                mid as f32,
                (radius * radius) as f32,
            ]);
            assert_eq!(outside(&ir, 133.5), radius > 1.);
        }
    }

    #[test]
    fn conflicting_constraints_cannot_exceed_the_pressure_budget() {
        let row = |sign| Constraint {
            tangent: [Z::new(sign, 0.), Z::default(), Z::default()],
            bound: 1.,
            scale: 1.,
        };
        for limit in [0., 0.0001, 0.25] {
            let v = project(&[row(1.), row(-1.)], limit);
            assert!((v[0].re + limit).abs() < 1e-12);
            assert!(dot(&v, &v) <= limit * limit + 1e-15);
        }
    }
}
