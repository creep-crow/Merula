//! Low-frequency steering for the single-bus MagLS-PC decoder. A mono
//! source feeds ACN channels and 16 common / 16 lateral scalar coefficients.
//! The same causal stereo kernels apply at every radius. Propagation phase
//! appears in the control weights, never as a per-source delay or FIR.

use crate::{
    BinauralError, SAMPLE_RATE_HZ,
    correction::{cholesky, principal, solve},
    direct_path::REFERENCE_DELAY,
    hoa_bus::{OrderPair, PREPARED_RADIUS, encode},
    sofa::Profile,
};
use realfft::num_complex::{Complex32, Complex64 as C};
use std::{
    f64::consts::{PI, TAU},
    sync::Arc,
};

const MODES: usize = 16;
pub(crate) const MAG_RANK: usize = 2 * MODES;
const BINS: usize = 33;
const FEATURES: usize = 2 * BINS;
const LENGTH: usize = 256;
const STEP: f64 = TAU / 1024.;
const CENTRE: f64 = REFERENCE_DELAY as f64;
const RADII: [f32; 3] = [0.070, PREPARED_RADIUS, 0.110];
type Spectrum = [C; BINS];
// Vertex DTFs are immutable prepared data. Keeping these bins in f32 cuts
// the shared correction point table in half while all fitting and projection
// math continues in the existing f64 `Spectrum` domain.
type PackedSpectrum = [Complex32; BINS];
type Series = [f64; FEATURES];
type Modes = [f32; MODES];
type Gains = [f32; MAG_RANK];
const ZERO: Gains = [0.; MAG_RANK];

fn invalid() -> BinauralError {
    BinauralError::InvalidConfig("Invalid shared MagLS-PC correction".into())
}

// DC has no imaginary component. Store the first frequency derivative there,
// scaled to one grid interval, so the fit also preserves the time origin.
fn wave(t: f64) -> Spectrum {
    std::array::from_fn(|k| {
        if k == 0 {
            C::new(1., -STEP * t)
        } else {
            C::from_polar(1., -STEP * k as f64 * t)
        }
    })
}

fn response<const N: usize>(h: impl Iterator<Item = f32>, fourier: &[[C; N]]) -> [C; N] {
    let mut y = [C::default(); N];
    for (v, row) in h.zip(fourier) {
        for (x, c) in y.iter_mut().zip(row) {
            *x += *c * f64::from(v);
        }
    }
    y
}

fn series(x: &Spectrum) -> Series {
    std::array::from_fn(|i| if i % 2 == 0 { x[i / 2].re } else { x[i / 2].im })
}

fn delay(mut x: Spectrum, samples: f64) -> Spectrum {
    x[0].im -= STEP * samples * x[0].re;
    let step = C::from_polar(1., -STEP * samples);
    let mut rotation = step;
    for value in &mut x[1..] {
        *value *= rotation;
        rotation *= step;
    }
    x
}

struct Vertex {
    propagation: [f32; 3],
    dtf: [PackedSpectrum; 2],
    min_real: [f64; 2],
}

impl Vertex {
    fn target(&self, index: usize, ear: usize) -> Spectrum {
        let sign = if ear == 0 { -0.5 } else { 0.5 };
        let spectrum = self.dtf[ear].map(|z| C::new(f64::from(z.re), f64::from(z.im)));
        delay(spectrum, sign * f64::from(self.propagation[index]))
    }
}

#[derive(Clone)]
pub(crate) struct MagCorrection {
    pub(crate) filters: Vec<Vec<[f32; 2]>>,
    points: Arc<[Vertex]>,
    dual: Vec<Modes>,
    // Each ACN filter projected onto the same temporal modes for each radius.
    angular: [Vec<Gains>; 3],
    phase: Vec<[Gains; 3]>,
    shadow: Vec<Shadow>,
}

impl MagCorrection {
    pub(crate) fn vertices(&self) -> usize {
        self.phase.len()
    }

    #[cfg(test)]
    pub(crate) fn mock(filters: Vec<Vec<[f32; 2]>>, weights: Vec<[Gains; 3]>) -> Self {
        Self {
            filters,
            points: Arc::from([]),
            dual: Vec::new(),
            angular: Default::default(),
            phase: weights,
            shadow: vec![],
        }
    }

    /// gains are the normalized 70, 87.5 and 110 mm contributions for this
    /// order. Mix the propagation delays before evaluating the phase. Doing
    /// this after interpolation of delayed responses would smear the ITD.
    pub(crate) fn interpolate(
        &self,
        vertices: [(usize, f32); 3],
        az: f32,
        el: f32,
        gains: [f32; 3],
    ) -> Gains {
        self.project_directions(vertices, az, el, [gains])[0]
    }

