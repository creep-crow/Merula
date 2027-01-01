//! Control-thread reconstruction of missing HRTF directions.
//!
//! Pörschmann et al. (2019, doi:10.1109/TASLP.2019.2908057) and Arend et al.
//! (2023, doi:10.1109/TASLP.2023.3313908) motivate the rigid-sphere
//! equalisation and auditory-band correction. This implementation operates on
//! *already time-aligned, minimum-phase DTFs*. In log magnitude, division by a
//! minimum-phase sphere response becomes subtraction. ITD is fitted separately
//! and the measured rows are never replaced.

use crate::{
    BinauralError, SAMPLE_RATE_HZ,
    hrtf::{Kernel, TAPS},
    mesh::Mesh,
};
use rustfft::{
    FftPlanner,
    num_complex::{Complex32, Complex64},
};
use std::f64::consts::TAU;

const C: f32 = 343.;
const FFT: usize = TAPS * 8;
const BINS: usize = FFT / 2 + 1;
const ERBS: usize = 44;
const HZ: f32 = SAMPLE_RATE_HZ as f32 / FFT as f32;
const DENSE_CAP: f32 = 8_f32.to_radians();
const MAX_DISTANCE: f32 = 65_f32.to_radians();

/// Coverage in the original measurement coordinates. An extrapolation is a
/// new point farther from all measurements than 1.75 equal-area cell radii
/// (with an 8 degree floor). This is a sampling-density diagnostic.
#[derive(Debug, Clone, Copy)]
pub struct Refinement {
    pub measured: usize,
    pub added: usize,
    pub largest_cap_rad: f32,
    pub extrapolation_threshold_rad: f32,
    pub extrapolated: usize,
    /// Largest distance to a real observation among extrapolated points.
    pub max_extrapolation_rad: f32,
    /// Actual fitted spherical harmonic order, independent of the HOA decoder.
    pub order: Option<u8>,
    /// Why the original mesh was retained, if no reconstruction was performed.
    pub reason: Option<&'static str>,
}

fn invalid(reason: &str) -> BinauralError {
    BinauralError::SofaLoadFailed(format!("HRTF refinement: {reason}"))
}

pub(crate) fn refine(
    directions: &mut Vec<[f32; 3]>,
    kernels: &mut Vec<Kernel>,
    intrinsic_delays: &mut Vec<f32>,
    mesh: &Mesh,
    radius: f32,
) -> Result<Refinement, BinauralError> {
    let measured = directions.len();
    if measured != kernels.len()
        || measured != intrinsic_delays.len()
        || measured != mesh.areas().len()
        || !(0.070..=0.110).contains(&radius)
    {
        return Err(invalid("inconsistent dimensions or head radius"));
    }
    let unique = measured - mesh.duplicates().len();
    let cap = mesh.cover_radius_rad();
    let limit = (1.75 * (1. - 2. / unique as f32).acos()).max(DENSE_CAP);
    let mut report = Refinement {
        measured,
        added: 0,
        largest_cap_rad: cap,
        extrapolation_threshold_rad: limit,
        extrapolated: 0,
        max_extrapolation_rad: 0.,
        order: None,
        reason: None,
    };
    report.reason = if unique < 16 {
        Some("fewer than 16 distinct measurements")
    } else if mesh.is_planar() {
        Some("coplanar measurements")
    } else if cap <= DENSE_CAP {
        Some("dense full-sphere coverage")
    } else if cap > std::f32::consts::FRAC_PI_2 + 1e-5 {
        Some("measurements confined to one hemisphere")
    } else if (0..2).any(|ear| {
        kernels.iter().any(|k| {
            k.ears[ear][0].is_sign_negative() != kernels[0].ears[ear][0].is_sign_negative()
        })
    }) {
        Some("inconsistent polarity across directions")
    } else {
        None
    };
    if report.reason.is_some() {
        return Ok(report);
    }
    // Keep more observations than coefficients. Extra degrees cannot
    // recover pinna notches in unobserved parts of the sphere.
    let order = (((unique as f32 * 0.68).sqrt() as usize) - 1).min(7);
    let targets = candidates(directions, mesh, order, limit);
    if targets.is_empty() || measured + targets.len() > 16_384 {
        report.reason = Some(if targets.is_empty() {
            "no supported gaps on the reconstruction grid"
        } else {
            "mesh vertex budget"
        });
        return Ok(report);
    }

    let fit = Fit::new(directions, mesh, order)?;
    let mut additions = vec![Kernel::default(); targets.len()];
    let itd: Vec<_> = kernels
        .iter()
        .zip(intrinsic_delays.iter().copied())
        .map(|(k, inherent)| [k.itd + inherent])
        .collect();
    let model = fit.solve(&itd);
    let residual: Vec<_> = fit
        .design
        .iter()
        .zip(&itd)
        .map(|(y, &v)| v[0] - combine(y, &model)[0])
        .collect();
    for (target, k) in targets.iter().zip(&mut additions) {
        let detail: f32 = target.triangle.iter().map(|&(i, w)| residual[i] * w).sum();
        k.itd = combine(&target.basis, &model)[0] + detail;
        if !k.itd.is_finite() {
            return Err(invalid("non-finite fitted ITD"));
        }
        // Never clip an unsupported interpolation into the delay line.
        // Leave the input table intact and surface this in the profile report.
        if k.itd.abs() > 64.001 {
            report.reason = Some("reconstructed total ITD exceeds 64 samples");
            return Ok(report);
        }
    }
    let mut spectra = Spectra::new(radius, order);
    for ear in 0..2 {
        spectra.reconstruct(ear, directions, kernels, &fit, &targets, &mut additions)?;
    }
    // The new minimum-phase filters carry part of the low-frequency lag.
    // Restore the target total ITD once, outside the two filters.
    let inherent = crate::dtf::intrinsic_delay(&additions)?;
    for (k, &lag) in additions.iter_mut().zip(&inherent) {
        k.itd -= lag;
        let total = k.itd + lag;
        if [0.070, 0.110]
            .into_iter()
            .any(|r| (k.itd + total * (r / radius - 1.)).abs() > crate::direct_path::MAX_ITD)
        {
            report.reason = Some("reconstructed ITD exceeds the supported head-radius range");
            return Ok(report);
        }
    }
    if additions
        .iter()
        .any(|k| !k.itd.is_finite() || k.ears.iter().flatten().any(|v| !v.is_finite()))
    {
        return Err(invalid("non-finite synthesis"));
    }
    for target in &targets {
        if target.distance > limit {
            report.extrapolated += 1;
            report.max_extrapolation_rad = report.max_extrapolation_rad.max(target.distance);
        }
    }
    report.order = Some(order as u8);
    report.added = targets.len();
    directions.extend(targets.iter().map(|t| t.direction));
    kernels.extend(additions);
    intrinsic_delays.extend(inherent);
    Ok(report)
}

