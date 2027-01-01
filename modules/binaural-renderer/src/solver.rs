//! Control-thread design of causal 3OA and 4OA binaural FIRs.
//!
//! Coordinates are SOFA front/left/up. The IRs include the common delay
//! **except** the part already in the bilateral encoder. BiMagLS solves for
//! the ear-aligned field, so its covariance constraint is also in that frame.
//! The physical field includes the two different encoder phase factors.

use crate::{
    BinauralError, HrtfProvider, SAMPLE_RATE_HZ,
    direct_path::REFERENCE_DELAY,
    hoa_bus::{BILATERAL_BASE, OrderPair, PREPARED_RADIUS, encode, prealignment},
    hrtf::{Kernel, TAPS},
};
use realfft::{RealFftPlanner, num_complex::Complex64 as C};
use std::{
    f64::consts::{PI, TAU},
    sync::OnceLock,
};

const FS: f64 = SAMPLE_RATE_HZ as f64;
const SPEED: f64 = 343.;
const LENGTH: usize = 256;
// Zero-padding separates the acausal part from the causal tail. The shortest
// LS band (3OA, 110 mm) still contains >5 phase differences before blending.
const FFT: usize = 2 * LENGTH;
const BINS: usize = FFT / 2 + 1;
const BANDWIDTH_OCT: f64 = 0.65;
const STEPS: usize = 5;
const RIDGE: f64 = 1e-6;
type Pair = [C; 2];
type Matrix = [Pair; 2];
const ZERO: Pair = [C::new(0., 0.); 2];

fn invalid(message: &str) -> BinauralError {
    BinauralError::InvalidConfig(message.into())
}

fn crossover(order: u8, radius: f64, bilateral: bool) -> f64 {
    let alias = f64::from(order) * SPEED / (TAU * radius);
    alias.clamp(if bilateral { 3000. } else { 1000. }, FS / 2.)
}

fn blend(hz: f64, crossover: f64) -> f64 {
    (0.5 + (hz / crossover).log2() / BANDWIDTH_OCT).clamp(0., 1.)
}

struct Node {
    az: f32,
    el: f32,
    weight: f64,
    y: [f64; 25],
}

// Tensor quadrature with the polar axis along the ears, to resolve the
// rapidly varying interaural phase. Each ring integrates all azimuthal
// harmonics through degree 2N exactly. Mirrored rings use the same rotation.
// `encode(az, el, order)` for orders 0..=3 is an exact prefix of order 4,
// so one cached grid serves every `Projection` view.
static QUADRATURE: OnceLock<Box<[Node]>> = OnceLock::new();

fn build_quadrature() -> Box<[Node]> {
    const RINGS: usize = 64;
    const SPOKES: usize = 16;
    let mut nodes = Vec::with_capacity(RINGS * SPOKES);
    let n = RINGS as f64;
    for ring in 0..RINGS / 2 {
        // Gauss-Legendre abscissa and weight from the polynomial recurrence.
        let mut side = (PI * (ring as f64 + 0.75) / (n + 0.5)).cos();
        let mut slope = 0.;
        for _ in 0..10 {
            let (mut prev, mut p) = (0., 1.);
            for i in 1..=RINGS {
                let k = i as f64;
                (prev, p) = (p, ((2. * k - 1.) * side * p - (k - 1.) * prev) / k);
            }
            slope = n * (prev - side * p) / (1. - side * side);
            side -= p / slope;
            if (p / slope).abs() < 1e-15 {
                break;
            }
        }
        let radius = (1. - side * side).sqrt();
        // Normalized solid angle, i.e. dOmega / (4*pi).
        let weight = 1. / ((1. - side * side) * slope * slope * SPOKES as f64);
        for spoke in 0..SPOKES {
            // Stagger the rings to avoid following the same meridians on
            // every SOFA. This does not change the quadrature's exactness.
            let phi = TAU * spoke as f64 / SPOKES as f64 + ring as f64 * PI * (3. - 5_f64.sqrt());
            let (s, c) = phi.sin_cos();
            let el = (radius * s).asin() as f32;
            let az = side.atan2(radius * c) as f32;
            for az in [az, -az] {
                nodes.push(Node {
                    az,
                    el,
                    weight,
                    y: encode(az, el, 4).map(f64::from),
                });
            }
        }
    }
    nodes.into_boxed_slice()
}

fn quadrature() -> &'static [Node] {
    QUADRATURE.get_or_init(build_quadrature)
}

struct Projection {
    nodes: &'static [Node],
    inverse: Vec<f64>,
}

impl Projection {
    fn new(order: u8) -> Result<Self, BinauralError> {
        // With normalized full-sphere weights and ACN/SN3D, Y'WY has
        // diagonal 1/(2n+1) and no cross terms. There is no irregular SOFA
        // inversion here: the *same* interpolator as Path A samples this grid.
        let mut inverse = Vec::with_capacity((usize::from(order) + 1).pow(2));
        for n in 0..=usize::from(order) {
            let count = 2 * n + 1;
            let diagonal = 1. / count as f64 + RIDGE * (1 + n * (n + 1)) as f64;
            inverse.extend(std::iter::repeat_n(1. / diagonal, count));
        }
        let condition = inverse.iter().copied().fold(0., f64::max)
            / inverse.iter().copied().fold(f64::INFINITY, f64::min);
        if !condition.is_finite() || condition >= 100. {
            return Err(invalid("ill-conditioned binaural SH projection"));
        }
        Ok(Self {
            nodes: quadrature(),
            inverse,
        })
    }

    fn fit(&self, targets: &[Pair], coefficients: &mut [Pair]) {
        coefficients.fill(ZERO);
        for (node, &[l, r]) in self.nodes.iter().zip(targets) {
            let l = l * node.weight;
            let r = r * node.weight;
            for (d, &y) in coefficients.iter_mut().zip(&node.y) {
                d[0] += l * y;
                d[1] += r * y;
            }
        }
        for (d, &scale) in coefficients.iter_mut().zip(&self.inverse) {
            d[0] *= scale;
            d[1] *= scale;
        }
    }

    fn reconstruct(&self, coefficients: &[Pair], response: &mut [Pair]) {
        for (node, output) in self.nodes.iter().zip(response) {
            let mut h = ZERO;
            for (&[l, r], &y) in coefficients.iter().zip(&node.y) {
                h[0] += l * y;
                h[1] += r * y;
            }
            *output = h;
        }
    }

    fn covariance(&self, response: &[Pair]) -> Hermitian {
        let mut result = Hermitian::default();
        for (node, &[l, r]) in self.nodes.iter().zip(response) {
            result.left += node.weight * l.norm_sqr();
            result.right += node.weight * r.norm_sqr();
            result.cross += l * r.conj() * node.weight;
        }
        result
    }