    /// Reuse the interpolated DTF and directional harmonics across the
    /// start and end of a radius edit.
    pub(crate) fn interpolate_pair(
        &self,
        vertices: [(usize, f32); 3],
        az: f32,
        el: f32,
        gains: [[f32; 3]; 2],
    ) -> [Gains; 2] {
        self.project_directions(vertices, az, el, gains)
    }

    // Keep the small phase accumulation separate from the three wide
    // spectra. All contributions retain vertex-major, then radius order.
    #[inline(never)]
    fn mix_phase<const N: usize>(
        &self,
        vertices: [(usize, f32); 3],
        gains: &[[f32; 3]; N],
        correction: &mut [Gains; N],
    ) -> bool {
        for (i, w) in vertices {
            if w == 0. {
                continue;
            }
            let Some(rows) = self.phase.get(i) else {
                return false;
            };
            for (dst, mix) in correction.iter_mut().zip(gains) {
                for (row, &g) in rows.iter().zip(mix) {
                    if g != 0. {
                        add(dst, row, w * g);
                    }
                }
            }
        }
        true
    }

    fn project_directions<const N: usize>(
        &self,
        vertices: [(usize, f32); 3],
        az: f32,
        el: f32,
        gains: [[f32; 3]; N],
    ) -> [Gains; N] {
        let mut correction = [ZERO; N];
        if !self.mix_phase(vertices, &gains, &mut correction) {
            return [ZERO; N];
        }
        #[cfg(test)]
        if self.points.is_empty() {
            return correction;
        }
        // Interpolate each complex bin in one pass. A zero-weight entry
        // may be a placeholder, so never use its index for a lookup.
        let [(a, wa), (b, wb), (c, wc)] =
            vertices.map(|(i, w)| (&self.points[if w == 0. { 0 } else { i }], f64::from(w)));
        let propagation: [f64; 3] = std::array::from_fn(|i| {
            f64::from(a.propagation[i]) * wa
                + f64::from(b.propagation[i]) * wb
                + f64::from(c.propagation[i]) * wc
        });
        // Nonnegative weights preserve a componentwise lower bound.
        // Use the same f64 products and summation order as the DTF.
        // A sufficiently large real part alone rules out a weak ear,
        // including between vertices with unrelated phase.
        let signed = wa < 0. || wb < 0. || wc < 0.;
        let lower: [f64; 2] = std::array::from_fn(|ear| {
            a.min_real[ear] * wa + b.min_real[ear] * wb + c.min_real[ear] * wc
        });
        let mut pair = [[C::default(); BINS]; 2];
        let (a, b, c) = (
            a.dtf.as_flattened(),
            b.dtf.as_flattened(),
            c.dtf.as_flattened(),
        );
        for (k, v) in pair.as_flattened_mut().iter_mut().enumerate() {
            let av = C::new(f64::from(a[k].re), f64::from(a[k].im));
            let bv = C::new(f64::from(b[k].re), f64::from(b[k].im));
            let cv = C::new(f64::from(c[k].re), f64::from(c[k].im));
            *v = av * wa + bv * wb + cv * wc;
        }
        // Evaluate the truncated field in the same head-relative direction
        // as the rotated bus. Interpolating the vertex ACNs is not equivalent.
        let order = if self.angular[0].len() == 16 { 3 } else { 4 };
        let y = encode(az, el, order);
        for (out, mix) in correction.iter_mut().zip(gains) {
            let itd = propagation
                .iter()
                .zip(mix)
                .map(|(v, g)| v * f64::from(g))
                .sum::<f64>();
            let projected = project_delay(&self.dual, &pair, itd);
            add(out, &projected, 1.);
            for (bank, gain) in self.angular.iter().zip(mix) {
                if gain != 0. {
                    for (acn, &v) in bank.iter().zip(&y) {
                        add(out, acn, -gain * v);
                    }
                }
            }
            for (ear, side) in pair.iter().enumerate() {
                if (signed || lower[ear] < SHADOW_AMPLITUDE)
                    && side[4..].iter().any(|z| z.norm_sqr() < SHADOW_POWER)
                {
                    self.correct_shadow(ear, side, itd, &y, mix, out);
                }
            }
        }
        correction
    }

