//! Low-frequency residual for bilateral HOA. Offline, project the difference
//! between the prepared head and the *finite* decoder onto a common real FIR
//! basis. Runtime steering mixes the same two time-aligned inputs as the HOA
//! encoder. No HRIR convolution runs per overflow object.
use crate::{
    BinauralError, SAMPLE_RATE_HZ,
    direct_path::REFERENCE_DELAY,
    hoa_bus::{BILATERAL_BASE, PREPARED_RADIUS, encode, prealignment},
    sofa::Profile,
};
use realfft::{RealFftPlanner, num_complex::Complex64 as C};
use std::f64::consts::{PI, TAU};

pub(crate) const RANK: usize = 15;
const TIMING_MODES: usize = 13;
// 46.875 Hz bins. Keep frequency support beyond the fine-structure
// region to avoid a rapid reversal of the residual phase near 2 kHz.
const LF_BINS: usize = 33; // through 1500 Hz
const BINS: usize = 42; // through 1921.875 Hz
const FEATURES: usize = BINS * 2;
const LENGTH: usize = 192;
const PADDED: usize = 256;
type Spectrum = [C; BINS];
type Gains = [[f32; RANK]; 2];
const ZERO: Gains = [[0.; RANK]; 2];

fn invalid() -> BinauralError {
    BinauralError::InvalidConfig("Invalid bilateral residual filter bank".into())
}

fn omega(k: usize) -> f64 {
    TAU * k as f64 / 1024.
}

// Long measured delays can exceed the symmetric range left in the encoder.
// Ordinary profiles need no extra phase storage or runtime delay projection.
#[derive(Clone)]
struct Timing {
    nominal: f32,
    total: f32,
    centered: [Spectrum; 2],
}

fn offset(nominal: f32, total: f32) -> f32 {
    0.5 * (prealignment(nominal, total) - nominal)
}

#[derive(Clone)]
pub(crate) struct Correction {
    pub(crate) filters: Vec<Vec<[f32; 2]>>,
    pub(crate) weights: Vec<Gains>,
    timing: Vec<Timing>,
    dual: Vec<Spectrum>,
    angular: Vec<Gains>,
    stop_bound: [f32; RANK],
}

impl Correction {
    /// The measured encoder carries the same interpolated propagation delay
    /// as Path A. What remains is linear in the DTF taps. Subtract the SH
    /// field at the actual orientation: that is where the main bus evaluates
    /// it, even when the direction is between widely spaced measurements.
    pub(crate) fn interpolate(&self, weights: [(usize, f32); 3], az: f32, el: f32) -> Gains {
        let mut out = ZERO;
        for (i, w) in weights {
            if w != 0. {
                let Some(row) = self.weights.get(i) else {
                    return ZERO;
                };
                add(&mut out, row, w);
            }
        }
        if !self.timing.is_empty() {
            self.rephase(weights, &mut out);
        }
        if !self.angular.is_empty() {
            let order = if self.angular.len() == 16 { 3 } else { 4 };
            for (g, y) in self.angular.iter().zip(encode(az, el, order)) {
                add(&mut out, g, -y);
            }
        }
        // A very sparse grid can extrapolate well outside the measured
        // subspace. Cap both ears together, leaving ordinary gains unchanged.
        let mut peak = 0.0_f32;
        for ear in &out {
            let mut bound = 0.;
            for (g, m) in ear.iter().zip(&self.stop_bound) {
                bound += g.abs() * m;
            }
            peak = peak.max(bound);
        }
        if peak > 1. {
            let scale = peak.recip();
            for x in out.iter_mut().flatten() {
                *x *= scale;
            }
        }
        out
    }