    fn constrain(&self, target: &[Pair], coefficients: &mut [Pair], response: &mut [Pair]) {
        self.reconstruct(coefficients, response);
        let colour = self.covariance(target).root(false);
        let whiten = self.covariance(response).root(true);
        let correct = |h| apply(colour, apply(whiten, h));
        for h in coefficients.iter_mut().chain(response) {
            *h = correct(*h);
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Hermitian {
    left: f64,
    right: f64,
    cross: C,
}

impl Hermitian {
    fn root(self, inverse: bool) -> Matrix {
        // A = mean*I + D; D^2 = radius^2*I. Thus the two orthogonal
        // eigenprojectors are (I +/- D/radius)/2, even for complex LR.
        let mean = 0.5 * (self.left + self.right);
        let difference = 0.5 * (self.left - self.right);
        let radius = (difference * difference + self.cross.norm_sqr()).sqrt();
        let floor = 1e-6 * (mean + radius) + 1e-12;
        let spectral = |x: f64| {
            let value = x.max(floor).sqrt();
            if inverse { 1. / value } else { value }
        };
        let high = spectral(mean + radius);
        let low = spectral(mean - radius);
        let mid = 0.5 * (high + low);
        let scale = if radius > 0. {
            0.5 * (high - low) / radius
        } else {
            0.
        };
        [
            [C::new(mid + difference * scale, 0.), self.cross * scale],
            [
                self.cross.conj() * scale,
                C::new(mid - difference * scale, 0.),
            ],
        ]
    }
}

fn apply(m: Matrix, [l, r]: Pair) -> Pair {
    m.map(|row| row[0] * l + row[1] * r)
}

fn lookup(
    node: &Node,
    radius: f32,
    profile: Option<&dyn HrtfProvider>,
) -> Result<Kernel, BinauralError> {
    let Some(profile) = profile else {
        return Ok(Kernel::synthetic(node.az, node.el, radius, None));
    };
    let mut result = Kernel::default();
    let [l, r] = &mut result.ears;
    let delay = profile.lookup_dtf_min_phase(node.az, node.el, radius, l, r);
    result.itd = delay * SAMPLE_RATE_HZ as f32;
    if !result.itd.is_finite()
        || result.itd.abs() > (2 * REFERENCE_DELAY) as f32
        || result.ears.iter().flatten().any(|v| !v.is_finite())
    {
        return Err(BinauralError::SofaLoadFailed(
            "invalid DTF or interaural delay".into(),
        ));
    }
    Ok(result)
}

fn lookup_itd(
    node: &Node,
    radius: f32,
    profile: Option<&dyn HrtfProvider>,
) -> Result<f32, BinauralError> {
    let Some(profile) = profile else {
        return Ok(Kernel::synthetic(node.az, node.el, radius, None).itd);
    };
    let itd = profile.lookup_itd_seconds(node.az, node.el, radius) * SAMPLE_RATE_HZ as f32;
    if !itd.is_finite() || itd.abs() > (2 * REFERENCE_DELAY) as f32 {
        return Err(BinauralError::SofaLoadFailed(
            "invalid DTF or interaural delay".into(),
        ));
    }
    Ok(itd)
}

// A fractional delay has no unique real extension at Nyquist. Use the
// nearest integer endpoint to retain the DTF's signed real magnitude there.
fn phase(bin: usize, advance: f64) -> C {
    if bin == 0 {
        C::new(1., 0.)
    } else if bin == BINS - 1 {
        C::new(
            if advance.round() as i64 & 1 == 0 {
                1.
            } else {
                -1.
            },
            0.,
        )
    } else {
        C::from_polar(1., bin as f64 * TAU / FFT as f64 * advance)
    }
}

struct Field {
    bins: Vec<Vec<Pair>>,
    moments: Vec<Pair>,
}

impl Field {
    fn new(nodes: usize) -> Self {
        Self {
            bins: vec![vec![ZERO; nodes]; BINS],
            moments: vec![ZERO; nodes],
        }
    }

    fn sample(
        projection: &Projection,
        radius: f32,
        profile: Option<&dyn HrtfProvider>,
        bilateral: bool,
        planner: &mut RealFftPlanner<f64>,
    ) -> Result<Self, BinauralError> {
        let sampled = SampledField::sample(projection.nodes, radius, profile, planner)?;
        let mut half_itds = Vec::with_capacity(projection.nodes.len());
        sampled.half_itds(projection.nodes, radius, profile, bilateral, &mut half_itds)?;
        let mut field = Self::new(projection.nodes.len());
        sampled.materialize_into(&half_itds, &mut field);
        Ok(field)
    }
}

/// Radius- and order-independent DTF spectra and tap moments sampled once
/// across the 1,024-node quadrature grid.
struct SampledField {
    base_bins: Vec<Vec<Pair>>,
    dc_sums: Vec<[f64; 2]>,
    base_moments: Vec<[f64; 2]>,
    base_itds: Vec<f32>,
    base_radius: f32,
}

impl SampledField {
    fn sample(
        nodes: &[Node],
        base_radius: f32,
        profile: Option<&dyn HrtfProvider>,
        planner: &mut RealFftPlanner<f64>,
    ) -> Result<Self, BinauralError> {
        let fft = planner.plan_fft_forward(FFT);
        let mut time = fft.make_input_vec();
        let mut freq = fft.make_output_vec();
        let mut scratch = fft.make_scratch_vec();
        let mut base_bins = vec![vec![ZERO; nodes.len()]; BINS];
        let mut dc_sums = vec![[0.; 2]; nodes.len()];
        let mut base_moments = vec![[0.; 2]; nodes.len()];
        let mut base_itds = Vec::with_capacity(nodes.len());
        for (i, node) in nodes.iter().enumerate() {
            let kernel = lookup(node, base_radius, profile)?;
            base_itds.push(kernel.itd);
            for ear in 0..2 {
                time.fill(0.);
                let (mut dc, mut moment) = (0., 0.);
                for (t, &v) in kernel.ears[ear].iter().enumerate() {
                    let x = f64::from(v);
                    time[t] = x;
                    dc += x;
                    moment += x * t as f64;
                }
                dc_sums[i][ear] = dc;
                base_moments[i][ear] = moment;
                fft.process_with_scratch(&mut time, &mut freq, &mut scratch)
                    .map_err(|_| invalid("invalid binaural forward FFT"))?;
                for (band, &h) in base_bins.iter_mut().zip(&freq) {
                    band[i][ear] = h;
                }
            }
        }
        Ok(Self {
            base_bins,
            dc_sums,
            base_moments,
            base_itds,
            base_radius,
        })
    }

    fn half_itds(
        &self,
        nodes: &[Node],
        radius: f32,
        profile: Option<&dyn HrtfProvider>,
        bilateral: bool,
        out: &mut Vec<f64>,
    ) -> Result<(), BinauralError> {
        out.clear();
        out.reserve(nodes.len());
        let reuse_base = radius == self.base_radius;
        for (i, node) in nodes.iter().enumerate() {
            let itd = if reuse_base {
                self.base_itds[i]
            } else {
                lookup_itd(node, radius, profile)?
            };
            // Positive left means L arrives first. Remove exactly the
            // propagation restored by the per-ear encoder, in samples.
            let mut half_itd = 0.5 * f64::from(itd);
            if bilateral {
                if profile.is_some() {
                    // The interaural slope includes the intrinsic DTF delay.
                    // Recover it via the provider's endpoint lookups, then
                    // reserve exactly the runtime head-radius adjustment.
                    let low = lookup_itd(node, 0.070, profile)?;
                    let high = lookup_itd(node, 0.110, profile)?;
                    let total = (high - low) * (PREPARED_RADIUS / (0.110 - 0.070));
                    half_itd -= 0.5 * f64::from(prealignment(itd, total));
                } else {
                    half_itd -= f64::from(radius) * FS / SPEED * node.y[1];
                }
            }
            out.push(half_itd);
        }
        Ok(())
    }

    fn materialize_into(&self, half_itds: &[f64], out: &mut Field) {
        for (((out_m, &base_m), &dc), &half_itd) in out
            .moments
            .iter_mut()
            .zip(&self.base_moments)
            .zip(&self.dc_sums)
            .zip(half_itds)
        {
            out_m[0] = C::new(base_m[0] - half_itd * dc[0], 0.);
            out_m[1] = C::new(base_m[1] + half_itd * dc[1], 0.);
        }
        for (k, (dst_band, src_band)) in out.bins.iter_mut().zip(&self.base_bins).enumerate() {
            for ((dst, &src), &half_itd) in dst_band.iter_mut().zip(src_band).zip(half_itds) {
                let p = phase(k, half_itd);
                dst[0] = src[0] * p;
                dst[1] = src[1] * p.conj();
            }
        }
    }
}

// Estimate the phase slope of each *direction*, after the low-band fit
// and covariance correction. A scalar from the omni component would
// continue lateral arrivals with the same slope as a frontal source.
fn phase_steps(projection: &Projection, low: &[Vec<Pair>]) -> Vec<Pair> {
    let mut product = vec![ZERO; projection.nodes.len()];
    let mut last = vec![ZERO; projection.nodes.len()];
    let mut next = last.clone();
    for band in &low[low.len() - STEPS - 1..] {
        projection.reconstruct(band, &mut next);
        for ((row, current), previous) in product.iter_mut().zip(&next).zip(&last) {
            for e in 0..2 {
                // The complex product weights a phase difference by the
                // amplitudes on both sides, without unwrapping near a null.
                row[e] += current[e] * previous[e].conj();
            }
        }
        std::mem::swap(&mut last, &mut next);
    }
    for value in product.iter_mut().flatten() {
        let magnitude = value.norm();
        *value = if magnitude > 1e-15 {
            *value / magnitude
        } else {
            C::new(1., 0.)
        };
    }
    product
}

// Angular regularization in the N3D metric. A complex SH fit may cross
// the origin between adjacent directions, introducing sharp unmeasured
// notches during motion. Prefer a small positive pressure component along
// an axis near the order-zero phase. This is a soft constraint: the final
// covariance projection and causal taper can still change weak responses.
fn pressure_axis(response: &[Pair], ear: usize, omni: C, level: f64) -> C {
    if omni.norm_sqr() <= 1e-20 || level <= 1e-10 {
        return C::default();
    }
    // Soft selection avoids jumping between equally good orientations.
    let mut candidates = [(C::default(), 0.); 17];
    let mut best = f64::NEG_INFINITY;
    for (index, item) in candidates.iter_mut().enumerate() {
        let angle = (index as f64 - 8.) * 0.1;
        let axis = omni * C::from_polar(1. / omni.norm(), angle);
        let support = response
            .iter()
            .map(|h| (axis.conj() * h[ear]).re)
            .fold(f64::INFINITY, f64::min);
        let score = support / level - 0.025 * angle * angle;
        *item = (axis, score);
        best = best.max(score);
    }
    let v = candidates
        .iter()
        .map(|(axis, score)| *axis * (60. * (*score - best)).exp())
        .sum::<C>();
    v / v.norm().max(1e-12)
}

// Sum (2l+1) P_l(x) through the fitted order, including the
// second-order holdout control. At the anchor this equals (N+1)^2.
fn pressure_kernel(order: usize, x: f64) -> f64 {
    debug_assert!((2..=4).contains(&order));
    let x2 = x * x;
    let mut sum = 1. + 3. * x + 2.5 * (3. * x2 - 1.);
    if order >= 3 {
        sum += 3.5 * x * (5. * x2 - 3.);
    }
    if order == 4 {
        sum += 1.125 * (35. * x2 * x2 - 30. * x2 + 3.);
    }
    sum
}

fn regularize_field(
    projection: &Projection,
    measured: &[Pair],
    coefficients: &mut [Pair],
    response: &mut [Pair],
    work: &mut [f64],
    amount: f64,
) {
    let cov = projection.covariance(measured);
    let gains = [cov.left.sqrt(), cov.right.sqrt()];
    let axes = [0, 1].map(|ear| pressure_axis(response, ear, coefficients[0][ear], gains[ear]));
    const MINIMUM_FRACTION: f64 = 0.06;
    let order = coefficients.len().isqrt() - 1;
    let channels = coefficients.len() as f64;
    for _ in 0..4 {
        let mut changed = false;
        for ear in 0..2 {
            if axes[ear].norm_sqr() < 0.5 {
                continue;
            }
            for (value, pair) in work.iter_mut().zip(&*response) {
                *value = (pair[ear] * axes[ear].conj()).re;
            }
            for _ in 0..5 {
                let mut minimum = MINIMUM_FRACTION * gains[ear];
                let mut index = None;
                for (i, &v) in work.iter().enumerate() {
                    if v < minimum {
                        minimum = v;
                        index = Some(i);
                    }
                }
                let Some(i) = index else { break };
                changed = true;
                let anchor = &projection.nodes[i].y;
                let delta = (MINIMUM_FRACTION * gains[ear] - minimum) / channels;
                for (acn, d) in coefficients.iter_mut().enumerate() {
                    d[ear] +=
                        axes[ear] * (amount * delta * (2 * acn.isqrt() + 1) as f64 * anchor[acn]);
                }
                // SH addition theorem: evaluate the pressure update on
                // the grid using only the direction dot product.
                for (row, value) in projection.nodes.iter().zip(&mut *work) {
                    let x = row.y[1] * anchor[1] + row.y[2] * anchor[2] + row.y[3] * anchor[3];
                    *value += delta * pressure_kernel(order, x);
                }
            }
        }
        if !changed {
            break;
        }
        projection.constrain(measured, coefficients, response);
    }
}

// Low-order projection averages strongly shadowed directions with their
// neighbours. Estimate one correction per ear and direction over the upper
// octave as a whole. A single bounded update avoids chasing pinna notches.
// The projection and covariance restoration run only at filter design time.
fn match_upper_octave(
    projection: &Projection,
    field: &Field,
    bands: &mut [Vec<Pair>],
    response: &mut [Pair],
    residual: &mut [Pair],
) {
    let mut fitted = vec![[0.; 2]; projection.nodes.len()];
    let mut measured = fitted.clone();
    for (k, band) in bands.iter().enumerate() {
        let hz = k as f64 * FS / FFT as f64;
        if !(8000.0..=16000.).contains(&hz) {
            continue;
        }
        projection.reconstruct(band, response);
        // The equal-log-frequency power weight df/f is 1/k on this grid.
        for (i, h) in response.iter().enumerate() {
            for (ear, v) in h.iter().enumerate() {
                fitted[i][ear] += v.norm_sqr() / k as f64;
                measured[i][ear] += field.bins[k][i][ear].norm_sqr() / k as f64;
            }
        }
    }
    for (actual, goal) in fitted.iter_mut().flatten().zip(measured.iter().flatten()) {
        // The field has already been diffuse-field equalized. Regularize
        // the power ratio before converting to a pressure correction.
        let ratio = ((goal + 0.001) / (*actual + 0.001)).sqrt();
        *actual = ratio.clamp(0.08, 1.5) - 1.;
    }
    let mut delta = vec![ZERO; projection.inverse.len()];
    for (k, band) in bands.iter_mut().enumerate() {
        let hz = k as f64 * FS / FFT as f64;
        let u = ((hz - 4000.) / 4000.)
            .min((21000. - hz) / 5000.)
            .clamp(0., 1.);
        if u == 0. {
            continue;
        }
        // A stronger update reduced mean spectral error but brought a
        // projected null into the handoff band and worsened tail ILD.
        let strength = 0.45 * u * u * (3. - 2. * u);
        projection.reconstruct(band, response);
        for ((out, h), gain) in residual.iter_mut().zip(&*response).zip(&fitted) {
            *out = [h[0] * gain[0], h[1] * gain[1]];
        }
        projection.fit(residual, &mut delta);
        for (pair, change) in band.iter_mut().zip(&delta) {
            pair[0] += change[0] * strength;
            pair[1] += change[1] * strength;
        }
        projection.constrain(&field.bins[k], band, response);
    }
}

fn guide(predicted: C, measured: C) -> C {
    let length = predicted.norm();
    let reference = measured.norm();
    let relative = predicted * measured.conj();
    // Keep the post-projection phase inside a soft thirty-degree sector.
    // This is deliberately looser than a hard phase clamp so magnitude and
    // interaural cues remain continuous at the handoff.
    let (s, c) = (PI / 6.).sin_cos();
    if relative.re >= c * length * reference || reference < 1e-15 {
        predicted
    } else {
        measured * C::new(c, s.copysign(relative.im)) * (length / reference)
    }
}

fn solve(
    projection: &Projection,
    field: &mut Field,
    crossover_hz: f64,
    guided: bool,
    delay: usize,
    planner: &mut RealFftPlanner<f64>,
) -> Result<Vec<Vec<[f32; 2]>>, BinauralError> {
    let mut bands = vec![vec![ZERO; projection.inverse.len()]; BINS];
    let mut moment = vec![ZERO; projection.inverse.len()];
    projection.fit(&field.moments, &mut moment);
    projection.fit(&field.bins[0], &mut bands[0]);
    let [l, r] = bands[0][0];
    let energy = l.norm_sqr() + r.norm_sqr();
    // Common group delay of the zero-order response at DC. Never center
    // the ears independently: doing so would discard interaural phase.
    let center = if energy > 1e-12 {
        ((l.re * moment[0][0].re + r.re * moment[0][1].re) / energy)
            .clamp(-(TAPS as f64), TAPS as f64)
    } else {
        0.
    };
    let mut response = vec![ZERO; projection.nodes.len()];
    let mut target = vec![ZERO; projection.nodes.len()];
    let mut step = None;
    for (k, measured) in field.bins.iter_mut().enumerate() {
        let alpha = blend(k as f64 * FS / FFT as f64, crossover_hz);
        let reference = phase(k, center);
        for h in &mut *measured {
            h[0] *= reference;
            h[1] *= reference;
        }
        if alpha == 0. {
            projection.fit(measured, &mut bands[k]);
        } else {
            let slopes = step.get_or_insert_with(|| phase_steps(projection, &bands[..k]));
            // Continue each ear's own local group delay through crossover.
            // Above the spatial aliasing limit that slope is poorly resolved.
            // An integrable roll-off bounds accumulated phase error without
            // sharing one direction's arrival time across the sphere.
            let slope_weight = (crossover_hz / (k as f64 * FS / FFT as f64))
                .min(1.)
                .powi(3);
            for (((goal, raw), previous), increment) in target
                .iter_mut()
                .zip(&*measured)
                .zip(&response)
                .zip(slopes.iter())
            {
                for ear in 0..2 {
                    let predicted =
                        previous[ear] * C::from_polar(1., increment[ear].arg() * slope_weight);
                    let h = raw[ear];
                    let magnitude = predicted.norm();
                    goal[ear] = if magnitude > 1e-15 {
                        h * (1. - alpha) + predicted * (alpha * h.norm() / magnitude)
                    } else {
                        h
                    };
                    // In the measured ear-aligned frame the direct DTF
                    // remains a usable phase reference above crossover.
                    // Keep the MagLS-PC predictor inside a +/-30 degree
                    // sector of it to limit destructive A/B interference.
                    // This constrains the target, not the truncated SH fit.
                    if guided && k as f64 * FS / FFT as f64 >= crossover_hz {
                        goal[ear] = guide(goal[ear], h);
                    }
                    if k == BINS - 1 {
                        goal[ear].im = 0.;
                    }
                }
            }
            projection.fit(&target, &mut bands[k]);
        }
        // Match the unmodified target, not the phase-extrapolated one.
        // Use the corrected reconstruction to continue the next bin.
        projection.constrain(measured, &mut bands[k], &mut response);
    }

    {
        // A mild spherical heat-kernel taper controls high-degree ringing
        // around pinna notches. Apply it after continuation so it cannot
        // progressively attenuate the next bin's predictor. Restore both
        // ear powers and their complex cross spectrum on the tapered fit.
        // Ear-aligned fields tolerate more smoothing. The single input
        // bus still represents interaural delay in its high-degree terms.
        let (start, taper) = if guided {
            (2000., 0.5)
        } else {
            (crossover_hz, 0.15)
        };
        let order = projection.inverse.len().isqrt() - 1;
        let mut work = vec![0.; response.len()];
        let angular_bandwidth = (order * (order + 1)) as f64;
        for (k, band) in bands.iter_mut().enumerate() {
            let amount = ((k as f64 * FS / FFT as f64 - start) / 1500.).clamp(0., 1.);
            if amount == 0. {
                continue;
            }
            for (acn, pair) in band.iter_mut().enumerate() {
                let n = acn.isqrt();
                let scale = (-taper * amount * (n * (n + 1)) as f64 / angular_bandwidth).exp();
                pair[0] *= scale;
                pair[1] *= scale;
            }
            projection.constrain(&field.bins[k], band, &mut response);
            if !guided {
                continue;
            }
            let strength = ((k as f64 * FS / FFT as f64 - 2200.) / 1200.).clamp(0., 1.)
                * ((22000. - k as f64 * FS / FFT as f64) / 3000.).clamp(0., 1.);
            if strength > 0. {
                regularize_field(
                    projection,
                    &field.bins[k],
                    band,
                    &mut response,
                    &mut work,
                    strength,
                );
            }
        }
    }
    if guided {
        match_upper_octave(projection, field, &mut bands, &mut response, &mut target);
    }
    let inverse = planner.plan_fft_inverse(FFT);
    let mut spectrum = inverse.make_input_vec();
    let mut time = inverse.make_output_vec();
    let mut scratch = inverse.make_scratch_vec();
    let restore: Vec<_> = (0..BINS)
        .map(|k| phase(k, -(delay as f64 + center)) / FFT as f64)
        .collect();
    let mut filters = vec![vec![[0_f32; 2]; LENGTH]; moment.len()];
    for (channel, fir) in filters.iter_mut().enumerate() {
        for ear in 0..2 {
            for (k, bin) in spectrum.iter_mut().enumerate() {
                *bin = bands[k][channel][ear] * restore[k];
            }
            // Preserve the sign of the two self-conjugate bins.
            spectrum[0].im = 0.;
            spectrum[BINS - 1].im = 0.;
            inverse
                .process_with_scratch(&mut spectrum, &mut time, &mut scratch)
                .map_err(|_| invalid("invalid binaural inverse FFT"))?;
            let impulse = &mut time[..LENGTH];
            taper(
                impulse,
                delay,
                bands[0][channel][ear].re,
                moment[channel][ear].re,
            );
            for (frame, &value) in fir.iter_mut().zip(&*impulse) {
                frame[ear] = value as f32;
                if !frame[ear].is_finite() {
                    return Err(invalid("non-finite binaural decoder coefficient"));
                }
            }
        }
    }
    Ok(filters)
}

fn taper(impulse: &mut [f64], delay: usize, dc: f64, moment: f64) {
    // Half Hann on both cut edges. Constraint repair uses a smooth even
    // basis for signed DC, and an odd one for first moment about the
    // reference. Neither basis changes the other constraint. Do not divide
    // by the channel DC: odd SH channels can legitimately have zero DC.
    for (i, x) in impulse[..4].iter_mut().enumerate() {
        *x *= 0.5 - 0.5 * (TAU * i as f64 / 7.).cos();
    }
    for (i, x) in impulse.iter_mut().rev().take(32).enumerate() {
        *x *= 0.5 - 0.5 * (TAU * i as f64 / 63.).cos();
    }
    let weight = |x: f64| (1. - (x / delay as f64).powi(2)).max(0.).powi(3);
    let (mut mass, mut second) = (0., 0.);
    let (mut mass_error, mut moment_error) = (dc, moment);
    for (i, &value) in impulse.iter().enumerate() {
        let x = i as f64 - delay as f64;
        mass_error -= value;
        moment_error -= x * value;
        mass += weight(x);
        second += weight(x) * x * x;
    }
    for (i, value) in impulse.iter_mut().enumerate().take(2 * delay) {
        let x = i as f64 - delay as f64;
        *value += weight(x) * (mass_error / mass + x * moment_error / second);
    }
}

fn validate_profile(profile: Option<&dyn HrtfProvider>) -> Result<(), BinauralError> {
    if let Some(profile) = profile
        && (profile.sample_rate() != SAMPLE_RATE_HZ
            || !(1..=TAPS).contains(&profile.min_phase_taps()))
    {
        return Err(invalid("incompatible binaural profile rate or tap count"));
    }
    Ok(())
}

fn enforce_mirror_symmetry(filters: &mut [Vec<[f32; 2]>]) {
    // The synthetic reference is exactly mirror-symmetric. Remove
    // roundoff using both ears to allow exact-parity FIR dispatch.
    // Never impose that symmetry on an individual SOFA.
    for (acn, fir) in filters.iter_mut().enumerate() {
        let n = acn.isqrt();
        let parity = if acn < n * (n + 1) { -1. } else { 1. };
        for [l, r] in fir {
            *l = 0.5 * (*l + parity * *r);
            *r = parity * *l;
        }
    }
}

/// Control thread only. The result is [ACN][tap][ear], for SN3D input.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn prepare(
    order: u8,
    radius: f32,
    profile: Option<&dyn HrtfProvider>,
    bilateral: bool,
) -> Result<Vec<Vec<[f32; 2]>>, BinauralError> {
    if !matches!(order, 3 | 4) || !(0.070..=0.110).contains(&radius) {
        return Err(invalid("invalid binaural decoder order or head radius"));
    }
    validate_profile(profile)?;
    let projection = Projection::new(order)?;
    let mut planner = RealFftPlanner::new();
    let mut field = Field::sample(&projection, radius, profile, bilateral, &mut planner)?;
    let delay = REFERENCE_DELAY - if bilateral { BILATERAL_BASE } else { 0 };
    let mut filters = solve(
        &projection,
        &mut field,
        crossover(order, f64::from(radius), bilateral),
        bilateral && profile.is_some(),
        delay,
        &mut planner,
    )?;
    if profile.is_none() {
        enforce_mirror_symmetry(&mut filters);
    }
    Ok(filters)
}

/// Control thread only. Synthesize 3OA and 4OA banks for every requested head
/// radius while sharing the quadrature grid, DTF tap sampling, and forward
/// 512-point FFTs across all orders and radii.
pub(crate) fn prepare_banks(
    radii: &[f32],
    profile: Option<&dyn HrtfProvider>,
    bilateral: bool,
) -> Result<Vec<OrderPair>, BinauralError> {
    for &radius in radii {
        if !(0.070..=0.110).contains(&radius) {
            return Err(invalid("invalid binaural decoder order or head radius"));
        }
    }
    validate_profile(profile)?;
    let Some(&base_radius) = radii.first() else {
        return Ok(Vec::new());
    };
    let projections = [Projection::new(3)?, Projection::new(4)?];
    let nodes = projections[0].nodes;
    let mut planner = RealFftPlanner::new();
    let sampled = SampledField::sample(nodes, base_radius, profile, &mut planner)?;
    let delay = REFERENCE_DELAY - if bilateral { BILATERAL_BASE } else { 0 };
    let guided = bilateral && profile.is_some();
    let mut half_itds = Vec::with_capacity(nodes.len());
    let mut field = Field::new(nodes.len());
    let mut banks = Vec::with_capacity(radii.len());
    for &radius in radii {
        sampled.half_itds(nodes, radius, profile, bilateral, &mut half_itds)?;
        let mut solve_order = |order: u8, projection: &Projection| -> Result<_, BinauralError> {
            sampled.materialize_into(&half_itds, &mut field);
            let mut filters = solve(
                projection,
                &mut field,
                crossover(order, f64::from(radius), bilateral),
                guided,
                delay,
                &mut planner,
            )?;
            if profile.is_none() {
                enforce_mirror_symmetry(&mut filters);
            }
            Ok(filters)
        };
        banks.push([
            solve_order(3, &projections[0])?,
            solve_order(4, &projections[1])?,
        ]);
    }
    Ok(banks)
}

/// Resolve the common phase ambiguity of independent MagLS-PC fits before
/// interpolating radii. A unit scalar shared by both ears preserves each
/// bin's ILD, IPD and covariance. Its phase maximizes spherical correlation
/// with the nominal bank in the fully aligned band before causal tapering.
pub(crate) fn align_radii(banks: &mut [OrderPair]) -> Result<(), BinauralError> {
    let [small, nominal, large] = banks else {
        return Err(invalid("expected three MagLS-PC head radii"));
    };
    let mut planner = RealFftPlanner::new();
    let forward = planner.plan_fft_forward(FFT);

    let inverse = planner.plan_fft_inverse(FFT);
    let mut time = forward.make_input_vec();
    let mut spectrum = forward.make_output_vec();
    let mut scratch = vec![C::default(); forward.get_scratch_len().max(inverse.get_scratch_len())];
    for ((lower, upper), reference) in small.iter_mut().zip(large).zip(nominal) {
        let mut transform = |bank: &[Vec<[f32; 2]>]| -> Result<Vec<Vec<Pair>>, BinauralError> {
            let mut channels = vec![vec![ZERO; BINS]; bank.len()];
            for (filter, bins) in bank.iter().zip(&mut channels) {
                for ear in 0..2 {
                    time.fill(0.);
                    for (x, sample) in time.iter_mut().zip(filter) {
                        *x = f64::from(sample[ear]);
                    }
                    forward
                        .process_with_scratch(&mut time, &mut spectrum, &mut scratch)
                        .map_err(|_| invalid("radius alignment forward FFT"))?;
                    for (pair, &value) in bins.iter_mut().zip(&spectrum) {
                        pair[ear] = value;
                    }
                }
            }
            Ok(channels)
        };
        let reference = transform(reference)?;
        let endpoints = [transform(lower)?, transform(upper)?];
        for (bank, channels) in [lower, upper].into_iter().zip(endpoints) {
            let mut phases = vec![C::default(); BINS];
            for (acn, (base, other)) in reference.iter().zip(&channels).enumerate() {
                // Parseval for ACN/SN3D with weights normalized to unit area.
                let weight = 1. / (2 * acn.isqrt() + 1) as f64;
                for ((product, a), b) in phases.iter_mut().zip(base).zip(other) {
                    *product += (a[0] * b[0].conj() + a[1] * b[1].conj()) * weight;
                }
            }
            for (k, phase) in phases.iter_mut().enumerate() {
                // Preserve the low-frequency complex LS band and the real
                // endpoints. Ease in through the phase continuation region.
                let hz = k as f64 * FS / FFT as f64;
                let t = ((hz - 1250.) / 650.)
                    .min((23000. - hz) / 5000.)
                    .clamp(0., 1.);
                let fraction = t * t * (3. - 2. * t);
                *phase = C::from_polar(1. / FFT as f64, phase.arg() * fraction);
            }
            for (filter, bins) in bank.iter_mut().zip(channels) {
                for ear in 0..2 {
                    let (mut dc, mut moment) = (0., 0.);
                    for (t, sample) in filter.iter().enumerate() {
                        dc += f64::from(sample[ear]);
                        moment += (t as f64 - REFERENCE_DELAY as f64) * f64::from(sample[ear]);
                    }
                    for ((out, pair), &factor) in spectrum.iter_mut().zip(&bins).zip(&phases) {
                        *out = pair[ear] * factor;
                    }
                    inverse
                        .process_with_scratch(&mut spectrum, &mut time, &mut scratch)
                        .map_err(|_| invalid("radius alignment inverse FFT"))?;
                    taper(&mut time[..LENGTH], REFERENCE_DELAY, dc, moment);
                    for (frame, &x) in filter.iter_mut().zip(&time) {
                        frame[ear] = x as f32;
                        if !frame[ear].is_finite() {
                            return Err(invalid("non-finite aligned binaural filter"));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod holdout;

#[cfg(test)]
mod tests {
    use super::*;

    const RADIUS: f32 = 0.0875;
    const LOW: [f64; 10] = [31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500.];

    #[test]
    fn spherical_normal_equations_and_transition_are_order_aware() {
        for order in [3, 4] {
            let p = Projection::new(order).unwrap();
            let mut diagonals = vec![];
            for (i, &scale) in p.inverse.iter().enumerate() {
                for j in 0..p.inverse.len() {
                    let v = p
                        .nodes
                        .iter()
                        .map(|row| row.weight * row.y[i] * row.y[j])
                        .sum::<f64>();
                    if i == j {
                        diagonals.push(v);
                        let regularization = 1. / scale - v;
                        let n = i.isqrt();
                        assert!((regularization - RIDGE * (1 + n * (n + 1)) as f64).abs() < 1e-7);
                    } else {
                        assert!(v.abs() < 1e-7);
                    }
                }
            }
            let condition = diagonals[0] / diagonals.last().unwrap();
            assert!((condition - f64::from(2 * order + 1)).abs() < 1e-5);
            for radius in [0.070, 0.0875, 0.110] {
                let fc = crossover(order, radius, false);
                assert!((fc * TAU * radius / 343. - f64::from(order)).abs() < 1e-12);
                assert!((blend(fc, fc) - 0.5).abs() < 1e-12);
                // At half of the specified octave width either side of fc,
                // the transition must be complete (not width squared).
                for (fraction, expected) in [(-0.5, 0.), (-0.25, 0.25), (0.25, 0.75), (0.5, 1.)] {
                    assert!(
                        (blend(fc * 2_f64.powf(fraction * BANDWIDTH_OCT), fc) - expected).abs()
                            < 1e-12
                    );
                }
                assert!(crossover(order, radius, true) >= 3000.);
            }
        }
        assert!(prepare(5, RADIUS, None, true).is_err());
        assert!(prepare(3, f32::NAN, None, false).is_err());
    }

    #[test]
    fn pressure_update_matches_the_fitted_acns_at_each_order() {
        for order in [2, 3, 4] {
            let p = Projection::new(order).unwrap();
            let n = p.inverse.len() as f64;
            let order = usize::from(order);
            assert_eq!(pressure_kernel(order, 1.), n);
            for anchor in p.nodes.iter().step_by(131) {
                for row in p.nodes {
                    let x = (1..=3).map(|i| row.y[i] * anchor.y[i]).sum::<f64>();
                    let explicit = (0..p.inverse.len())
                        .map(|i| (2 * i.isqrt() + 1) as f64 * row.y[i] * anchor.y[i])
                        .sum::<f64>();
                    assert!((pressure_kernel(order, x) - explicit).abs() / n < 1e-6);
                }
            }
        }
    }

    #[test]
    fn octave_match_preserves_band_edges_and_covariance_without_erasing_ild() {
        let p = Projection::new(3).unwrap();
        let mut base = vec![ZERO; p.inverse.len()];
        base[0] = [C::from(0.7); 2];
        base[1] = [C::from(0.3), C::from(-0.3)];
        let mut reference = base.clone();
        // A pronounced directional shadow in one ear and a different
        // vertical response in the other. Include a nonzero cross phase.
        reference[2] = [C::new(-0.23, 0.03), C::new(0.17, -0.04)];
        let mut target = vec![ZERO; p.nodes.len()];
        p.reconstruct(&reference, &mut target);
        let mut field = Field {
            bins: vec![target.clone(); BINS],
            moments: vec![ZERO; p.nodes.len()],
        };
        // Leave one bin without a shadow. Shared octave gains should
        // vary smoothly through it while restoring its own covariance.
        p.reconstruct(&base, &mut field.bins[120]);
        let mut bands = vec![base.clone(); BINS];
        let mut actual = vec![ZERO; p.nodes.len()];
        let mut scratch = actual.clone();
        let error = |response: &[Pair]| {
            response
                .iter()
                .flatten()
                .zip(target.iter().flatten())
                .map(|(x, y)| (x.norm() - y.norm()).powi(2))
                .sum::<f64>()
        };
        p.reconstruct(&base, &mut actual);
        let before = error(&actual);
        match_upper_octave(&p, &field, &mut bands, &mut actual, &mut scratch);
        for (k, band) in bands.iter().enumerate() {
            let hz = k as f64 * FS / FFT as f64;
            if !(4000.0..21000.).contains(&hz) {
                assert_eq!(*band, base);
                continue;
            }
            p.reconstruct(band, &mut actual);
            let a = p.covariance(&actual);
            let b = p.covariance(&field.bins[k]);
            assert!((a.left - b.left).abs() < 1e-10 && (a.right - b.right).abs() < 1e-10);
            assert!((a.cross - b.cross).norm() < 1e-10);
            if (8000.0..=16000.).contains(&hz) {
                assert!(error(&actual) < before);
                assert!(band[1][0].re > 0. && band[1][1].re < 0.);
            }
        }
    }

    #[test]
    fn covariance_matching_keeps_complex_phase_and_bounds_singular_modes() {
        let p = Projection::new(3).unwrap();
        let mut response = vec![ZERO; p.nodes.len()];
        let mut d = vec![ZERO; 16];
        d[0] = [C::new(0.2, -0.5), C::new(0.3, 0.7)];
        d[7] = [C::new(0.7, -0.2), C::new(-0.4, 0.9)];
        // Construct an unrelated target with a nonzero imaginary cross term.
        let target: Vec<_> = p
            .nodes
            .iter()
            .map(|v| [C::new(0.7, v.y[1]), C::new(v.y[3], -0.4)])
            .collect();
        p.constrain(&target, &mut d, &mut response);
        // Integrate the corrected *coefficients* by Parseval, independently
        // of the reconstruction grid and of the Hermitian matrix code.
        let mut cov = [ZERO; 2];
        for (i, pair) in d.iter().enumerate() {
            for ear in 0..2 {
                for other in 0..2 {
                    cov[ear][other] += pair[ear] * pair[other].conj() / (2 * i.isqrt() + 1) as f64;
                }
            }
        }
        assert!((cov[0][0].re - (0.49 + 1. / 3.)).abs() < 1e-7);
        assert!((cov[1][1].re - (0.16 + 1. / 3.)).abs() < 1e-7);
        assert!((cov[0][1] - C::new(0., 0.28)).norm() < 1e-7);
        for power in [0., 1e-40, 1e-15, 1., 1e6] {
            let singular = Hermitian {
                left: power,
                right: power,
                cross: C::new(0., power),
            };
            for inverse in [true, false] {
                assert!(
                    singular
                        .root(inverse)
                        .iter()
                        .flatten()
                        .all(|v| v.norm() <= 1e6)
                );
            }
        }
    }

    struct ConstantProfile(f32);

    impl HrtfProvider for ConstantProfile {
        fn sample_rate(&self) -> u32 {
            48_000
        }
        fn min_phase_taps(&self) -> usize {
            1
        }
        fn magls_decoder_matrix(&self, _: u8) -> Option<&[f32]> {
            None
        }
        fn lookup_dtf_min_phase(
            &self,
            _: f32,
            _: f32,
            _: f32,
            left: &mut [f32],
            right: &mut [f32],
        ) -> f32 {
            left[0] = self.0;
            right[0] = 0.25;
            0.
        }
    }

    #[test]
    fn signed_dc_nyquist_and_asymmetry_survive_rank_one_fit() {
        let bank = prepare(3, RADIUS, Some(&ConstantProfile(-0.75)), false).unwrap();
        for (i, tap) in bank[0].iter().enumerate() {
            let expected = if i == 48 { [-0.75, 0.25] } else { [0., 0.] };
            for ear in 0..2 {
                assert!((tap[ear] - expected[ear]).abs() < 1e-5);
            }
        }
        assert!(prepare(3, RADIUS, Some(&ConstantProfile(f32::NAN)), true).is_err());
    }

    fn transfer(bank: &[Vec<[f32; 2]>], omega: f64) -> Vec<Pair> {
        bank.iter()
            .map(|fir| {
                let mut h = ZERO;
                for [l, r] in fir.iter().rev() {
                    let z = C::from_polar(1., -omega);
                    h[0] = h[0] * z + f64::from(*l);
                    h[1] = h[1] * z + f64::from(*r);
                }
                h
            })
            .collect()
    }

    fn steer(channels: &[Pair], az: f32, el: f32) -> Pair {
        let mut h = ZERO;
        for (&[l, r], y) in channels.iter().zip(encode(az, el, 4)) {
            h[0] += l * f64::from(y);
            h[1] += r * f64::from(y);
        }
        h
    }

    #[test]
    fn bilateral_reference_preserves_lf_phase_and_common_arrival() {
        for order in [3, 4] {
            let bank = prepare(order, RADIUS, None, true).unwrap();
            assert_eq!(bank.len(), (usize::from(order) + 1).pow(2));
            if order == 4 {
                assert!(
                    bank[16..]
                        .iter()
                        .flatten()
                        .flatten()
                        .any(|v| v.abs() > 1e-3)
                );
            }
            for hz in LOW {
                let omega = TAU * hz / 48_000.;
                let channels = transfer(&bank, omega);
                for i in 0..=64 {
                    let az = (PI * i as f64 / 32.) as f32;
                    let side = f64::from(az.sin());
                    let h = steer(&channels, az, 0.);
                    let geom = f64::from(RADIUS) * 48_000. / 343. * side;
                    let ideal = Kernel::synthetic(az, 0., RADIUS, None);
                    let error = [0, 1].map(|ear| {
                        let sign = if ear == 0 { 1. } else { -1. };
                        let dtf = ideal.ears[ear]
                            .iter()
                            .enumerate()
                            .map(|(i, &v)| C::from_polar(f64::from(v), -omega * i as f64))
                            .sum::<C>();
                        let actual = h[ear] * C::from_polar(1., -omega * (24. - sign * geom));
                        let target = dtf
                            * C::from_polar(1., -omega * (48. - sign * f64::from(ideal.itd) * 0.5));
                        (actual / target).arg() / omega
                    });
                    let itd_us = (error[0] - error[1]).abs() * 1e6 / 48_000.;
                    assert!(
                        itd_us < 20.,
                        "order={order} az={az} hz={hz} error={itd_us} us"
                    );
                    if hz == LOW[0] {
                        assert!((0.5 * (error[0] + error[1])).abs() < 0.05);
                    }
                }
            }
        }
    }

    #[test]
    fn measured_h7_covariance_after_taper_on_the_original_voronoi_grid() {
        let profile =
            crate::sofa::Profile::from_bytes(include_bytes!("../data/sadie-h7.sofa").to_vec())
                .unwrap();
        // These are the actual measurement cells, independent of the
        // Gauss-Legendre grid used by the solver. No low-rank correction
        // or simulated device is involved in this test of the SH filters.
        let mut rows = vec![];
        for (&[x, y, z], &area) in profile.directions().iter().zip(profile.measured_areas()) {
            let az = y.atan2(x);
            let el = z.atan2(x.hypot(y));
            rows.push((
                az,
                el,
                f64::from(area) / (4. * PI),
                profile.kernel(az, el, RADIUS),
            ));
        }
        assert_eq!(rows.len(), 2818);
        for order in [3, 4] {
            for bilateral in [false, true] {
                let bank = prepare(order, RADIUS, Some(&profile), bilateral).unwrap();
                // A measured asymmetric head must never be mirrored to fit
                // the ACN parity optimization in the runtime convolver.
                assert!(bank[0].iter().any(|p| (p[0] - p[1]).abs() > 1e-4));
                // SN3D orthogonality gives the full-sphere mean power of
                // each channel independently. Retain the per-frequency
                // covariance check against the actual H7 measurement grid.
                let mut diffuse = crate::diffuse_power::DiffusePower::default();
                for (acn, filter) in bank.iter().enumerate() {
                    let weight = 1. / (2 * acn.isqrt() + 1) as f64;
                    for ear in 0..2 {
                        diffuse.add(filter.iter().map(|v| v[ear]), weight);
                    }
                }
                let bands = diffuse.worst_erb_db();
                let (mut worst_cov, mut worst_level) = (0_f64, 0_f64);
                for i in 0..=16 {
                    let omega = TAU * (2000. + 125. * i as f64) / 48_000.;
                    let channels = transfer(&bank, omega);
                    let z = C::from_polar(1., -omega);
                    let mut cov = [[ZERO; 2]; 2];
                    for (az, el, weight, measured) in &rows {
                        let actual = steer(&channels, *az, *el);
                        let target = measured.ears.map(|ear| {
                            ear.iter()
                                .rev()
                                .fold(C::default(), |h, &x| h * z + f64::from(x))
                        });
                        let pre = if bilateral {
                            f64::from(measured.itd) * 0.5
                        } else {
                            0.
                        };
                        let aligned =
                            C::from_polar(1., omega * (0.5 * f64::from(measured.itd) - pre));
                        for (matrix, pair) in cov
                            .iter_mut()
                            .zip([[target[0] * aligned, target[1] * aligned.conj()], actual])
                        {
                            for ear in 0..2 {
                                for other in 0..2 {
                                    matrix[ear][other] += *weight * pair[ear] * pair[other].conj();
                                }
                            }
                        }
                    }
                    let difference = cov[0]
                        .iter()
                        .flatten()
                        .zip(cov[1].iter().flatten())
                        .map(|(a, b)| (a - b).norm_sqr())
                        .sum::<f64>()
                        .sqrt();
                    let level = 10. * (cov[1][0][0].re + cov[1][1][1].re).log10();
                    assert!(difference.is_finite() && level.is_finite());
                    worst_cov = worst_cov.max(difference);
                    worst_level = worst_level.max(level.abs());
                }
                eprintln!(
                    "H7 order={order} bilateral={bilateral} max covariance error {worst_cov:.5}, diffuse 1 ERB {bands:.4} dB, sampled {worst_level:.3} dB"
                );
                assert!(worst_cov < 0.08);
                assert!(bands <= 1.5);
            }
        }
    }
    #[test]
    fn phase_continuation_wraps_and_limits_only_the_measured_guide() {
        let delta = 0.71;
        let mut bins = vec![vec![ZERO]; 12];
        for (i, band) in bins.iter_mut().enumerate() {
            let phi = if i < 6 {
                -0.4 * i as f64
            } else {
                delta * i as f64
            };
            band[0] = [C::from_polar(1., phi), C::from_polar(0.2, -phi)];
        }
        let [l, r] = phase_steps(&Projection::new(0).unwrap(), &bins)[0];
        assert!((l.arg() - delta).abs() < 1e-12);
        assert!((r.arg() + delta).abs() < 1e-12);
        let measured = C::from_polar(0.25, 3.1);
        for angle in [-2., -0.1, 0., 0.1, 2.] {
            let predicted = C::from_polar(1.5, 3.1 + angle);
            let constrained = guide(predicted, measured);
            assert!((constrained.norm() - 1.5).abs() < 1e-12);
            assert!(
                ((constrained / measured).arg() - angle.clamp(-PI / 6., PI / 6.)).abs() < 1e-12
            );
        }
    }

    #[test]
    fn lateral_phase_continuation_is_directional_and_stable_at_a_null() {
        let p = Projection::new(1).unwrap();
        let mut bins = vec![vec![ZERO; 4]; STEPS + 1];
        for (k, band) in bins.iter_mut().enumerate() {
            let left = C::from_polar(1., k as f64 * 0.18);
            let right = C::from_polar(1., -0.21 * k as f64);
            band[0][0] = 0.5 * (left + right);
            band[1][0] = 0.5 * (left - right);
        }
        let slopes = phase_steps(&p, &bins);
        for (node, [a, b]) in p.nodes.iter().zip(slopes) {
            if node.y[1] > 0.99 {
                assert!((a.arg() - 0.18).abs() < 0.003);
            } else if node.y[1] < -0.99 {
                assert!((a.arg() + 0.21).abs() < 0.003);
            }
            assert_eq!(b, C::new(1., 0.));
            assert!((a.norm() - 1.).abs() < 1e-12);
        }
    }

    #[test]
    fn radial_registration_preserves_signed_dc_and_group_delay() {
        let mut banks = Vec::new();
        for radius in [0.07, RADIUS, 0.11] {
            banks.push([
                prepare(3, radius, None, false).unwrap(),
                prepare(4, radius, None, false).unwrap(),
            ]);
        }
        let old = banks.clone();
        align_radii(&mut banks).unwrap();
        assert_eq!(old[1], banks[1]);
        for (before, after) in old.iter().zip(&banks) {
            for (a, b) in before.iter().flatten().zip(after.iter().flatten()) {
                for e in 0..2 {
                    let mut mass = 0.;
                    let mut first = 0.;
                    for (i, (l, r)) in a.iter().zip(b).enumerate() {
                        let v = f64::from(l[e]) - f64::from(r[e]);
                        mass += v;
                        first += i as f64 * v;
                    }
                    assert!(mass.abs() < 1e-6);
                    assert!(first.abs() < 1e-4);
                }
            }
        }
    }

    #[test]
    fn prepare_banks_matches_prepare_across_radii_orders_and_modes() {
        let profile =
            crate::sofa::Profile::from_bytes(include_bytes!("../data/sadie-h7.sofa").to_vec())
                .unwrap();
        let cases: [(&str, Option<&dyn HrtfProvider>); 2] =
            [("analytic", None), ("sofa_h7", Some(&profile))];
        for (label, provider) in cases {
            for (bilateral, radii) in [
                (false, [0.070, RADIUS, 0.110].as_slice()),
                (true, [RADIUS].as_slice()),
            ] {
                let batched = prepare_banks(radii, provider, bilateral).unwrap();
                assert_eq!(batched.len(), radii.len());
                for (r_idx, &radius) in radii.iter().enumerate() {
                    for (o_idx, order) in [3, 4].into_iter().enumerate() {
                        let single = prepare(order, radius, provider, bilateral).unwrap();
                        assert_eq!(batched[r_idx][o_idx].len(), single.len());
                        for (acn, (b_fir, s_fir)) in
                            batched[r_idx][o_idx].iter().zip(&single).enumerate()
                        {
                            assert_eq!(b_fir.len(), s_fir.len());
                            for (tap, (&b, &s)) in b_fir.iter().zip(s_fir).enumerate() {
                                for ear in 0..2 {
                                    let diff = (b[ear] - s[ear]).abs();
                                    assert!(
                                        diff < 1e-5,
                                        "{label} bilateral={bilateral} r={radius} order={order} acn={acn} tap={tap} ear={ear} diff={diff}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn prepare_banks_reuses_dtf_lookups_and_uses_delay_only_path() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingProvider<'a> {
            inner: &'a crate::sofa::Profile,
            dtf_calls: AtomicUsize,
            itd_calls: AtomicUsize,
        }

        impl HrtfProvider for CountingProvider<'_> {
            fn sample_rate(&self) -> u32 {
                self.inner.sample_rate()
            }
            fn min_phase_taps(&self) -> usize {
                self.inner.min_phase_taps()
            }
            fn lookup_dtf_min_phase(
                &self,
                az: f32,
                el: f32,
                radius: f32,
                l: &mut [f32],
                r: &mut [f32],
            ) -> f32 {
                self.dtf_calls.fetch_add(1, Ordering::Relaxed);
                self.inner.lookup_dtf_min_phase(az, el, radius, l, r)
            }
            fn lookup_itd_seconds(&self, az: f32, el: f32, radius: f32) -> f32 {
                self.itd_calls.fetch_add(1, Ordering::Relaxed);
                self.inner.lookup_itd_seconds(az, el, radius)
            }
            fn magls_decoder_matrix(&self, order: u8) -> Option<&[f32]> {
                self.inner.magls_decoder_matrix(order)
            }
        }

        let profile =
            crate::sofa::Profile::from_bytes(include_bytes!("../tests/data/phase0.sofa").to_vec())
                .unwrap();

        let single = CountingProvider {
            inner: &profile,
            dtf_calls: AtomicUsize::new(0),
            itd_calls: AtomicUsize::new(0),
        };
        let mag_banks = prepare_banks(&[0.070, RADIUS, 0.110], Some(&single), false).unwrap();
        assert_eq!(mag_banks.len(), 3);
        assert_eq!(single.dtf_calls.load(Ordering::Relaxed), 1024);
        assert_eq!(single.itd_calls.load(Ordering::Relaxed), 2048);

        let bilateral = CountingProvider {
            inner: &profile,
            dtf_calls: AtomicUsize::new(0),
            itd_calls: AtomicUsize::new(0),
        };
        let bi_banks = prepare_banks(&[RADIUS], Some(&bilateral), true).unwrap();
        assert_eq!(bi_banks.len(), 1);
        assert_eq!(bilateral.dtf_calls.load(Ordering::Relaxed), 1024);
        assert_eq!(bilateral.itd_calls.load(Ordering::Relaxed), 2048);
    }

    #[test]
    fn constant_profile_succeeds_in_both_decoder_modes() {
        let profile = ConstantProfile(-0.75);
        for (bilateral, radii) in [
            (false, [0.070, RADIUS, 0.110].as_slice()),
            (true, [RADIUS].as_slice()),
        ] {
            let banks = prepare_banks(radii, Some(&profile), bilateral).unwrap();
            assert_eq!(banks.len(), radii.len());
            for (r_idx, &radius) in radii.iter().enumerate() {
                for (o_idx, order) in [3, 4].into_iter().enumerate() {
                    let single = prepare(order, radius, Some(&profile), bilateral).unwrap();
                    assert_eq!(banks[r_idx][o_idx].len(), single.len());
                    for (a, b) in banks[r_idx][o_idx]
                        .iter()
                        .flatten()
                        .zip(single.iter().flatten())
                    {
                        for ear in 0..2 {
                            assert!((a[ear] - b[ear]).abs() < 1e-5);
                        }
                    }
                }
            }
        }
    }
}