    // An interpolation cell can contain a deeper null than any of its
    // vertices. Near that null, estimate the minimum between consecutive
    // bins and correct the local complex pressure. All projection matrices
    // were prepared offline. Keep the ordinary source path free of this work.
    #[inline(never)]
    fn correct_shadow(
        &self,
        ear: usize,
        signal: &Spectrum,
        itd: f64,
        y: &[f32; 25],
        gains: [f32; 3],
        out: &mut Gains,
    ) {
        let sign = if ear == 0 { 1. } else { -1. };
        // Near DC the first moment already fixes the slope. Start four
        // bins out to avoid extrapolating into that constrained region.
        let mut selected = 0u64;
        for (k, z) in signal.iter().enumerate().skip(4) {
            if z.norm_sqr() < SHADOW_POWER {
                selected |= 1 << k;
            }
        }
        // The upper endpoint uses the previous two samples for a one-sided
        // interpolation. Every interior sample uses its two neighbours.
        let last = selected & (1 << (BINS - 1));
        let wanted = selected | (selected << 1) | (selected >> 1) | (last >> 2);
        let mut error = [C::default(); BINS];
        let step = C::from_polar(1., sign * STEP * 0.5 * itd);
        let mut phase = C::new(1., 0.);
        for (k, bin) in self.shadow.iter().enumerate() {
            if wanted & (1 << k) != 0 {
                let mut e = signal[k] * phase;
                for (acns, gain) in bin.banks.iter().zip(gains) {
                    if gain != 0. {
                        for (&v, &a) in acns[ear].iter().zip(y) {
                            e -= v * f64::from(a * gain);
                        }
                    }
                }
                for (i, h) in bin.modes.iter().enumerate() {
                    e -= *h * (f64::from(out[i]) + sign * f64::from(out[i + MODES]));
                }
                error[k] = e;
            }
            phase *= step;
        }
        // The unit weight of the unmodified result gives a smooth onset
        // as the power approaches the threshold from below.
        let mut total = 1.;
        let mut delta = [0.; MODES];
        while selected != 0 {
            let k = selected.trailing_zeros() as usize;
            selected &= selected - 1;
            let power = signal[k].norm_sqr();
            let weight = (SHADOW_POWER / power.max(0.005 * 0.005) - 1.).powi(2);
            // Locate the minimum of the local power parabola, limiting
            // extrapolation to one grid interval even at a flat minimum.
            let (offset, adjustment) = if k + 1 < BINS {
                let left = signal[k - 1].norm_sqr();
                let right = signal[k + 1].norm_sqr();
                let d = (0.5 * (left - right) / (left + right - 2. * power).max(0.005 * 0.005))
                    .clamp(-1., 1.);
                (d, error[k] + 0.5 * d * (error[k + 1] - error[k - 1]))
            } else {
                let prev = signal[k - 1].norm_sqr();
                let prior = signal[k - 2].norm_sqr();
                let d = (0.5 * (4. * prev - 3. * power - prior)
                    / (power - 2. * prev + prior).max(0.005 * 0.005))
                .clamp(-1., 0.);
                let slope = 0.5 * (3. * error[k] - 4. * error[k - 1] + error[k - 2]);
                let curve = 0.5 * (error[k] - 2. * error[k - 1] + error[k - 2]);
                (d, error[k] + d * (slope + d * curve))
            };
            let other = if offset > 0. { k + 1 } else { k - 1 };
            let blend = offset.abs();
            for (idx, v) in delta.iter_mut().enumerate() {
                let a = self.shadow[k].restore[idx];
                let b = self.shadow[other].restore[idx];
                let coeff = a + (b - a) * blend;
                *v += weight * (adjustment.re * coeff.re + adjustment.im * coeff.im);
            }
            total += weight;
        }
        for (i, v) in delta.into_iter().enumerate() {
            let correction = (0.5 * v / total) as f32;
            out[i] += correction;
            out[i + MODES] += correction * sign as f32;
        }
    }
}

// Softly activate below -20 dB relative to unit pressure. Compute the
// regularized minimum-energy update for a requested complex pressure
// increment, subject to zero sum and zero first moment.
const SHADOW_AMPLITUDE: f64 = 0.1;
const SHADOW_POWER: f64 = SHADOW_AMPLITUDE * SHADOW_AMPLITUDE;
#[derive(Clone)]
struct Shadow {
    banks: [[Vec<C>; 2]; 3],
    modes: [C; MODES],
    restore: [C; MODES],
}
fn shadows(
    banks: &Angular,
    filters: &[Vec<[f32; 2]>],
    fourier: &[Spectrum],
) -> Result<Vec<Shadow>, BinauralError> {
    let f: Vec<_> = filters[..MODES]
        .iter()
        .map(|h| response(h.iter().map(|v| v[0]), fourier))
        .collect();
    let mut gram = [0.; MODES * MODES];
    for (i, x) in f.iter().enumerate() {
        for (j, y) in f.iter().take(i + 1).enumerate() {
            gram[i * MODES + j] = dot(&series(x), &series(y));
        }
        gram[i * MODES + i] += 1e-4;
    }
    let moments = std::array::from_fn(|i| std::array::from_fn(|m| series(&f[m])[i]));
    let fit = Fit::new(gram, moments)?;
    let mut out = Vec::with_capacity(BINS);
    for k in 0..BINS {
        let modes: [C; MODES] = std::array::from_fn(|m| f[m][k]);
        let a = modes.map(|z| z.re);
        let b = modes.map(|z| z.im);
        let u = fit.solve(a, [0.; 2])?.map(f64::from);
        let v = fit.solve(b, [0.; 2])?.map(f64::from);
        // Invert the two-dimensional response to real and imaginary
        // perturbations. A diagonal floor limits nearly singular updates.
        let aa = dot(&a, &u) + 0.005;
        let bb = dot(&b, &v) + 0.005;
        let ab = 0.5 * (dot(&a, &v) + dot(&b, &u));
        let det = aa * bb - ab * ab;
        if !det.is_finite() || det <= 0. {
            return Err(invalid());
        }
        let restore = std::array::from_fn(|i| {
            C::new((bb * u[i] - ab * v[i]) / det, (aa * v[i] - ab * u[i]) / det)
        });
        let bank = std::array::from_fn(|i| {
            std::array::from_fn(|ear| banks[i].iter().map(|h| h[ear][k]).collect())
        });
        out.push(Shadow {
            banks: bank,
            modes,
            restore,
        });
    }
    Ok(out)
}