struct Target {
    direction: [f32; 3],
    distance: f32,
    basis: Vec<f32>,
    triangle: [(usize, f32); 3],
    support: f32,
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn candidates(directions: &[[f32; 3]], mesh: &Mesh, order: usize, limit: f32) -> Vec<Target> {
    // Equal-area spiral plus explicit poles. Avoid skinny triangles next to
    // measured sites. Never extrapolate from a distant cap onto its antipode.
    const POINTS: usize = 1024;
    let mut out = Vec::new();
    for i in 0..POINTS {
        let z = 1. - 2. * i as f64 / (POINTS - 1) as f64;
        let r = (1. - z * z).sqrt();
        let (s, c) = (i as f64 * (TAU * (3. - 5_f64.sqrt()) / 2.)).sin_cos();
        let p = [(c * r) as f32, (s * r) as f32, z as f32];
        let distance = directions
            .iter()
            .map(|&q| dot(q, p))
            .fold(-1., f32::max)
            .min(1.)
            .acos();
        if !(4_f32.to_radians()..=MAX_DISTANCE).contains(&distance) {
            continue;
        }
        let mut triangle = mesh.weights(p);
        // Use the whole footprint, since a point near one boundary vertex
        // can still be in a triangle spanning the unobserved cone.
        let span = triangle
            .iter()
            .map(|&(i, w)| w * dot(directions[i], p))
            .sum::<f32>()
            .clamp(-1., 1.)
            .acos();
        if span <= DENSE_CAP {
            continue;
        }
        // In a large gap, fade each boundary vertex independently. A close
        // measurement still carries useful detail even if a second vertex is
        // far across the gap. The unassigned weight goes to the global fit.
        let mut support = 0.;
        for (i, w) in &mut triangle {
            let angle = dot(directions[*i], p).clamp(-1., 1.).acos();
            *w *= (2. - angle / limit).clamp(0., 1.);
            support += *w;
        }
        out.push(Target {
            direction: p,
            distance,
            basis: harmonics(p, order),
            triangle,
            support,
        });
    }
    out
}

// Real N3D harmonics in ACN order. The diagonal seed includes sin(theta)^m,
// so there is no division by horizontal length at the poles.
fn harmonics([x, y, z]: [f32; 3], order: usize) -> Vec<f32> {
    let mut basis = vec![0.; (order + 1).pow(2)];
    let z = f64::from(z).clamp(-1., 1.);
    let az = f64::from(y).atan2(f64::from(x));
    let mut diagonal = 1.;
    let mut factorial = 1.;
    for m in 0..=order {
        if m != 0 {
            diagonal *= (2 * m - 1) as f64 * (1. - z * z).sqrt();
            factorial *= (2 * m * (2 * m - 1)) as f64;
        }
        let (sin, cos) = (m as f64 * az).sin_cos();
        let mut norm2 = if m == 0 { 1. } else { 2. / factorial };
        let (mut prev, mut cur) = (0., diagonal);
        for n in m..=order {
            let k = n * (n + 1);
            let a = cur * (norm2 * (2 * n + 1) as f64).sqrt();
            if m > 0 {
                basis[k - m] = (a * sin) as f32;
            }
            basis[k + m] = (a * cos) as f32;
            let next = ((2 * n + 1) as f64 * z * cur - (n + m) as f64 * prev) / (n + 1 - m) as f64;
            (prev, cur) = (cur, next);
            norm2 *= (n + 1 - m) as f64 / (n + 1 + m) as f64;
        }
    }
    basis
}

fn combine<const N: usize>(weights: &[f32], values: &[[f32; N]]) -> [f32; N] {
    let mut row = [0.; N];
    for (&w, v) in weights.iter().zip(values) {
        for (dst, &x) in row.iter_mut().zip(v) {
            *dst += w * x;
        }
    }
    row
}

struct Fit {
    design: Vec<Vec<f32>>,
    projector: Vec<Vec<f32>>,
    weights: Vec<f64>,
}

impl Fit {
    // The constant is unpenalised. Tikhonov on higher orders stabilises
    // irregular grids and open caps. Truncate abnormally large integration
    // cells here only: a hole should not make its rim more trustworthy.
    fn new(directions: &[[f32; 3]], mesh: &Mesh, order: usize) -> Result<Self, BinauralError> {
        let design: Vec<_> = directions.iter().map(|&p| harmonics(p, order)).collect();
        let n = design[0].len();
        // Apply the cap per site, then split it over repeated SOFA rows.
        let cap = 4. * TAU / (directions.len() - mesh.duplicates().len()) as f64;
        let mut copies = vec![1; directions.len()];
        for &(first, _) in mesh.duplicates() {
            copies[first] += 1;
        }
        for &(first, row) in mesh.duplicates() {
            copies[row] = copies[first];
        }
        let mut w: Vec<_> = mesh
            .areas()
            .iter()
            .zip(copies)
            .map(|(&a, n)| f64::from(a).min(cap / f64::from(n)))
            .collect();
        let total: f64 = w.iter().sum();
        let mut gram = vec![vec![0.; n]; n];
        for (y, weight) in design.iter().zip(&mut w) {
            *weight /= total;
            for i in 0..n {
                let scale = *weight * f64::from(y[i]);
                for (v, &b) in gram[i].iter_mut().zip(&y[..=i]) {
                    *v += scale * f64::from(b);
                }
            }
        }
        // Factor Y' W Y + lambda * diag((n(n+1))^1.7) in f64 once.
        for i in 0..n {
            let degree = i.isqrt() as f64;
            gram[i][i] += 0.0015 * (degree * (degree + 1.)).powf(1.7);
            for j in 0..=i {
                let mut sum = gram[i][j];
                for (a, b) in gram[i][..j].iter().zip(&gram[j]) {
                    sum -= a * b;
                }
                if i == j {
                    if !sum.is_finite() || sum <= 1e-12 {
                        return Err(invalid("ill-conditioned sampling grid"));
                    }
                    gram[i][j] = sum.sqrt();
                } else {
                    gram[i][j] = sum / gram[j][j];
                }
            }
        }
        // Triangular solves for Y' W. Reuse this projection for ITD,
        // equalised spectra and the independent auditory-band estimates.
        let mut projector = vec![vec![0.; directions.len()]; n];
        let mut rhs = vec![0.; n];
        for (col, (y, weight)) in design.iter().zip(&w).enumerate() {
            for i in 0..n {
                let mut x = weight * f64::from(y[i]);
                for (j, &v) in rhs[..i].iter().enumerate() {
                    x -= gram[i][j] * v;
                }
                rhs[i] = x / gram[i][i];
            }
            for i in (0..n).rev() {
                let mut x = rhs[i];
                for j in i + 1..n {
                    x -= gram[j][i] * rhs[j];
                }
                rhs[i] = x / gram[i][i];
                projector[i][col] = rhs[i] as f32;
            }
        }
        Ok(Self {
            design,
            projector,
            weights: w,
        })
    }