    /// Only for a head with at least one delay outside the encoder range.
    /// Interpolate first, then apply the same range reservation as the bus.
    /// A phase recurrence evaluates the missing delay on 33 low-frequency
    /// samples once per moved source, without filtering the audio here.
    fn rephase(&self, weights: [(usize, f32); 3], out: &mut Gains) {
        let (mut nominal, mut total) = (0., 0.);
        for (i, w) in weights {
            if w != 0. {
                nominal += w * self.timing[i].nominal;
                total += w * self.timing[i].total;
            }
        }
        let shift = f64::from(offset(nominal, total));
        if shift == 0. {
            return;
        }
        for (e, dst) in out.iter_mut().enumerate() {
            let mut spectrum = [C::default(); BINS];
            for (i, w) in weights {
                if w != 0. {
                    for (h, &v) in spectrum.iter_mut().zip(&self.timing[i].centered[e]) {
                        *h += v * f64::from(w);
                    }
                }
            }
            let step = C::from_polar(1., (if e == 0 { -shift } else { shift }) * omega(1));
            let mut phase = C::new(1., 0.);
            for h in &mut spectrum {
                *h *= phase - 1.;
                phase *= step;
            }
            let projected = project(&self.dual, &spectrum);
            for (x, z) in dst.iter_mut().zip(projected) {
                *x += z;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn mock(filters: Vec<Vec<[f32; 2]>>, weights: Vec<Gains>) -> Self {
        Self {
            filters,
            weights,
            timing: vec![],
            dual: vec![],
            angular: vec![],
            stop_bound: [0.; RANK],
        }
    }
}

fn add(dst: &mut Gains, src: &Gains, gain: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        for i in 0..RANK {
            d[i] += gain * s[i];
        }
    }
}

/// Lower Cholesky factor of the regularized normal matrix.
pub(crate) fn cholesky(a: &mut [f64], n: usize) -> Result<(), BinauralError> {
    for i in 0..n {
        for j in 0..=i {
            let mut x = a[i * n + j];
            for k in 0..j {
                x -= a[i * n + k] * a[j * n + k];
            }
            if i == j {
                if x <= 0. || !x.is_finite() {
                    return Err(invalid());
                }
                a[i * n + i] = x.sqrt();
            } else {
                a[i * n + j] = x / a[j * n + j];
            }
        }
    }
    Ok(())
}

pub(crate) fn solve(a: &[f64], b: &mut [f64]) {
    let n = b.len();
    for i in 0..n {
        for j in 0..i {
            b[i] -= a[i * n + j] * b[j];
        }
        b[i] /= a[i * n + i];
    }
    for i in (0..n).rev() {
        for j in i + 1..n {
            b[i] -= a[j * n + i] * b[j];
        }
        b[i] /= a[i * n + i];
    }
}

/// Symmetric Jacobi rotations. A bounded number of sweeps handles the small
/// covariance, including exact rank deficiency on tiny or symmetric grids.
pub(crate) fn principal<const N: usize>(mut a: Vec<f64>, rank: usize) -> Vec<[f64; N]> {
    debug_assert_eq!(a.len(), N * N);
    let mut vectors = vec![[0.; N]; N];
    for (i, row) in vectors.iter_mut().enumerate() {
        row[i] = 1.;
    }
    let scale = (0..N).map(|i| a[i * N + i]).fold(0., f64::max);
    for _ in 0..32 {
        let mut changed = false;
        for i in 0..N {
            for j in i + 1..N {
                let off = a[i * N + j];
                if off.abs() <= scale * 1e-14 {
                    continue;
                }
                changed = true;
                let t = (a[j * N + j] - a[i * N + i]) / (2. * off);
                let tangent = t.signum() / (t.abs() + (1. + t * t).sqrt());
                let c = 1. / (1. + tangent * tangent).sqrt();
                let s = tangent * c;
                a[i * N + i] -= tangent * off;
                a[j * N + j] += tangent * off;
                a[i * N + j] = 0.;
                a[j * N + i] = 0.;
                for k in 0..N {
                    if k != i && k != j {
                        let (x, y) = (a[i * N + k], a[j * N + k]);
                        a[i * N + k] = c * x - s * y;
                        a[k * N + i] = a[i * N + k];
                        a[j * N + k] = s * x + c * y;
                        a[k * N + j] = a[j * N + k];
                    }
                    let (x, y) = (vectors[i][k], vectors[j][k]);
                    vectors[i][k] = c * x - s * y;
                    vectors[j][k] = s * x + c * y;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut indices: Vec<_> = (0..N).collect();
    indices.sort_by(|&i, &j| a[j * N + j].total_cmp(&a[i * N + i]));
    indices
        .into_iter()
        .take(rank)
        .map(|i| {
            if a[i * N + i] > scale * 1e-12 {
                vectors[i]
            } else {
                [0.; N]
            }
        })
        .collect()
}

struct Row {
    target: Spectrum,
    residual: Spectrum,
}

fn weight(k: usize) -> f64 {
    (k as f64 / (LF_BINS - 1) as f64).max(0.1).powf(-0.7)
}

// Learn the temporal basis over the full band. Give its upper shoulder
// less leverage on fitted delays than on the measured spectral shape.
fn steering_weight(k: usize) -> f64 {
    if k < LF_BINS { 1. } else { 0.05 }
}

/// The two ear feeds already carry the interaural propagation phase. Their
/// residuals share a temporal subspace but retain independent angular gains.
fn covariance(rows: &[[Row; 2]], areas: &[f32], rephase: bool) -> Vec<f64> {
    let mut matrix = vec![0.; FEATURES * FEATURES];
    let bins = if rephase { LF_BINS } else { BINS };
    for (pair, &area) in rows.iter().zip(areas) {
        for row in pair {
            let mut feature = [0.; FEATURES];
            for (i, &v) in row.residual[..bins].iter().enumerate() {
                feature[2 * i] = v.re * weight(i);
                feature[2 * i + 1] = v.im * weight(i);
            }
            // Mild weighting for shadowed ears. Bound leverage at −40 dB.
            let floor = row.target[..LF_BINS]
                .iter()
                .map(|v| v.norm())
                .fold(f64::MAX, f64::min);
            let w = f64::from(area) / floor.max(0.01).sqrt();
            for (dst, x) in matrix.chunks_exact_mut(FEATURES).zip(feature) {
                let wx = w * x;
                for (a, y) in dst.iter_mut().zip(&feature) {
                    *a += wx * y;
                }
            }
        }
    }
    // A small covariance floor from short causal impulses keeps a physical
    // time basis for the nonlinear terms even on rank-deficient grids.
    // It contributes no new measured amplitudes or arrival times.
    let scale = (0..FEATURES)
        .map(|i| matrix[i * FEATURES + i])
        .fold(0., f64::max);
    let mut add_impulse = |t: usize, power: f64| {
        let mut x = [0.; FEATURES];
        for i in 0..bins {
            let v = C::from_polar(weight(i), -(t as f64) * omega(i));
            x[2 * i] = v.re;
            x[2 * i + 1] = v.im;
        }
        for (i, row) in matrix.chunks_exact_mut(FEATURES).enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v += power * scale * x[i] * x[j];
            }
        }
    };
    for t in (0..=164).step_by(4) {
        add_impulse(t, 1e-9);
    }
    if rephase {
        // Delay-aligned wavefronts can span the entire encoder window.
        // Reserve a small amount of variance (−35 dB at DC) across those
        // arrival times, including delays between very sparse measurements.
        let n = 2 * BILATERAL_BASE + 1;
        let power = 3e-4 / (n as f64 * weight(0).powi(2));
        for t in 0..n {
            add_impulse(t, power);
        }
    }
    matrix
}

/// Map a finite real impulse response to the low-frequency design grid.
fn response(taps: impl Iterator<Item = f32>, fourier: &[Spectrum]) -> Spectrum {
    let mut sum = [C::default(); BINS];
    for (v, basis) in taps.zip(fourier) {
        let x = f64::from(v);
        for (d, &a) in sum.iter_mut().zip(basis) {
            *d += a * x;
        }
    }
    sum
}

/// Fit a causal FIR per principal direction. The stopband term is the exact
/// integral of cos(ω(i−j)) from the transition edge to Nyquist. Penalizing that energy
/// leaves the main high-frequency MagLS solution in place.
fn synthesize(
    modes: &[[f64; FEATURES]],
    fourier: &[Spectrum],
    rephase: bool,
) -> Result<Vec<Vec<[f32; 2]>>, BinauralError> {
    // When the first arrival approaches tap zero, a sharp low-pass fit can
    // cause a large transition-band overshoot. Penalize that solution's
    // total energy as well as its stopband.
    let (bins, hz, penalty, ridge) = if rephase {
        (LF_BINS, 2100., 4e-3, 2.)
    } else {
        (BINS, 2000., 1e-3, 1e-3)
    };
    let mut first = [0.; LENGTH];
    let edge = TAU * hz / f64::from(SAMPLE_RATE_HZ);
    for (lag, v) in first.iter_mut().enumerate() {
        let d = lag as f64;
        let band = if lag == 0 {
            1.
        } else {
            -(d * edge).sin() / (d * (PI - edge))
        };
        *v = (0..bins)
            .map(|k| weight(k).powi(2) * fourier[lag][k].re)
            .sum::<f64>()
            + penalty * (bins as f64 * band + if lag == 0 { ridge } else { 0. });
    }
    let mut normal = vec![0.; LENGTH * LENGTH];
    for (i, row) in normal.chunks_exact_mut(LENGTH).enumerate() {
        for (j, x) in row.iter_mut().enumerate().take(i + 1) {
            *x = first[i.abs_diff(j)];
        }
    }
    cholesky(&mut normal, LENGTH)?;
    let mut filters = vec![vec![[0.; 2]; PADDED]; RANK];
    for (out, mode) in filters.iter_mut().zip(modes) {
        let mut rhs = [0.; LENGTH];
        for (x, row) in rhs.iter_mut().zip(fourier) {
            for (k, &v) in row.iter().enumerate() {
                *x += weight(k) * (mode[2 * k] * v.re + mode[2 * k + 1] * v.im);
            }
        }
        solve(&normal, &mut rhs);
        for (tap, v) in out.iter_mut().zip(rhs) {
            if !v.is_finite() || v.abs() > 64. {
                return Err(invalid());
            }
            *tap = [v as f32; 2];
        }
    }
    Ok(filters)
}

/// Bound the auxiliary response above 2250 Hz, including between FFT bins.
/// Rotating around the FIR midpoint preserves magnitude. Linear interpolation
/// of that complex response errs by at most Δω² max|H''| / 8.
fn stop_bound(filters: &[Vec<[f32; 2]>]) -> Result<[f32; RANK], BinauralError> {
    const N: usize = 4096;
    let fft = RealFftPlanner::<f64>::new().plan_fft_forward(N);
    let mut input = fft.make_input_vec();
    let mut output = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let mut bound = [0.; RANK];
    for (max, h) in bound.iter_mut().zip(filters) {
        input.fill(0.);
        let mut curvature = 0.;
        for (i, tap) in h.iter().take(LENGTH).enumerate() {
            input[i] = f64::from(tap[0]);
            let distance = i as f64 - 0.5 * (LENGTH - 1) as f64;
            curvature += input[i].abs() * distance * distance;
        }
        fft.process_with_scratch(&mut input, &mut output, &mut scratch)
            .map_err(|_| invalid())?;
        let sampled = output[N * 2250 / SAMPLE_RATE_HZ as usize..]
            .iter()
            .map(|v| v.norm())
            .fold(0., f64::max);
        *max = (sampled + (TAU / N as f64).powi(2) * curvature / 8.) as f32;
    }
    Ok(bound)
}

fn project(dual: &[Spectrum], input: &Spectrum) -> [f32; RANK] {
    std::array::from_fn(|i| {
        dual[i]
            .iter()
            .zip(input)
            .map(|(a, b)| a.re * b.re + a.im * b.im)
            .sum::<f64>() as f32
    })
}

struct Fit {
    bins: usize,
    basis: Vec<Spectrum>,
    dual: Vec<Spectrum>,
}

impl Fit {
    fn new(
        filters: &[Vec<[f32; 2]>],
        fourier: &[Spectrum],
        rephase: bool,
    ) -> Result<Self, BinauralError> {
        let bins = if rephase { LF_BINS } else { BINS };
        let basis: Vec<_> = filters
            .iter()
            .map(|h| response(h.iter().map(|v| v[0]), fourier))
            .collect();
        // A fixed linear projection for the angular and timing terms.
        // Build its dual once, independent of direction.
        let mut normal = [0.; RANK * RANK];
        for (j, v) in basis.iter().enumerate() {
            for (i, w) in basis[..=j].iter().enumerate() {
                normal[j * RANK + i] = v
                    .iter()
                    .zip(w)
                    .take(bins)
                    .enumerate()
                    .map(|(k, (x, y))| {
                        (weight(k) * steering_weight(k)).powi(2) * (x.re * y.re + x.im * y.im)
                    })
                    .sum::<f64>();
            }
            normal[j * RANK + j] += 1e-8;
        }
        cholesky(&mut normal, RANK)?;
        let mut dual = vec![[C::default(); BINS]; RANK];
        for k in 0..bins {
            let mut re = [0.; RANK];
            let mut im = [0.; RANK];
            for (i, v) in basis.iter().enumerate() {
                re[i] = v[k].re * (weight(k) * steering_weight(k)).powi(2);
                im[i] = v[k].im * (weight(k) * steering_weight(k)).powi(2);
            }
            solve(&normal, &mut re);
            solve(&normal, &mut im);
            for (i, row) in dual.iter_mut().enumerate() {
                row[k] = C::new(re[i], im[i]);
            }
        }
        Ok(Self { bins, basis, dual })
    }

    /// A pressure-only PCA fit understates phase error at quiet shadowed
    /// ears. For each vertex, minimize the residual relative to its complex
    /// target, weighting quadrature error by 1/ω (phase delay in samples).
    fn steer(&self, row: &Row) -> Result<[f32; RANK], BinauralError> {
        let mut a = [0.; RANK * RANK];
        let mut b = [0.; RANK];
        for k in 0..self.bins {
            let v = row.target[k];
            // Between vertices, a small in-phase error can turn into a
            // large phase error when two pressures nearly cancel. Below
            // −12 dB tighten the complex fit, especially its in-phase
            // part. Cap the extra leverage at −24 dB. Leave the crossover
            // shoulder and the clipped-delay fit unchanged.
            let shadow = if self.bins == BINS && k < LF_BINS {
                (0.25 / v.norm().max(0.0625)).max(1.)
            } else {
                1.
            };
            let pressure = shadow * shadow;
            let inv = v.conj() * (steering_weight(k) * shadow / v.norm_sqr().max(1e-8));
            let goal = row.residual[k] * inv;
            let delay = if k == 0 { 0. } else { 1. / omega(k) };
            let mut x = [C::default(); RANK];
            for (i, basis) in self.basis.iter().enumerate() {
                let y = basis[k] * inv;
                x[i] = C::new(y.re * pressure, y.im * delay);
                b[i] += x[i].re * goal.re * pressure + x[i].im * goal.im * delay;
                for j in 0..=i {
                    a[i * RANK + j] += x[i].re * x[j].re + x[i].im * x[j].im;
                }
            }
        }
        let peak = (0..RANK).map(|i| a[i * RANK + i]).fold(0., f64::max);
        for j in 0..RANK {
            a[j * RANK + j] += peak * 1e-10 + 1e-12;
        }
        cholesky(&mut a, RANK)?;
        solve(&a, &mut b);
        if b.iter().any(|x| !x.is_finite() || x.abs() > 128.) {
            return Err(invalid());
        }
        Ok(b.map(|x| x as f32))
    }
}

fn angle([x, y, z]: [f32; 3]) -> (f32, f32) {
    (y.atan2(x), z.atan2(x.hypot(y)))
}

/// The HOA filters supplied here do not include the encoder's 24-sample
/// transport. Evaluate the target in exactly that ear-aligned time frame.
pub(crate) fn prepare(p: &Profile, filters: &[Vec<[f32; 2]>]) -> Result<Correction, BinauralError> {
    let order = match filters.len() {
        16 => 3,
        25 => 4,
        _ => return Err(invalid()),
    };
    if filters
        .iter()
        .any(|v| v.len() != PADDED || !v.iter().flatten().all(|x| x.is_finite()))
    {
        return Err(invalid());
    }
    let fourier: Vec<Spectrum> = (0..PADDED)
        .map(|n| std::array::from_fn(|k| C::from_polar(1., -omega(k) * n as f64)))
        .collect();
    let decoder: Vec<[Spectrum; 2]> = filters
        .iter()
        .map(|h| std::array::from_fn(|ear| response(h.iter().map(|x| x[ear]), &fourier)))
        .collect();
    let mut rows = Vec::with_capacity(p.directions().len());
    let mut delays = Vec::with_capacity(p.directions().len());
    for &point in p.directions() {
        let (az, el) = angle(point);
        let h = p.kernel(az, el, PREPARED_RADIUS);
        let total = p.weighted_delay(p.weights(az, el), PREPARED_RADIUS);
        let offset = offset(h.itd, total);
        delays.push((h.itd, total, offset));
        let y = encode(az, el, order);
        let pair = std::array::from_fn(|ear| {
            let delay = (REFERENCE_DELAY - BILATERAL_BASE) as f64
                + if ear == 0 {
                    f64::from(offset)
                } else {
                    -f64::from(offset)
                };
            let mut target = response(h.ears[ear].iter().copied(), &fourier);
            for (k, x) in target.iter_mut().enumerate() {
                *x *= C::from_polar(1., -omega(k) * delay);
            }
            let mut residual = target;
            for (column, &w) in decoder.iter().zip(&y) {
                for (x, &v) in residual.iter_mut().zip(&column[ear]) {
                    *x -= v * f64::from(w);
                }
            }
            Row { target, residual }
        });
        rows.push(pair);
    }
    // The admissible interval is convex in nominal and total delay. If all
    // vertices fit, so does any barycentric combination at any live radius.
    let rephase = delays.iter().any(|&(_, _, shift)| shift != 0.);
    // Large residual delays need FIR support for motion between measured
    // arrivals. Keep that fit below 1.5 kHz to contain crossover overshoot.
    let rank = if rephase { TIMING_MODES } else { RANK };
    let modes = principal::<FEATURES>(covariance(&rows, p.areas(), rephase), rank);
    let filters = synthesize(&modes, &fourier, rephase)?;
    let fit = Fit::new(&filters, &fourier, rephase)?;
    let angular: Vec<Gains> = decoder
        .iter()
        .map(|v| v.each_ref().map(|h| project(&fit.dual, h)))
        .collect();
    let mut weights = Vec::with_capacity(rows.len());
    let mut timing = if rephase {
        Vec::with_capacity(rows.len())
    } else {
        Vec::new()
    };
    for ((pair, (nominal, total, shift)), &point) in rows.iter().zip(delays).zip(p.directions()) {
        let (az, el) = angle(point);
        let mut gains = [fit.steer(&pair[0])?, fit.steer(&pair[1])?];
        for (g, y) in angular.iter().zip(encode(az, el, order)) {
            add(&mut gains, g, y);
        }
        if rephase {
            let centered = std::array::from_fn(|ear| {
                // Store the centered target contribution. Only the missing
                // phase increment needs projection at a clipped direction.
                let d = if ear == 0 { shift } else { -shift };
                let centered = std::array::from_fn(|k| {
                    pair[ear].target[k] * C::from_polar(1., omega(k) * f64::from(d))
                });
                let difference = std::array::from_fn(|k| centered[k] - pair[ear].target[k]);
                let extra = project(&fit.dual, &difference);
                for (g, v) in gains[ear].iter_mut().zip(extra) {
                    *g += v;
                }
                centered
            });
            timing.push(Timing {
                nominal,
                total,
                centered,
            });
        }
        weights.push(gains);
    }
    Ok(Correction {
        stop_bound: stop_bound(&filters)?,
        filters,
        weights,
        timing,
        dual: if rephase { fit.dual } else { Vec::new() },
        angular,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Direct complex evaluation independent of the design grid, projection,
    // and partitioned renderer. The propagation phase is restored only once.
    fn transfer(samples: impl DoubleEndedIterator<Item = f32>, z: C) -> C {
        samples
            .rev()
            .fold(C::default(), |h, x| h * z + f64::from(x))
    }

    fn verify(
        p: &Profile,
        order: u8,
        extra: impl Iterator<Item = (f32, f32)>,
        frequencies: impl Iterator<Item = f64>,
    ) {
        let decoder = crate::solver::prepare(order, PREPARED_RADIUS, Some(p), true).unwrap();
        let correction = prepare(p, &decoder).unwrap();
        assert_eq!(correction.filters.len(), RANK);
        assert_eq!(correction.weights.len(), p.directions().len());
        let probes: Vec<_> = p
            .directions()
            .iter()
            .copied()
            .map(angle)
            .chain(extra)
            .map(|(az, el)| {
                let y = encode(az, el, order);
                let w = correction.interpolate(p.weights(az, el), az, el);
                let total = p.weighted_delay(p.weights(az, el), PREPARED_RADIUS);
                (p.kernel(az, el, PREPARED_RADIUS), y, w, total)
            })
            .collect();
        let mut worst = [0.0_f64; 3];
        for hz in frequencies {
            let rad = TAU * hz / 48_000.;
            let z = C::from_polar(1., -rad);
            let response = |filters: &[Vec<[f32; 2]>]| -> Vec<[C; 2]> {
                filters
                    .iter()
                    .map(|h| std::array::from_fn(|e| transfer(h.iter().map(|x| x[e]), z)))
                    .collect()
            };
            let sh = response(&decoder);
            let basis = response(&correction.filters);
            for (h, y, g, total) in &probes {
                let errors: [C; 2] = std::array::from_fn(|e| {
                    let sign = if e == 0 { -1. } else { 1. };
                    let target = transfer(h.ears[e].iter().copied(), z)
                        * C::from_polar(1., -rad * (48. + sign * 0.5 * f64::from(h.itd)));
                    let base: C = sh.iter().zip(y).map(|(h, &x)| h[e] * f64::from(x)).sum();
                    let delta: C = basis
                        .iter()
                        .zip(&g[e])
                        .map(|(h, &x)| h[e] * f64::from(x))
                        .sum();
                    let arrival = 24. + sign * 0.5 * f64::from(prealignment(h.itd, *total));
                    (base + delta) * C::from_polar(1., -rad * arrival) / target
                });
                let [l, r] = errors;
                let delay = (l / r).arg().abs() / rad;
                let common = (l * r).arg().abs() / (2. * rad);
                let gain = errors
                    .iter()
                    .map(|x| (20. * x.norm().log10()).abs())
                    .fold(0., f64::max);
                assert!(delay.is_finite() && common.is_finite() && gain.is_finite());
                worst[0] = worst[0].max(delay * 1e6 / 48_000.);
                worst[1] = worst[1].max(common);
                worst[2] = worst[2].max(gain);
            }
        }
        eprintln!(
            "order {order}, {} directions, max ITD µs/common samples/gain dB {worst:?}",
            probes.len()
        );
        assert!(worst[0] < 20. && worst[1] < 0.05 && worst[2] < 0.5);
    }

    #[test]
    fn finite_decoder_matches_measured_and_interpolated_lf_pressure() {
        for bytes in [
            include_bytes!("../data/sadie-h7.sofa").as_slice(),
            include_bytes!("../tests/data/phase0.sofa").as_slice(),
        ] {
            let profile = Profile::from_bytes(bytes.to_vec()).unwrap();
            for order in [3, 4] {
                let extra = (0..512).map(|i| {
                    let az = (i as f64 * PI * (3. - 5_f64.sqrt())) % TAU;
                    let el = (1. - (2 * i + 1) as f64 / 512.).asin();
                    (az as f32, el as f32)
                });
                let tones = [31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500.];
                verify(&profile, order, extra, tones.into_iter());
            }
        }
    }

    #[test]
    #[ignore = "local HUTUBS pp2 via MERULA_TEST_HUTUBS_SOFA"]
    fn pp2_near_nadir_lf_cancellation_preserves_phase() {
        // At 120° / −89.25° the left ear falls below −47 dB near
        // 1230 Hz. Neither adjacent anchor has a null of this depth.
        let p = Profile::load(&std::env::var("MERULA_TEST_HUTUBS_SOFA").unwrap()).unwrap();
        for order in [3, 4] {
            let extra = (1..=20).flat_map(|step| {
                let el = (-90. + step as f32 * 0.05).to_radians();
                (0..360)
                    .step_by(5)
                    .map(move |az| ((az as f32).to_radians(), el))
            });
            verify(&p, order, extra, (1150..=1300).map(f64::from));
        }
    }

    #[test]
    fn maximum_sparse_delay_survives_motion_through_the_encoder_limit() {
        use crate::{
            DecoderMode, HeadPose,
            hoa_bus::{HoaBus, SourceState},
        };
        use std::sync::Arc;

        // Both lateral IRs have a built-in 14-sample lag. Raise the extra
        // fractional delay from 1.5 to 50 so the two anchors reach ±64.
        let mut bytes = include_bytes!("../tests/data/phase0.sofa").to_vec();
        let pattern = [0_f64, 0., 0., 1.5, 0., 0., 1.5, 0.]
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect::<Vec<_>>();
        let at = bytes
            .windows(pattern.len())
            .position(|x| x == pattern)
            .unwrap();
        for ear in [3, 6] {
            let pos = at + 8 * ear;
            bytes[pos..pos + 8].copy_from_slice(&50_f64.to_le_bytes());
        }
        let p = Profile::from_bytes(bytes).unwrap();
        let banks = [3, 4]
            .map(|order| crate::solver::prepare(order, PREPARED_RADIUS, Some(&p), true).unwrap());
        let fit = Arc::new(banks.each_ref().map(|bank| prepare(&p, bank).unwrap()));
        assert!(fit.iter().all(|c| !c.timing.is_empty()));
        const N: usize = 480;
        let mut bus =
            HoaBus::with_corrections(N, 3, DecoderMode::BiMagLs, &[banks], Some(fit)).unwrap();
        let mut source = SourceState::default();
        let rad = TAU * 500. / 48_000.;
        let tone: [f32; N] = std::array::from_fn(|i| (rad * i as f64).sin() as f32);
        let mut worst = 0.0_f64;
        let mut reached_limit = false;
        for b in 0..=720 {
            // Sweep −90° to +90° through both clipping boundaries. The
            // measured response is a single impulse after common EQ.
            let az = (b as f32 * 0.25 - 90.).to_radians();
            let mesh = p.weights(az, 0.);
            let total = p.weighted_delay(mesh, PREPARED_RADIUS);
            let nominal = p.delay(az, 0., PREPARED_RADIUS);
            let actual = prealignment(nominal, total) + total * (0.110 / PREPARED_RADIUS - 1.);
            assert!(actual.abs() <= 43.87501);
            reached_limit |= actual.abs() > 43.87499;
            bus.begin(if b < 360 { 3 } else { 4 }, 0.110, &HeadPose::default());
            bus.add(
                &mut source,
                &tone,
                1.,
                [az, 0.],
                az.sin(),
                ([total, nominal], mesh, [az, 0.]),
            );
            let mut out = [[0.; 2]; N];
            bus.finish_add(&mut out);
            if b == 0 {
                continue;
            }
            // Estimate ITD directly from rendered tones, with the known
            // octahedral weights at mid-block as an independent reference.
            let mid = (b as f64 * 0.25 - 90.125).to_radians();
            let side = mid.sin() / (mid.cos().abs() + mid.sin().abs());
            let expected = 64. * side * 0.110 / 0.0875;
            let [l, r] =
                [0, 1].map(|ear| transfer(out.iter().map(|s| s[ear]), C::from_polar(1., -rad)));
            assert!(l.norm().min(r.norm()) > 20.);
            let delta = (l / r * C::from_polar(1., -rad * expected)).arg().abs() / rad;
            worst = worst.max(delta * 1e6 / 48_000.);
        }
        eprintln!("maximum 500 Hz moving ITD error {worst} µs");
        assert!(reached_limit && worst < 20.);
    }

    #[test]
    fn between_bin_stopband_bound_contains_narrow_peak() {
        let h: Vec<_> = (0..LENGTH)
            .map(|i| {
                let v = (TAU * 7_341.6 * i as f64 / 48_000.).cos() as f32;
                [v; 2]
            })
            .collect();
        let bounds = stop_bound(std::slice::from_ref(&h)).unwrap();
        let peak = transfer(
            h.iter().map(|x| x[0]),
            C::from_polar(1., -TAU * 7341.6 / 48_000.),
        )
        .norm();
        assert!(peak > 90. && peak <= f64::from(bounds[0]));
    }

    #[test]
    fn malformed_filter_banks_fail_before_the_fit() {
        let profile =
            Profile::from_bytes(include_bytes!("../tests/data/phase0.sofa").to_vec()).unwrap();
        assert!(prepare(&profile, &[]).is_err());
        let mut filters = vec![vec![[0.; 2]; 256]; 16];
        filters[0][7][1] = f32::NAN;
        assert!(prepare(&profile, &filters).is_err());
        filters[0][7][1] = 0.;
        filters[7].pop();
        assert!(prepare(&profile, &filters).is_err());
    }
}