fn add(out: &mut Gains, x: &Gains, w: f32) {
    for (y, &v) in out.iter_mut().zip(x) {
        *y += v * w;
    }
}

fn project(dual: &[Modes], pair: &[Spectrum; 2]) -> Gains {
    project_delay(dual, pair, 0.)
}

fn project_delay(dual: &[Modes], pair: &[Spectrum; 2], itd: f64) -> Gains {
    let mut out = ZERO;
    let (mid, side) = out.split_at_mut(MODES);
    let theta = STEP * 0.5 * itd;
    let step = C::from_polar(1., theta);
    let mut phase = step;
    for (k, ((&a, &b), rows)) in pair[0]
        .iter()
        .zip(&pair[1])
        .zip(dual.chunks_exact(2))
        .enumerate()
    {
        let (a, b) = if k == 0 {
            (
                C::new(a.re, a.im + theta * a.re),
                C::new(b.re, b.im - theta * b.re),
            )
        } else {
            let z = (a * phase, b * phase.conj());
            phase *= step;
            z
        };
        for (row, l, r) in [(&rows[0], a.re, b.re), (&rows[1], a.im, b.im)] {
            let sum = (0.5 * (l + r)) as f32;
            let diff = (0.5 * (l - r)) as f32;
            for i in 0..MODES {
                mid[i] += row[i] * sum;
                side[i] += row[i] * diff;
            }
        }
    }
    out
}

fn weights() -> Series {
    std::array::from_fn(|i| {
        let f = (i / 2) as f64 / (BINS - 1) as f64;
        f.max(0.1).powf(-0.35) * if i < 2 { 3. } else { 1. }
    })
}

fn accumulate(cov: &mut [f64], x: &Series, w: f64) {
    for (dest, &a) in cov.chunks_exact_mut(FEATURES).zip(x) {
        for (y, b) in dest.iter_mut().zip(x) {
            *y += w * a * b;
        }
    }
}

type Angular = [Vec<[Spectrum; 2]>; 3];

// Weighted temporal covariance over the full measured sphere, both ears
// and all three already phase-registered decoder banks. The common temporal
// basis makes an arbitrary mixture of the banks a linear operation.
fn basis(p: &Profile, points: &[Vertex], banks: &Angular, w: &Series, order: u8) -> Vec<Series> {
    let mut cov = vec![0.; FEATURES * FEATURES];
    for ((point, &[x, y, z]), &area) in points.iter().zip(p.directions()).zip(p.areas()) {
        let y = encode(y.atan2(x), z.atan2(x.hypot(y)), order);
        for (i, bank) in banks.iter().enumerate() {
            for ear in 0..2 {
                let mut residual = point.target(i, ear);
                let floor = residual.iter().map(|v| v.norm()).fold(f64::MAX, f64::min);
                for (row, &coef) in bank.iter().zip(&y) {
                    for (dst, src) in residual.iter_mut().zip(&row[ear]) {
                        *dst -= *src * f64::from(coef);
                    }
                }
                let mut x = series(&residual);
                for (a, b) in x.iter_mut().zip(w) {
                    *a *= b;
                }
                accumulate(
                    &mut cov,
                    &x,
                    f64::from(area) / (4. * PI * floor.max(0.01).sqrt()),
                );
            }
        }
    }
    // A weak causal prior keeps missing temporal modes defined on sparse
    // grids. Its support covers the earliest arrivals and the DTF decay.
    for t in 0..180 {
        let d = t as f64 - CENTRE;
        let mut x = series(&wave(d));
        for (a, b) in x.iter_mut().zip(w) {
            *a *= b;
        }
        accumulate(&mut cov, &x, 1e-7 * (-(d.abs() - 26.).max(0.) / 15.).exp());
    }
    principal::<FEATURES>(cov, MODES)
}