    fn solve<const N: usize>(&self, data: &[[f32; N]]) -> Vec<[f32; N]> {
        self.projector
            .iter()
            .map(|row| combine(row, data))
            .collect()
    }
}

// Far-field rigid sphere with a Neumann boundary. For x=ka the modal
// pressure is (2n+1)i^n (-i)/(x² h_n^(2)'(x)). The Wronskian avoids
// subtracting two nearly equal Bessel terms. Recur on x h_n^(2) e^(ix),
// dropping the common unit phase (only the magnitude is used).
fn sphere_modes(x: f64) -> Vec<Complex64> {
    let count = (x + 4. * x.cbrt() + 3.).ceil() as usize;
    let mut modes = Vec::with_capacity(count + 1);
    let (mut prev, mut h) = (Complex64::new(1., 0.), Complex64::i());
    let mut phase = -Complex64::i();
    for n in 0..=count {
        let m = (2 * n + 1) as f64;
        modes.push(phase * m / (x * prev - (n + 1) as f64 * h));
        (prev, h) = (h, m * h / x - prev);
        phase *= Complex64::i();
    }
    modes
}

fn sphere_power(modes: &[Complex64], cosine: f64) -> f32 {
    let mut pressure = Complex64::default();
    let (mut prev, mut cur) = (0., 1.);
    for (n, &mode) in modes.iter().enumerate() {
        pressure += mode * cur;
        (prev, cur) = (
            cur,
            ((2 * n + 1) as f64 * cosine * cur - n as f64 * prev) / (n + 1) as f64,
        );
    }
    pressure.norm_sqr() as f32
}

struct Sphere(Vec<[f32; BINS]>);

impl Sphere {
    fn new(radius: f32) -> Self {
        let mut power = vec![[1.; BINS]; 181];
        for b in 1..BINS {
            let modes = sphere_modes(TAU * f64::from(radius * HZ / C) * b as f64);
            for (angle, row) in power.iter_mut().enumerate() {
                row[b] = sphere_power(&modes, (angle as f64).to_radians().cos());
            }
        }
        // Small angular aperture for the ear entrance, keeping the axial
        // interference maxima of a point receiver out of the inverse.
        let mut db = vec![[0.; BINS]; 181];
        for (angle, row) in db.iter_mut().enumerate() {
            for d in -6_i32..=6 {
                let i = 180 - (180 - (angle as i32 + d).abs()).unsigned_abs() as usize;
                let w = (7 - d.abs()) as f32 / 49.;
                for (v, &p) in row.iter_mut().zip(&power[i]) {
                    *v += w * p;
                }
            }
            for v in row {
                *v = 10. * v.max(0.01).log10();
            }
        }
        Self(db)
    }