// Solve for a causal temporal FIR per mode. Penalize the integral of the
// stop-band power, with extra weight at the start of the diffuse EQ band.
fn synthesize(
    basis: &[Series],
    fourier: &[Spectrum],
    w: &Series,
) -> Result<Vec<Vec<[f32; 2]>>, BinauralError> {
    let a: Vec<_> = fourier[..LENGTH]
        .iter()
        .map(|h| {
            let mut x = series(h);
            for (a, b) in x.iter_mut().zip(w) {
                *a *= b;
            }
            x
        })
        .collect();
    let mut normal = vec![0.; LENGTH * LENGTH];
    let edge = TAU * 2100. / f64::from(SAMPLE_RATE_HZ);
    let penalty: Vec<_> = (0..LENGTH)
        .map(|n| {
            let d = n as f64;
            let stop = if n == 0 {
                1.
            } else {
                -(edge * d).sin() / ((PI - edge) * d)
            };
            let shoulder = (2000..2500)
                .step_by(50)
                .map(|f| (d * TAU * f as f64 / f64::from(SAMPLE_RATE_HZ)).cos())
                .sum::<f64>();
            0.006 * (BINS as f64 * stop + if n == 0 { 0.001 } else { 0. }) + 0.0003 * shoulder
        })
        .collect();
    for (i, row) in normal.chunks_exact_mut(LENGTH).enumerate() {
        for (j, v) in row.iter_mut().enumerate().take(i + 1) {
            *v = penalty[i - j] + dot(&a[i], &a[j]);
        }
    }
    cholesky(&mut normal, LENGTH)?;
    let mut filters = vec![vec![[0.; 2]; LENGTH]; MAG_RANK];
    for (i, b) in basis.iter().enumerate() {
        let mut rhs: Vec<_> = a.iter().map(|x| dot(x, b)).collect();
        solve(&normal, &mut rhs);
        for (t, x) in rhs.into_iter().enumerate() {
            if !x.is_finite() || x.abs() > 64. {
                return Err(invalid());
            }
            let h = x as f32;
            filters[i][t] = [h, h];
            filters[i + MODES][t] = [h, -h];
        }
    }
    Ok(filters)
}

fn dot(x: &[f64], y: &[f64]) -> f64 {
    x.iter().zip(y).map(|(a, b)| a * b).sum()
}

// Weighted linear pressure fit against the realized, quantized filters.
// The two equality constraints restore the DC sum and first moment exactly
// before conversion to float. No division by the target DC is needed.
fn projector(
    filters: &[Vec<[f32; 2]>],
    fourier: &[Spectrum],
    w: &Series,
) -> Result<Vec<Modes>, BinauralError> {
    let rows: Vec<_> = filters[..MODES]
        .iter()
        .map(|h| series(&response(h.iter().map(|v| v[0]), fourier)))
        .collect();
    let mut gram = [0.; MODES * MODES];
    for (i, a) in rows.iter().enumerate() {
        for (j, b) in rows.iter().take(i + 1).enumerate() {
            gram[i * MODES + j] = a
                .iter()
                .zip(b)
                .zip(w)
                .map(|((x, y), w)| x * y * w * w)
                .sum();
        }
        gram[i * MODES + i] += 1e-10;
    }
    let moments: [[f64; MODES]; 2] = std::array::from_fn(|i| std::array::from_fn(|m| rows[m][i]));
    let fit = Fit::new(gram, moments)?;
    let mut dual = vec![[0.; MODES]; FEATURES];
    for (i, out) in dual.iter_mut().enumerate() {
        let row = std::array::from_fn(|m| rows[m][i] * w[i] * w[i]);
        *out = fit.solve(row, std::array::from_fn(|j| if i == j { 1. } else { 0. }))?;
    }
    Ok(dual)
}

type Vector = [f64; MODES];
struct Fit {
    gram: [f64; MODES * MODES],
    moments: [Vector; 2],
    directions: [Vector; 2],
    schur: [f64; 4],
}

impl Fit {
    fn new(mut gram: [f64; MODES * MODES], moments: [Vector; 2]) -> Result<Self, BinauralError> {
        cholesky(&mut gram, MODES)?;
        let mut directions = moments;
        for v in &mut directions {
            solve(&gram, v);
        }
        let mut schur = [0.; 4];
        for (i, x) in moments.iter().enumerate() {
            for (j, y) in directions.iter().enumerate() {
                schur[i * 2 + j] = dot(x, y);
            }
        }
        cholesky(&mut schur, 2)?;
        Ok(Self {
            gram,
            moments,
            directions,
            schur,
        })
    }

    fn solve(&self, mut row: Vector, mut moments: [f64; 2]) -> Result<Modes, BinauralError> {
        solve(&self.gram, &mut row);
        for (v, b) in moments.iter_mut().zip(&self.moments) {
            *v -= dot(b, &row);
        }
        solve(&self.schur, &mut moments);
        for (a, b) in self.directions.iter().zip(moments) {
            for (x, y) in row.iter_mut().zip(a) {
                *x += y * b;
            }
        }
        let out = row.map(|x| x as f32);
        if !out.iter().all(|x| x.is_finite()) {
            return Err(invalid());
        }
        Ok(out)
    }
}

// Relative phase needs special care in the acoustic shadow. A pressure
// projection that is accurate in absolute units can rotate the phase of
// a nearly silent ear. Fit a small additional steering term at every vertex
// and radius. Both of its temporal moments are constrained to zero.
const FINE: usize = 2 * (BINS - 1);
const PHASE_WEIGHT: f64 = 0.2;
type Fine = [C; FINE];

struct PhaseFit {
    basis: Vec<Fine>,
    moments: [Vector; 2],
}

impl PhaseFit {
    fn adjustment(&self, goal: &Fine, error: &Fine) -> Result<Modes, BinauralError> {
        let mut gram = [0.; MODES * MODES];
        let mut rhs = [0.; MODES];
        let mut peak = 0.0_f64;
        for (k, (&h, &e)) in goal.iter().zip(error).enumerate() {
            let factor = h.conj() / h.norm_sqr().max(0.005 * 0.005);
            let loss = PHASE_WEIGHT / (STEP * 0.5 * (k + 1) as f64);
            let v = e * factor;
            peak = peak.max(v.im.abs() * loss);
            let mut x = [C::default(); MODES];
            for (i, b) in self.basis.iter().enumerate() {
                let z = b[k] * factor;
                x[i] = C::new(z.re, z.im * loss);
                rhs[i] += x[i].re * v.re + x[i].im * (v.im * loss);
                for j in 0..=i {
                    gram[i * MODES + j] += x[i].re * x[j].re + x[i].im * x[j].im;
                }
            }
        }
        let strength = (peak / (PHASE_WEIGHT * 0.005) - 1.).clamp(0., 1.) as f32;
        if strength == 0. {
            return Ok([0.; MODES]);
        }
        for i in 0..MODES {
            gram[i * MODES + i] += 1e-5;
        }
        let fit = Fit::new(gram, self.moments)?;
        let out = fit.solve(rhs, [0.; 2])?;
        Ok(out.map(|x| x * strength))
    }
}

fn refine(
    p: &Profile,
    points: &[Vertex],
    banks: &[OrderPair],
    index: usize,
    filters: &[Vec<[f32; 2]>],
    dual: &[Modes],
    angular: &[Vec<Gains>; 3],
) -> Result<Vec<[Gains; 3]>, BinauralError> {
    let fourier: Vec<Fine> = (0..LENGTH)
        .map(|i| {
            std::array::from_fn(|k| {
                C::from_polar(1., -(i as f64 - CENTRE) * STEP * 0.5 * (k + 1) as f64)
            })
        })
        .collect();
    let basis = filters[..MODES]
        .iter()
        .map(|h| response(h.iter().map(|v| v[0]), &fourier))
        .collect();
    let moments = std::array::from_fn(|j| {
        std::array::from_fn(|i| {
            filters[i]
                .iter()
                .enumerate()
                .map(|(k, x)| {
                    f64::from(x[0])
                        * if j == 0 {
                            1.
                        } else {
                            -STEP * (k as f64 - CENTRE)
                        }
                })
                .sum()
        })
    });
    let fit = PhaseFit { basis, moments };
    let dry: Vec<Vec<[Fine; 2]>> = banks
        .iter()
        .map(|b| {
            b[index]
                .iter()
                .map(|h| std::array::from_fn(|ear| response(h.iter().map(|v| v[ear]), &fourier)))
                .collect()
        })
        .collect();
    let mut result = vec![[ZERO; 3]; points.len()];
    for ((point, &[x, y, z]), out) in points.iter().zip(p.directions()).zip(&mut result) {
        let (az, el) = (y.atan2(x), z.atan2(x.hypot(y)));
        let y = encode(az, el, index as u8 + 3);
        let h = p.kernel(az, el, PREPARED_RADIUS);
        let dtf = h
            .ears
            .map(|ear| response(ear.into_iter(), &fourier[REFERENCE_DELAY..]));
        for (i, weights) in out.iter_mut().enumerate() {
            let mut base = project(dual, &[point.target(i, 0), point.target(i, 1)]);
            for (row, &coef) in angular[i].iter().zip(&y) {
                add(&mut base, row, -coef);
            }
            for (ear, sign) in [1., -1.].into_iter().enumerate() {
                let step = C::from_polar(1., STEP * 0.25 * f64::from(point.propagation[i]) * sign);
                let mut ph = step;
                let mut goal = dtf[ear];
                for v in &mut goal {
                    *v *= ph;
                    ph *= step;
                }
                let mut error = goal;
                for (row, &coef) in dry[i].iter().zip(&y) {
                    for (v, tap) in error.iter_mut().zip(&row[ear]) {
                        *v -= *tap * f64::from(coef);
                    }
                }
                for (m, row) in fit.basis.iter().enumerate() {
                    let gain = f64::from(base[m]) + sign * f64::from(base[m + MODES]);
                    for (v, tap) in error.iter_mut().zip(row) {
                        *v -= *tap * gain;
                    }
                }
                let gains = fit.adjustment(&goal, &error)?;
                for (m, g) in gains.into_iter().enumerate() {
                    weights[m] += 0.5 * g;
                    weights[m + MODES] += 0.5 * g * sign as f32;
                }
            }
        }
    }
    Ok(result)
}