    fn curve(&self, side: f32) -> [f32; BINS] {
        let angle = side.clamp(-1., 1.).acos().to_degrees();
        let i = (angle as usize).min(179);
        let t = angle - i as f32;
        std::array::from_fn(|b| self.0[i][b] * (1. - t) + self.0[i + 1][b] * t)
    }
}

const FEATURES: usize = BINS + ERBS;
struct Spectra {
    planner: FftPlanner<f32>,
    sphere: Sphere,
    bands: Vec<(usize, f32)>,
    taper: Vec<f32>,
}

impl Spectra {
    fn new(radius: f32, order: usize) -> Self {
        let erb = |f: f32| 21.4 * (1. + 0.00437 * f).log10();
        let start = erb(50.);
        let step = (erb(SAMPLE_RATE_HZ as f32 / 2.) - start) / (ERBS - 1) as f32;
        let alias = order as f32 * C / (std::f32::consts::TAU * radius);
        let mut bands = Vec::with_capacity(BINS);
        let mut taper = Vec::with_capacity(BINS);
        for b in 0..BINS {
            let f = b as f32 * HZ;
            let t = ((erb(f) - start) / step).clamp(0., (ERBS - 1) as f32);
            let i = (t as usize).min(ERBS - 2);
            bands.push((i, t - i as f32));
            taper.push((3. * (f / alias).log2()).clamp(0., 1.));
        }
        Self {
            planner: FftPlanner::new(),
            sphere: Sphere::new(radius),
            bands,
            taper,
        }
    }

    // Triangular power integration on the ERB-rate axis, normalised so a
    // constant response produces the same level even at DC and Nyquist.
    fn auditory(&self, levels: &[f32]) -> [f32; ERBS] {
        let mut power = [0.; ERBS];
        let mut sum = [0.; ERBS];
        for (&db, &(i, t)) in levels.iter().zip(&self.bands) {
            let p = 10_f32.powf(db * 0.1);
            power[i] += (1. - t) * p;
            power[i + 1] += t * p;
            sum[i] += 1. - t;
            sum[i + 1] += t;
        }
        std::array::from_fn(|i| 10. * (power[i] / sum[i]).max(1e-10).log10())
    }

    fn correct(&self, levels: &mut [f32], original: &[f32], side: f32) {
        let contra = (-side * 4.).clamp(0., 1.);
        let estimated = self.auditory(levels);
        for (b, (db, &(i, t))) in levels.iter_mut().zip(&self.bands).enumerate() {
            let error =
                (original[i] - estimated[i]) * (1. - t) + (original[i + 1] - estimated[i + 1]) * t;
            *db += contra * self.taper[b] * 6. * (error / 6.).tanh();
        }
    }