/// Control-thread preparation after the three MagLS-PC radii have been
/// phase-registered. The two orders share the DTF samples and propagation data.
pub(crate) fn prepare(
    p: &Profile,
    banks: &[OrderPair],
) -> Result<[MagCorrection; 2], BinauralError> {
    if banks.len() != 3
        || banks.iter().any(|pair| {
            pair.iter().zip([16, 25]).any(|(bank, count)| {
                bank.len() != count
                    || bank
                        .iter()
                        .any(|h| h.len() != LENGTH || h.iter().flatten().any(|v| !v.is_finite()))
            })
        })
    {
        return Err(invalid());
    }
    let fourier: Vec<_> = (0..LENGTH).map(|t| wave(t as f64 - CENTRE)).collect();
    let direct = &fourier[REFERENCE_DELAY..];
    let points: Arc<[Vertex]> = p
        .directions()
        .iter()
        .map(|&[x, y, z]| {
            let (az, el) = (y.atan2(x), z.atan2(x.hypot(y)));
            let h = p.kernel(az, el, PREPARED_RADIUS);
            let vertices = p.weights(az, el);
            let dtf = h.ears.map(|ir| {
                response(ir.into_iter(), direct).map(|z| Complex32::new(z.re as f32, z.im as f32))
            });
            let min_real = dtf.each_ref().map(|side| {
                side[4..]
                    .iter()
                    .map(|z| f64::from(z.re))
                    .fold(f64::INFINITY, f64::min)
            });
            Vertex {
                propagation: RADII.map(|radius| p.residual(vertices, radius)),
                dtf,
                min_real,
            }
        })
        .collect();
    let w = weights();
    let build = |index: usize| -> Result<MagCorrection, BinauralError> {
        let spectral: Angular = std::array::from_fn(|i| {
            banks[i][index]
                .iter()
                .map(|h| std::array::from_fn(|ear| response(h.iter().map(|t| t[ear]), &fourier)))
                .collect()
        });
        let modes = basis(p, &points, &spectral, &w, 3 + index as u8);
        let filters = synthesize(&modes, &fourier, &w)?;
        let dual = projector(&filters, &fourier, &w)?;
        let shadow = shadows(&spectral, &filters, &fourier)?;
        let angular = spectral.map(|rows| rows.iter().map(|x| project(&dual, x)).collect());
        let phase = refine(p, &points, banks, index, &filters, &dual, &angular)?;
        Ok(MagCorrection {
            points: Arc::clone(&points),
            filters,
            dual,
            angular,
            phase,
            shadow,
        })
    };
    Ok([build(0)?, build(1)?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solver;

    const LOW: [f64; 20] = [
        31.5, 40., 50., 63., 100., 125., 250., 500., 750., 1000., 1205., 1215., 1235.2, 1238.4,
        1245., 1249.6, 1250., 1477.6, 1480.8, 1500.,
    ];

    // Independent, unpartitioned time-domain response of the aligned bank
    // mixture and the shared modes. Report phase error in samples.
    fn response_at(ir: &[f64], basis: &[C]) -> C {
        ir.iter().zip(basis).map(|(x, v)| *v * *x).sum()
    }

    fn origin(ir: &[f64]) -> f64 {
        let dc: f64 = ir.iter().sum();
        assert!(dc.abs() > 1e-8);
        ir.iter()
            .enumerate()
            .map(|(i, v)| i as f64 * v)
            .sum::<f64>()
            / dc
    }

    fn add_ir(y: &mut [[f64; 2]], h: &[[f32; 2]], gain: f32) {
        for (out, tap) in y.iter_mut().zip(h) {
            out[0] += f64::from(tap[0]) * f64::from(gain);
            out[1] += f64::from(tap[1]) * f64::from(gain);
        }
    }

    fn check_grid(profile: &Profile) {
        let mut banks: Vec<_> = RADII
            .into_iter()
            .map(|radius| [3, 4].map(|n| solver::prepare(n, radius, Some(profile), false).unwrap()))
            .collect();
        solver::align_radii(&mut banks).unwrap();
        assert!(prepare(profile, &banks[..2]).is_err());
        let models = prepare(profile, &banks).unwrap();
        let mut directions: Vec<_> = profile
            .directions()
            .iter()
            .map(|&[x, y, z]| (y.atan2(x), z.atan2(x.hypot(y))))
            .collect();
        // Vertex sweeps and a separate equal-area off-grid spiral. Retain
        // the low-elevation notches that exposed the original timing error.
        for i in 0..512 {
            let az = i as f64 * PI * (3. - 5_f64.sqrt());
            let el = (1. - (2 * i + 1) as f64 / 512.).asin();
            directions.push(((az % TAU) as f32, el as f32));
        }
        for (az, el) in [
            (76.7_f32, -75_f32),
            (-50., -75.),
            (-45., -81.),
            (60., 20.),
            (75.25, -75.),
            (75.16, -75.),
            (120., -89.3325),
            (120., -89.5),
            (140.832_1, -88.84208),
        ] {
            directions.push((az.to_radians(), el.to_radians()));
        }
        let rotations = LOW.map(|hz| {
            let w = TAU * hz / f64::from(SAMPLE_RATE_HZ);
            (0..LENGTH)
                .map(|i| C::from_polar(1., -w * i as f64))
                .collect::<Vec<_>>()
        });
        for (idx, model) in models.iter().enumerate() {
            let order = idx as u8 + 3;
            assert_eq!(model.vertices(), profile.directions().len());
            for step in 0..=8 {
                let first = (step / 4).min(1);
                let t = step as f32 * 0.25 - first as f32;
                let mut mix = [0.; 3];
                mix[first] = 1. - t;
                mix[first + 1] = t;
                let radius = RADII[first] * (1. - t) + RADII[first + 1] * t;
                let mut worst = [0_f64; 3];
                for &(az, el) in &directions {
                    let vertices = profile.weights(az, el);
                    let target = profile.kernel(az, el, radius);
                    let steering = model.interpolate(vertices, az, el, mix);
                    let y = encode(az, el, order);
                    let mut decoded = [[0.; 2]; LENGTH];
                    for (b, g) in banks.iter().zip(mix) {
                        if g != 0. {
                            for (h, w) in b[idx].iter().zip(y) {
                                add_ir(&mut decoded, h, w * g);
                            }
                        }
                    }
                    for (h, w) in model.filters.iter().zip(steering) {
                        add_ir(&mut decoded, h, w);
                    }
                    let mut common = 0.;
                    let mut phase = [[0.; 2]; LOW.len()];
                    for (ear, sign) in [(0, -0.5), (1, 0.5)] {
                        let ir = decoded.map(|x| x[ear]);
                        let dtf = target.ears[ear].map(f64::from);
                        let delay = REFERENCE_DELAY as f64 + sign * f64::from(target.itd);
                        common += 0.5 * (origin(&ir) - origin(&dtf) - delay);
                        for (k, &hz) in LOW.iter().enumerate() {
                            let omega = TAU * hz / f64::from(SAMPLE_RATE_HZ);
                            let actual = response_at(&ir, &rotations[k]);
                            let expected = response_at(&dtf, &rotations[k])
                                * C::from_polar(1., -omega * delay);
                            assert!(actual.norm() > 1e-6 && expected.norm() > 1e-6);
                            phase[k][ear] = (actual * expected.conj()).arg() / omega;
                        }
                    }
                    assert!(
                        common.abs() < 0.05,
                        "DC {order}OA {radius} m at {az}, {el}: {common}"
                    );
                    worst[0] = worst[0].max(common.abs());
                    for ([left, right], hz) in phase.into_iter().zip(LOW) {
                        let itd_us = (left - right).abs() * 1e6 / f64::from(SAMPLE_RATE_HZ);
                        let mean = 0.5 * (left + right).abs();
                        assert!(
                            itd_us < 20. && mean < 0.05,
                            "{order}OA {radius} m, {az}, {el} at {hz} Hz: {itd_us} us, common {mean}"
                        );
                        worst[1] = worst[1].max(itd_us);
                        worst[2] = worst[2].max(mean);
                    }
                }
                eprintln!(
                    "MagLS-PC {order}OA {radius} m {} directions: DC {:.6}, ITD {:.4} us, LF common {:.6} samples",
                    directions.len(),
                    worst[0],
                    worst[1],
                    worst[2]
                );
            }
            let vertices = profile.weights(1.2, -0.32);
            let gains = [[0.4, 0.35, 0.25], [0., 0.75, 0.25]];
            let pair = model.interpolate_pair(vertices, 1.2, -0.32, gains);
            assert_eq!(
                pair,
                gains.map(|mix| model.interpolate(vertices, 1.2, -0.32, mix))
            );
        }
    }

    #[test]
    fn h7_aligned_magls_banks_preserve_lf_timing_between_anchors() {
        let h7 = Profile::from_bytes(include_bytes!("../data/sadie-h7.sofa").to_vec()).unwrap();
        check_grid(&h7);
    }

    #[test]
    #[ignore = "local HUTUBS pp2 via MERULA_TEST_HUTUBS_SOFA"]
    fn pp2_aligned_magls_banks_preserve_lf_timing_between_anchors() {
        let pp2 = Profile::load(&std::env::var("MERULA_TEST_HUTUBS_SOFA").unwrap()).unwrap();
        check_grid(&pp2);
    }
}