    fn reconstruct(
        &mut self,
        ear: usize,
        directions: &[[f32; 3]],
        kernels: &[Kernel],
        fit: &Fit,
        targets: &[Target],
        additions: &mut [Kernel],
    ) -> Result<(), BinauralError> {
        let side = |p: [f32; 3]| if ear == 0 { p[1] } else { -p[1] };
        let fft = self.planner.plan_fft_forward(FFT);
        let mut spectrum = vec![Complex32::default(); FFT];
        let mut data = vec![[0.; FEATURES]; kernels.len()];
        for (row, k) in data.iter_mut().zip(kernels) {
            spectrum.fill(Complex32::default());
            for (v, &x) in spectrum.iter_mut().zip(&k.ears[ear]) {
                v.re = x;
            }
            fft.process(&mut spectrum);
            let (levels, bands) = row.split_at_mut(BINS);
            for (db, z) in levels.iter_mut().zip(&spectrum) {
                *db = 10. * z.norm_sqr().max(1e-10).log10();
            }
            bands.copy_from_slice(&self.auditory(levels));
        }
        // Estimate the strength of the head shadow per ear. Flat or
        // direction-independent measurements must remain direction-independent.
        let wide = |v: &[f32]| {
            let band = &v[(1_000. / HZ).ceil() as usize..=(16_000. / HZ) as usize];
            band.iter().copied().map(f64::from).sum::<f64>() / band.len() as f64
        };
        let (mut s, mut h, mut ss, mut sh) = (0., 0., 0., 0.);
        for ((row, &p), &w) in data.iter().zip(directions).zip(&fit.weights) {
            let x = wide(&self.sphere.curve(side(p)));
            let y = wide(row);
            s += w * x;
            h += w * y;
            ss += w * x * x;
            sh += w * x * y;
        }
        let shadow = ((sh - s * h) / (ss - s * s).max(1e-8)).clamp(0., 1.) as f32;
        for (row, &p) in data.iter_mut().zip(directions) {
            for (db, s) in row.iter_mut().zip(self.sphere.curve(side(p))) {
                *db -= shadow * s;
            }
        }
        let model = fit.solve(&data);
        let mut magnitude = vec![0.; FFT];
        for (target, k) in targets.iter().zip(additions) {
            let mut row = combine(&target.basis, &model);
            // Local detail on top of the regularised field. Keep a global
            // contribution on coarse triangles even for full support.
            const LOCAL: f32 = 0.55;
            let blend = target.support * LOCAL;
            for v in &mut row {
                *v *= 1. - blend;
            }
            for (i, w) in target.triangle {
                for (v, &x) in row.iter_mut().zip(&data[i]) {
                    *v += LOCAL * w * x;
                }
            }
            let s = side(target.direction);
            let (levels, bands) = row.split_at_mut(BINS);
            for (db, sphere) in levels.iter_mut().zip(self.sphere.curve(s)) {
                *db += shadow * sphere;
            }
            self.correct(levels, bands, s);
            for (b, &db) in levels.iter().enumerate() {
                let a = 10_f32.powf(db.clamp(-100., 15.) / 20.);
                magnitude[b] = a;
                magnitude[(FFT - b) % FFT] = a;
            }
            // Minimum phase of the product = sum of causal log cepstra.
            let ir = crate::hptf::minimum_phase_with_planner(&mut self.planner, &magnitude, TAPS);
            let sign = kernels[0].ears[ear][0].signum();
            for (v, x) in k.ears[ear].iter_mut().zip(ir) {
                *v = sign * x;
            }
            crate::dtf::stabilize(&mut k.ears[ear])?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/support/holdout_condition.rs"]
mod holdout_condition;

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(spacing: usize) -> Vec<[f32; 3]> {
        let mut points = vec![[0., 0., 1.], [0., 0., -1.]];
        for el in (spacing..180).step_by(spacing) {
            let (z, r) = (el as f32 - 90.).to_radians().sin_cos();
            for az in (0..360).step_by(spacing) {
                let (s, c) = (az as f32).to_radians().sin_cos();
                points.push([r * c, r * s, z]);
            }
        }
        points
    }

    fn flat_ears(p: [f32; 3]) -> Kernel {
        let mut k = Kernel {
            itd: 27. * p[1] + 1.5 * p[2] - 0.25,
            ..Kernel::default()
        };
        // Asymmetry and inverted absolute polarity, independent of direction.
        k.ears[0][..2].copy_from_slice(&[-0.4, -0.12]);
        k.ears[1][..2].copy_from_slice(&[-0.55, 0.07]);
        k
    }

    #[test]
    fn only_supported_three_dimensional_gaps_are_filled() {
        let mut repeated = grid(90);
        repeated.extend_from_within(..);
        repeated.extend_from_within(..);
        let ring: Vec<_> = grid(15).into_iter().filter(|p| p[2] == 0.).collect();
        let upper: Vec<_> = grid(20).into_iter().filter(|p| p[2] > 0.1).collect();
        for (mut dirs, reason) in [
            (repeated, "16 distinct"),
            (ring, "coplanar"),
            (upper, "one hemisphere"),
            (grid(10), "dense"),
        ] {
            let mesh = Mesh::build(&dirs).unwrap();
            let mut kernels: Vec<_> = dirs.iter().copied().map(flat_ears).collect();
            let mut intrinsic = crate::dtf::intrinsic_delay(&kernels).unwrap();
            let original_intrinsic = intrinsic.clone();
            let count = dirs.len();
            let info = refine(&mut dirs, &mut kernels, &mut intrinsic, &mesh, 0.0875).unwrap();
            assert!(info.reason.is_some_and(|r| r.contains(reason)), "{info:?}");
            assert_eq!(
                (
                    info.added,
                    info.order,
                    dirs.len(),
                    kernels.len(),
                    intrinsic.len()
                ),
                (0, None, count, count, count)
            );
            assert_eq!(intrinsic, original_intrinsic);
        }
    }

    #[test]
    fn unsupported_itd_in_a_hole_keeps_original_rows_without_clipping() {
        let mut directions = grid(45);
        let input = Mesh::build(&directions).unwrap();
        let (s, c) = 22.5_f32.to_radians().sin_cos();
        let pole = [c * c, s * c, s];
        let mut kernels: Vec<_> = directions
            .iter()
            .map(|&p| {
                let mut k = Kernel {
                    itd: 67. * dot(p, pole),
                    ..Kernel::default()
                };
                k.ears[0][0] = 0.5;
                k.ears[1][0] = 0.5;
                k
            })
            .collect();
        assert!(kernels.iter().all(|k| k.itd.abs() < 64.));
        let mut intrinsic = crate::dtf::intrinsic_delay(&kernels).unwrap();
        let original_intrinsic = intrinsic.clone();
        let info = refine(
            &mut directions,
            &mut kernels,
            &mut intrinsic,
            &input,
            0.0875,
        )
        .unwrap();
        assert!(info.reason.is_some_and(|s| s.contains("ITD")), "{info:?}");
        assert_eq!((info.added, info.extrapolated, info.order), (0, 0, None));
        assert_eq!(directions, grid(45));
        assert_eq!(kernels.len(), directions.len());
        assert_eq!(intrinsic, original_intrinsic);
    }

    #[test]
    fn repeated_pole_does_not_tilt_the_fit() {
        let project = |rows: &[[f32; 3]]| {
            let values: Vec<_> = rows.iter().map(|p| [p[2].abs() + p[1] * p[0]]).collect();
            Fit::new(rows, &Mesh::build(rows).unwrap(), 3)
                .unwrap()
                .solve(&values)
        };
        let mut rows = grid(45);
        let original = project(&rows);
        rows.extend(std::iter::repeat_n(rows[0], 100));
        for (a, b) in original.iter().zip(project(&rows)) {
            assert!((a[0] - b[0]).abs() < 1e-5);
        }
    }

    #[test]
    fn spherical_modes_agree_with_independent_bessel_values() {
        // Reference: spherical_jn and spherical_yn derivatives, 64 terms.
        for (hz, angle, db) in [
            (1500., 0., 4.672387),
            (1500., 135., -3.86277),
            (6000., 90., 2.443115),
            (18000., 135., -8.80376),
            (24000., 180., -4.673091),
        ] {
            let modes = sphere_modes(TAU * hz * 0.0875 / 343.);
            let actual = 10. * sphere_power(&modes, f64::to_radians(angle).cos()).log10();
            assert!(
                (actual - db).abs() < 0.002,
                "at {hz} Hz, {angle} deg: {actual} vs {db}"
            );
        }
        for point in grid(45) {
            let y = harmonics(point, 7);
            for n in 0_usize..=7 {
                let energy: f32 = y[n * n..(n + 1).pow(2)].iter().map(|x| x * x).sum();
                assert!((energy - (2 * n + 1) as f32).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn mca_applies_limited_contralateral_correction_above_alias_frequency() {
        let spectra = Spectra::new(0.0875, 4);
        let alias = 4. * 343. / (std::f32::consts::TAU * 0.0875);
        let flat = spectra.auditory(&[7.; BINS]);
        assert!(flat.iter().all(|v| (v - 7.).abs() < 1e-5));
        for side in [0., 0.75, -0.75] {
            for original in [-100., 100.] {
                let mut levels = [0.; BINS];
                spectra.correct(&mut levels, &[original; ERBS], side);
                let mut ramp = false;
                for (b, &db) in levels.iter().enumerate() {
                    let f = b as f32 * HZ;
                    if side >= 0. || f <= alias {
                        assert_eq!(db, 0.);
                    } else if f >= alias * 2_f32.powf(1. / 3.) {
                        assert!((db - 6. * original.signum()).abs() < 1e-4);
                    } else {
                        assert!((0.0..=6.).contains(&(db * original.signum())));
                        ramp = true;
                    }
                }
                assert_eq!(ramp, side < 0.);
            }
        }
    }

    #[test]
    fn sparse_asymmetric_profile_preserves_anchors_and_linear_delay() {
        let mut dirs = grid(45);
        let original = dirs.clone();
        let mut kernels: Vec<_> = dirs.iter().copied().map(flat_ears).collect();
        let mut intrinsic = crate::dtf::intrinsic_delay(&kernels).unwrap();
        let mesh = Mesh::build(&dirs).unwrap();
        let mut short_intrinsic = intrinsic[..intrinsic.len() - 1].to_vec();
        assert!(refine(&mut dirs, &mut kernels, &mut short_intrinsic, &mesh, 0.0875).is_err());
        assert!(refine(&mut dirs, &mut kernels, &mut intrinsic, &mesh, f32::NAN).is_err());
        let info = refine(&mut dirs, &mut kernels, &mut intrinsic, &mesh, 0.0875).unwrap();
        assert_eq!(intrinsic.len(), dirs.len());
        assert!(info.added > 0 && info.extrapolated == 0);
        assert_eq!(&dirs[..original.len()], original);
        for (&p, k) in original.iter().zip(&kernels) {
            let x = flat_ears(p);
            assert_eq!(x.ears, k.ears);
            assert_eq!(x.itd, k.itd);
        }
        let refined = Mesh::build(&dirs).unwrap();
        assert!(refined.cover_radius_rad() < DENSE_CAP);
        let mut worst = 0_f32;
        for p in grid(10) {
            let actual = query(p, &refined, &kernels);
            let expected = flat_ears(p);
            worst = worst.max((actual.itd - expected.itd).abs());
            for (x, y) in actual
                .ears
                .iter()
                .flatten()
                .zip(expected.ears.iter().flatten())
            {
                assert!((x - y).abs() < 2e-5, "direction {p:?}: {x} vs {y}");
            }
        }
        eprintln!("synthetic 26-point profile, worst delay error {worst:.4} samples");
        assert!(worst < 0.5);
        assert!(
            kernels
                .iter()
                .all(|k| k.ears.iter().all(crate::dtf::minimum_phase))
        );
    }

    fn query(p: [f32; 3], mesh: &Mesh, table: &[Kernel]) -> Kernel {
        let mut k = Kernel::default();
        for (i, w) in mesh.weights(p) {
            k.itd += w * table[i].itd;
            for (v, &x) in k
                .ears
                .iter_mut()
                .flatten()
                .zip(table[i].ears.iter().flatten())
            {
                *v += w * x;
            }
        }
        k
    }

    // Farthest-point sampling uses coordinates only, starting at the front.
    fn sparse_rows(points: &[[f32; 3]], count: usize) -> Vec<usize> {
        let mut selected = Vec::with_capacity(count);
        let mut nearest: Vec<_> = points.iter().map(|p| -p[0]).collect();
        for n in 0..count {
            let (id, _) = nearest
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.total_cmp(b.1))
                .unwrap();
            selected.push(id);
            if n == 0 {
                nearest.fill(-1.);
            }
            for (q, &p) in nearest.iter_mut().zip(points) {
                *q = q.max(dot(p, points[id]));
            }
        }
        selected
    }

    #[test]
    fn open_hemisphere_has_a_hard_extrapolation_limit() {
        let mut directions: Vec<_> = grid(30).into_iter().filter(|p| p[2] >= 0.).collect();
        let input = Mesh::build(&directions).unwrap();
        let mut kernels: Vec<_> = directions.iter().copied().map(flat_ears).collect();
        let mut intrinsic = crate::dtf::intrinsic_delay(&kernels).unwrap();
        let info = refine(
            &mut directions,
            &mut kernels,
            &mut intrinsic,
            &input,
            0.0875,
        )
        .unwrap();
        assert_eq!(intrinsic.len(), directions.len());
        assert!(info.extrapolated > 0 && info.max_extrapolation_rad <= MAX_DISTANCE);
        let min_z = -MAX_DISTANCE.sin() - 1e-5;
        assert!(directions.iter().all(|p| p[2] >= min_z));
        let output = Mesh::build(&directions).unwrap();
        assert!(output.cover_radius_rad() >= 24_f32.to_radians());
    }

    fn spectrum(fft: &dyn rustfft::Fft<f32>, h: &[f32; TAPS]) -> Vec<Complex32> {
        let mut x = vec![Complex32::default(); FFT];
        for (z, &v) in x.iter_mut().zip(h) {
            z.re = v;
        }
        fft.process(&mut x);
        x
    }

    // Diffuse power at the reconstructed table, before rendering or any HOA
    // truncation. The calibrated joint target is one, i.e. both ears summed.
    fn diffuse_power(label: &str, case: &str, output: &Mesh, table: &[Kernel]) {
        let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
        let mut diffuse = vec![0.; BINS];
        let mut bands = crate::diffuse_power::DiffusePower::default();
        for (&w, k) in output.areas().iter().zip(table) {
            for h in &k.ears {
                bands.add(h.iter().copied(), f64::from(w) / (TAU * 2.));
                let x = spectrum(fft.as_ref(), h);
                for (pwr, b) in diffuse.iter_mut().zip(x) {
                    *pwr += f64::from(w * b.norm_sqr()) / (TAU * 2.);
                }
            }
        }
        for (lo, hi) in [(100., 1000.), (2000., 4000.), (4000., 16000.)] {
            let power = &diffuse[(lo / HZ).ceil() as usize..=(hi / HZ) as usize];
            let min = 10. * power.iter().copied().fold(f64::INFINITY, f64::min).log10();
            let max = 10. * power.iter().copied().fold(0., f64::max).log10();
            eprintln!("{label} {case} diffuse {lo}..{hi} Hz {min:+.3}…{max:+.3} dB");
            assert!(min.is_finite() && max.is_finite());
        }
        let worst = bands.worst_erb_db();
        eprintln!("{label} {case} diffuse 2–4 kHz worst 1 ERB {worst:.4} dB");
        assert!(worst <= 1.5);
    }

    // Compare total LF ITD and contralateral log magnitude at 4–16 kHz.
    // Use the original dense quadrature, normalised on withheld rows.
    fn score(rows: &[Kernel], reference: &[Kernel], weights: &[(f32, f64)]) -> (f64, f64) {
        let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
        let inherent = crate::dtf::intrinsic_delay(rows).unwrap();
        let target = crate::dtf::intrinsic_delay(reference).unwrap();
        let mut itd = 0.;
        let mut db = 0.;
        let mut count = 0.;
        for (i, &(side, w)) in weights.iter().enumerate() {
            let lag = f64::from(inherent[i] + rows[i].itd);
            let original = f64::from(target[i] + reference[i].itd);
            itd += w * ((lag - original) * 1e6 / f64::from(SAMPLE_RATE_HZ)).powi(2);
            if side.abs() < 1e-5 {
                continue;
            }
            let ear = usize::from(side > 0.);
            let a = spectrum(fft.as_ref(), &rows[i].ears[ear]);
            let b = spectrum(fft.as_ref(), &reference[i].ears[ear]);
            for k in (4000. / HZ).ceil() as usize..=(16000. / HZ) as usize {
                let error = 10. * (a[k].norm_sqr().max(1e-8) / b[k].norm_sqr().max(1e-8)).log10();
                db += w * f64::from(error).powi(2);
                count += w;
            }
        }
        (
            (db / count).sqrt(),
            (itd / weights.iter().map(|v| v.1).sum::<f64>()).sqrt(),
        )
    }

    fn measured_holdout(bytes: Vec<u8>, label: &str) {
        let raw = crate::sofa::raw_hrir(bytes).unwrap();
        let all = &raw.directions;
        let dense = Mesh::build(all).unwrap();
        assert!(dense.cover_radius_rad() <= DENSE_CAP);
        let sparse = sparse_rows(all, 38);
        let cap = (0..all.len()).filter(|&i| all[i][2] >= -0.50001).collect();
        for (case, train) in [("sparse", sparse), ("cap", cap)] {
            let mut dirs: Vec<_> = train.iter().map(|&i| all[i]).collect();
            let input = Mesh::build(&dirs).unwrap();
            // Held-out HRIRs contribute exactly zero to the common transfer function.
            let mut area = vec![0.; all.len()];
            for (&id, &w) in train.iter().zip(input.areas()) {
                area[id] = w;
            }
            let (measured, measured_inherent, _) =
                crate::dtf::prepare(all, &area, &raw.ir, raw.taps, &raw.delays).unwrap();
            let mut table: Vec<_> = train.iter().map(|&i| measured[i]).collect();
            let mut inherent: Vec<_> = train.iter().map(|&i| measured_inherent[i]).collect();
            let info = refine(&mut dirs, &mut table, &mut inherent, &input, raw.radius).unwrap();
            assert_eq!(inherent.len(), dirs.len());
            assert!(info.added > 0, "{label} {case} {info:?}");
            if case == "cap" {
                assert!(
                    info.extrapolated > 0
                        && (info.max_extrapolation_rad.to_degrees() - 60.).abs() < 0.01
                );
            } else {
                assert_eq!(info.extrapolated, 0);
            }
            let output = Mesh::build(&dirs).unwrap();
            assert!(output.cover_radius_rad() < input.cover_radius_rad());
            let mut reference = Vec::new();
            let mut before = Vec::new();
            let mut after = Vec::new();
            let mut weights = Vec::new();
            for (i, &p) in all.iter().enumerate() {
                if area[i] == 0. {
                    reference.push(measured[i]);
                    before.push(query(p, &input, &table));
                    after.push(query(p, &output, &table));
                    weights.push((p[1], f64::from(dense.areas()[i])));
                }
            }
            diffuse_power(label, case, &output, &table);
            let old = score(&before, &reference, &weights);
            let new = score(&after, &reference, &weights);
            eprintln!(
                "{label} {case} {info:?}, held {}, cap {:.2} -> {:.2} deg, contra RMS {:.3} -> {:.3} dB, LF ITD RMS {:.2} -> {:.2} us",
                reference.len(),
                input.cover_radius_rad().to_degrees(),
                output.cover_radius_rad().to_degrees(),
                old.0,
                new.0,
                old.1,
                new.1
            );
            assert!(
                new.0 < old.0 && new.1 < old.1,
                "{label} {case} {old:?} -> {new:?}"
            );
        }
    }

    #[test]
    fn sadie_sparse_and_missing_lower_cone() {
        measured_holdout(include_bytes!("../data/sadie-h7.sofa").to_vec(), "SADIE H7");
    }

    #[test]
    #[ignore = "requires the optional HUTUBS pp2 measured SOFA"]
    fn hutubs_sparse_and_missing_lower_cone() {
        let path = std::env::var_os("MERULA_TEST_HUTUBS_SOFA").unwrap();
        measured_holdout(std::fs::read(path).unwrap(), "HUTUBS pp2");
    }
}
