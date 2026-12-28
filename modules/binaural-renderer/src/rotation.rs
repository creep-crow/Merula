//! Head-relative rotations of real ACN/SN3D sound fields. A rotation mixes
//! only channels of equal degree, so the same matrices also work for N3D.
//!
//! The inverse tracker rotation is expressed in SOFA axes. For a move along
//! the short quaternion arc, Q(t) = P Z(t * angle) P^-1 Q(0), where P maps
//! the pole to the axis of Q(1) Q(0)^-1. This leaves just a yaw between two
//! fixed SH transforms. Its +/-m pairs advance continuously between SLERP
//! knots without interpolating matrix entries or stepping the field.

use crate::HeadPose;
use std::f64::consts::SQRT_2;

const ORDER: usize = 4;
const WIDTH: usize = 2 * ORDER + 1;
const SEGMENT: usize = 32;
type Quat = [f64; 4];
const IDENTITY: Quat = [0., 0., 0., 1.];
type Matrix = [[f32; WIDTH]; WIDTH];
type Dense = [[f64; WIDTH]; WIDTH];
type Stripe = [f32; SEGMENT];
type Block = [Stripe; WIDTH];

fn orientation(pose: &HeadPose) -> Quat {
    if pose.flags & 1 == 0 {
        return IDENTITY;
    }
    let [x, y, z, w] = pose.quat_xyzw.map(f64::from);
    let norm = x * x + y * y + z * z + w * w;
    if !norm.is_finite() || norm < 1e-12 {
        return IDENTITY;
    }
    // Conjugate the head-to-world quaternion and change the vector part
    // from [right, front, up] to [front, left, up]. Translation is upstream.
    let k = norm.sqrt().recip();
    canonical([-y * k, x * k, -z * k, w * k])
}

fn canonical(q: Quat) -> Quat {
    // Include half turns in the choice of representative for q and -q.
    if q.iter().rev().find(|&&v| v != 0.).is_some_and(|&v| v < 0.) {
        q.map(|v| -v)
    } else {
        q
    }
}

fn inverse([x, y, z, w]: Quat) -> Quat {
    [-x, -y, -z, w]
}

fn product([x, y, z, w]: Quat, [a, b, c, d]: Quat) -> Quat {
    [
        w * a + x * d + y * c - z * b,
        w * b + y * d + z * a - x * c,
        w * c + z * d + x * b - y * a,
        w * d - x * a - y * b - z * c,
    ]
}

fn arc(from: Quat, to: Quat) -> Option<(Quat, f64)> {
    if from == to {
        return None;
    }
    let [x, y, z, w] = canonical(product(to, inverse(from)));
    let r = (x * x + y * y + z * z).sqrt();
    if r < 1e-14 {
        return None;
    }
    // Keep the axis on the upper hemisphere to avoid the pole singularity.
    let sign = if z < 0. { -1. } else { 1. };
    let s = (2. * (1. + z.abs() / r)).sqrt();
    let k = sign / (r * s);
    Some(([-y * k, x * k, 0., 0.5 * s], sign * 2. * r.atan2(w)))
}

#[derive(Clone, Copy, Default)]
struct Uvw {
    u: f64,
    v: f64,
    w: f64,
}

// Ivanic & Ruedenberg, J. Phys. Chem. (1996), doi:10.1021/jp953350u,
// with the 1998 correction, doi:10.1021/jp9833350. All square roots for
// the recursion depend on the degree and indices alone.
impl Uvw {
    fn new(l: i32, m: i32, n: i32) -> Self {
        let denom = if n.abs() == l {
            2 * l * (2 * l - 1)
        } else {
            l * l - n * n
        };
        let root = |x| (f64::from(x) / f64::from(denom)).sqrt();
        let a = l + m.abs();
        let b = l - m.abs();
        Self {
            u: root(a * b),
            v: 0.5 * (if m == 0 { -SQRT_2 } else { 1. }) * root(a * (a - 1)),
            w: if m == 0 { 0. } else { -0.5 * root(b * (b - 1)) },
        }
    }

    fn element(self, first: &Dense, lower: &Dense, l: i32, m: i32, n: i32) -> f64 {
        // Couple a first-order row i to row a of degree l - 1.
        let p = |i: i32, a: i32| {
            let r = &first[(i + 1) as usize];
            let h = &lower[(a + l - 1) as usize];
            let last = (2 * l - 2) as usize;
            if n == l {
                r[2] * h[last] - r[0] * h[0]
            } else if n == -l {
                r[2] * h[0] + r[0] * h[last]
            } else {
                r[1] * h[(n + l - 1) as usize]
            }
        };
        // A zero multiplier also indicates a row outside the previous band.
        let mut value = if self.u == 0. { 0. } else { self.u * p(0, m) };
        value += self.v
            * match m {
                0 => p(1, 1) + p(-1, -1),
                1 => SQRT_2 * p(1, 0),
                -1 => SQRT_2 * p(-1, 0),
                _ if m > 0 => p(1, m - 1) - p(-1, 1 - m),
                _ => p(1, m + 1) + p(-1, -m - 1),
            };
        if self.w != 0. {
            value += self.w
                * if m > 0 {
                    p(1, m + 1) + p(-1, -m - 1)
                } else {
                    p(1, m - 1) - p(-1, 1 - m)
                };
        }
        value
    }
}

struct Band {
    uvw: [[Uvw; WIDTH]; WIDTH],
    dense: Dense,
    before: Matrix,
    after: Matrix,
}

impl Band {
    fn new(l: i32) -> Self {
        let mut uvw = [[Uvw::default(); WIDTH]; WIDTH];
        if l >= 2 {
            for m in -l..=l {
                for n in -l..=l {
                    uvw[(m + l) as usize][(n + l) as usize] = Uvw::new(l, m, n);
                }
            }
        }
        Self {
            uvw,
            dense: [[0.; WIDTH]; WIDTH],
            before: [[0.; WIDTH]; WIDTH],
            after: [[0.; WIDTH]; WIDTH],
        }
    }
}

fn prepare(bands: &mut [Band], [x, y, z, w]: Quat, after: bool) {
    let Some((foa, higher)) = bands.split_first_mut() else {
        return;
    };
    // ACNs 1,2,3 are Y,Z,X, i.e. left, up, front.
    let first = &mut foa.dense;
    first[0][..3].copy_from_slice(&[
        1. - 2. * (x * x + z * z),
        2. * (y * z - w * x),
        2. * (x * y + w * z),
    ]);
    first[1][..3].copy_from_slice(&[
        2. * (y * z + w * x),
        1. - 2. * (x * x + y * y),
        2. * (x * z - w * y),
    ]);
    first[2][..3].copy_from_slice(&[
        2. * (x * y - w * z),
        2. * (x * z + w * y),
        1. - 2. * (y * y + z * z),
    ]);
    let mut lower = &*first;
    for (i, band) in higher.iter_mut().enumerate() {
        let l = i as i32 + 2;
        for m in -l..=l {
            for n in -l..=l {
                let (row, col) = ((m + l) as usize, (n + l) as usize);
                band.dense[row][col] = band.uvw[row][col].element(first, lower, l, m, n);
            }
        }
        lower = &band.dense;
    }

    // Pruning at 1e-5 alone can erase real small-angle motion. Bound the
    // row's total discarded weight as well, after the dense recursion.
    for (i, band) in bands.iter_mut().enumerate() {
        let size = 2 * i + 3;
        let out = if after {
            &mut band.after
        } else {
            &mut band.before
        };
        for (row, coefficients) in band.dense[..size].iter().zip(out) {
            let mut budget = 2e-8;
            for (&v, dst) in row[..size].iter().zip(coefficients) {
                *dst = if v.abs() < 1e-5 && v.abs() <= budget {
                    budget -= v.abs();
                    0.
                } else {
                    v as f32
                };
            }
        }
    }
}

#[derive(Default)]
struct Phase {
    sin: Stripe,
    cos: Stripe,
}

#[derive(Default)]
struct Scratch {
    a: Block,
    b: Block,
    phase: [Phase; ORDER],
}

impl Scratch {
    fn slerp(&mut self, end: usize, len: usize, step: f64, order: usize) {
        // Along the fixed axis, SLERP is a linear angle. Re-anchor at each
        // exact segment endpoint, then walk back by one sample at a time.
        let (mut s, mut c) = (step * end as f64).sin_cos();
        let (ds, dc) = (-step).sin_cos();
        for i in (0..len).rev() {
            let (mut sm, mut cm) = (s, c);
            for phase in &mut self.phase[..order] {
                phase.sin[i] = sm as f32;
                phase.cos[i] = cm as f32;
                (sm, cm) = (sm * c + cm * s, cm * c - sm * s);
            }
            (s, c) = (s * dc + c * ds, c * dc - s * ds);
        }
    }

    fn yaw(&mut self, degree: usize) {
        let (negative, positive) = self.b.split_at_mut(degree);
        for ((sin, cos), phase) in negative
            .iter_mut()
            .rev()
            .zip(&mut positive[1..])
            .zip(&self.phase)
        {
            for i in 0..SEGMENT {
                (sin[i], cos[i]) = (
                    sin[i] * phase.cos[i] + cos[i] * phase.sin[i],
                    cos[i] * phase.cos[i] - sin[i] * phase.sin[i],
                );
            }
        }
    }
}

fn multiply(matrix: &Matrix, src: &Block, dst: &mut Block, size: usize) {
    for (row, out) in matrix[..size].iter().zip(dst) {
        out.fill(0.);
        for (&gain, input) in row[..size].iter().zip(src) {
            if gain != 0. {
                for i in 0..SEGMENT {
                    out[i] += gain * input[i];
                }
            }
        }
    }
}

/// One pose history shared by both ears, even across order changes.
pub(crate) struct Rotation {
    bands: Vec<Band>,
    scratch: Box<Scratch>,
    previous: Option<Quat>,
    cached: Option<Quat>,
}

impl Rotation {
    pub(crate) fn new(order: u8) -> Self {
        Self {
            bands: (1..=i32::from(order.min(ORDER as u8)))
                .map(Band::new)
                .collect(),
            scratch: Box::default(),
            previous: None,
            cached: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.previous = None;
    }

    /// The input is [bank][ACN][sample]. The first pose applies immediately.
    /// Later blocks span (previous, current], including a final short segment.
    pub(crate) fn process(&mut self, planar: &mut [f32], frames: usize, pose: &HeadPose) {
        if frames == 0 || !planar.len().is_multiple_of(frames) {
            return;
        }
        let order = match planar.len() / frames {
            1 | 2 => 0,
            4 | 8 => 1,
            9 | 18 => 2,
            16 | 32 => 3,
            25 | 50 => 4,
            _ => return,
        };
        if order > self.bands.len() {
            return;
        }

        let to = orientation(pose);
        let from = self.previous.replace(to).unwrap_or(to);
        let step = if let Some((pole, angle)) = arc(from, to) {
            prepare(
                &mut self.bands[..order],
                product(inverse(pole), from),
                false,
            );
            prepare(&mut self.bands[..order], pole, true);
            self.cached = None;
            angle / frames as f64
        } else {
            if to == IDENTITY {
                return;
            }
            if self.cached != Some(to) {
                prepare(&mut self.bands, to, false);
                self.cached = Some(to);
            }
            0.
        };

        let scratch = &mut self.scratch;
        let stride = (order + 1).pow(2) * frames;
        for first in (0..frames).step_by(SEGMENT) {
            let len = (frames - first).min(SEGMENT);
            if step != 0. {
                scratch.slerp(first + len, len, step, order);
            }
            for bank in planar.chunks_exact_mut(stride) {
                for (i, band) in self.bands[..order].iter().enumerate() {
                    let degree = i + 1;
                    let size = 2 * degree + 1;
                    let channels = &mut bank[degree * degree * frames + first..];
                    for (dst, src) in scratch.a[..size].iter_mut().zip(channels.chunks(frames)) {
                        dst[..len].copy_from_slice(&src[..len]);
                    }
                    multiply(&band.before, &scratch.a, &mut scratch.b, size);
                    let result = if step == 0. {
                        &scratch.b
                    } else {
                        scratch.yaw(degree);
                        multiply(&band.after, &scratch.b, &mut scratch.a, size);
                        &scratch.a
                    };
                    for (src, dst) in result[..size].iter().zip(channels.chunks_mut(frames)) {
                        dst[..len].copy_from_slice(&src[..len]);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(q: [f32; 4]) -> HeadPose {
        HeadPose {
            quat_xyzw: q,
            pos_xyz_m: [8., -2., 3.],
            flags: 3,
            ..HeadPose::default()
        }
    }

    // Independent closed-form SN3D solid harmonics at a Windows direction.
    // No angle conversion, associated Legendre recurrence or SH rotation.
    fn harmonics([right, up, back]: [f64; 3]) -> [f64; 25] {
        let r = right.hypot(up).hypot(back);
        let (x, y, z) = (-back / r, -right / r, up / r);
        let (xx, yy, zz) = (x * x, y * y, z * z);
        let (s3, s5, s15) = (3_f64.sqrt(), 5_f64.sqrt(), 15_f64.sqrt());
        let (a, b, c, d) = (
            0.375_f64.sqrt(),
            0.625_f64.sqrt(),
            4.375_f64.sqrt(),
            35_f64.sqrt() / 8.,
        );
        [
            1.,
            y,
            z,
            x,
            s3 * x * y,
            s3 * y * z,
            (3. * zz - 1.) / 2.,
            s3 * x * z,
            s3 * (xx - yy) / 2.,
            b * y * (3. * xx - yy),
            s15 * x * y * z,
            a * y * (5. * zz - 1.),
            z * (5. * zz - 3.) / 2.,
            a * x * (5. * zz - 1.),
            s15 * z * (xx - yy) / 2.,
            b * x * (xx - 3. * yy),
            d * 4. * x * y * (xx - yy),
            c * z * y * (3. * xx - yy),
            s5 * x * y * (7. * zz - 1.) / 2.,
            b * y * z * (7. * zz - 3.),
            (35. * zz * zz - 30. * zz + 3.) / 8.,
            b * x * z * (7. * zz - 3.),
            s5 * (xx - yy) * (7. * zz - 1.) / 4.,
            c * z * x * (xx - 3. * yy),
            d * (xx * xx - 6. * xx * yy + yy * yy),
        ]
    }

    fn sweep() -> impl Iterator<Item = HeadPose> {
        [
            [1., 0., 0., 1.],
            [0., 1., 0., 1.],
            [0., 0., 1., 1.],
            [0., 0., -1., 0.],
            [0.2, 0.4, -0.4, 0.8],
            [1e-9, 2e-9, -3e-9, 1.],
            [4.9e-6, -1.7e-6, 2e-6, 1.],
        ]
        .into_iter()
        .chain((1..=128).map(|i| {
            let t = i as f32;
            [
                (t * 0.37).sin(),
                (t * 0.95).cos(),
                (t * 1.27).sin(),
                (t * 0.11).cos(),
            ]
        }))
        .map(pose)
    }

    #[test]
    fn g1_off_axis_rotation_matches_independent_polynomials_and_inverse_pose() {
        let mut rot = Rotation::new(4);
        let mut peak = 0_f64;
        for p in sweep() {
            rot.reset();
            for dir in [
                [1., 0., 0.],
                [-1., 0., 0.],
                [0., 1., 0.],
                [0., -1., 0.],
                [0., 0., 1.],
                [0., 0., -1.],
                [-0.37, -0.81, 0.15],
                [0.33, 0.6, -0.53],
            ] {
                let mut bus = harmonics(dir).map(|v| v as f32);
                rot.process(&mut bus, 1, &p);
                let reference = harmonics(p.relative_direction(dir));
                for (acn, (&x, y)) in bus.iter().zip(reference).enumerate() {
                    let error = (f64::from(x) - y).abs();
                    assert!(error < 1e-6, "ACN {acn}, {dir:?}, {p:?}, {x} vs {y}");
                    peak = peak.max(error);
                }
            }
        }
        eprintln!("G1 SH head-relative peak coefficient error {peak:e}");
    }

    #[test]
    fn g1_each_band_is_orthogonal_and_sparse_matches_dense() {
        let mut rot = Rotation::new(4);
        let mut orthogonal = 0_f64;
        let mut sparse = 0_f64;
        let mut pruned_nonzero = false;
        for p in sweep() {
            rot.reset();
            // Each input column carries a different impulse, including W.
            let mut bus = [[0_f32; 25]; 25];
            for (i, row) in bus.iter_mut().enumerate() {
                row[i] = 1.;
            }
            rot.process(bus.as_flattened_mut(), 25, &p);
            for (i, row) in bus.iter().enumerate() {
                let degree = i.isqrt();
                let start = degree * degree;
                let stop = (degree + 1).pow(2);
                for (j, &gain) in row.iter().enumerate() {
                    let dense = if i == 0 {
                        f64::from(j == 0)
                    } else if (start..stop).contains(&j) {
                        rot.bands[degree - 1].dense[i - start][j - start]
                    } else {
                        0.
                    };
                    let dot = row
                        .iter()
                        .zip(&bus[j])
                        .map(|(&a, &b)| f64::from(a) * f64::from(b))
                        .sum::<f64>();
                    orthogonal = orthogonal.max((dot - f64::from(i == j)).abs());
                    sparse = sparse.max((f64::from(gain) - dense).abs());
                    pruned_nonzero |= gain == 0. && dense.abs() > 1e-10;
                }
            }
        }
        eprintln!("G1 sparse vs dense peak {sparse:e}, max |R R^T - I| {orthogonal:e}");
        assert!(pruned_nonzero);
        assert!(orthogonal < 1e-6 && sparse < 1e-6);
    }

    // Direct two-endpoint SLERP in the tracker frame, independent of the
    // pole/yaw factorization and the segment phase recurrence.
    fn reference_pose(a: HeadPose, b: HeadPose, t: f64) -> HeadPose {
        let unit = |q: [f32; 4]| {
            let q = q.map(f64::from);
            let len = q.iter().map(|v| v * v).sum::<f64>().sqrt();
            q.map(|v| v / len)
        };
        let left = unit(a.quat_xyzw);
        let right = unit(b.quat_xyzw);
        let dot = left.iter().zip(right).map(|(x, y)| x * y).sum::<f64>();
        let angle = dot.abs().min(1.).acos();
        if angle < 1e-12 {
            return b;
        }
        let s = ((1. - t) * angle).sin();
        let u = (t * angle).sin().copysign(dot);
        pose(std::array::from_fn(|i| {
            ((left[i] * s + right[i] * u) / angle.sin()) as f32
        }))
    }

    #[test]
    fn g1_short_arc_slerp_is_continuous_at_knots_and_shared_by_both_banks() {
        let mut rot = Rotation::new(4);
        let mut previous = pose([0., 0., 0., 1.]);
        let mut peak = 0_f64;
        let mut angular = 0_f64;
        let directions = [[0., 0., -1.], [0.11, -0.49, 0.31]];
        for (channels, frames, q) in [
            (16, 1, [0., 0., 0., 1.]),
            (25, 480, [0.22, -0.54, 0.64, -0.19]),
            (16, 31, [0.3, 0.4, 0.2, 0.8]),
            (25, 65, [0., 0., -0.999, 0.01]),
            (25, 33, [0., 0., 0.999, 0.01]),
            (16, 4096, [0., 0., 0., 1.]),
            (25, 32, [0.001, 0., 0., 1.]),
            (25, 7, [-0.001, 0., 0., -1.]),
            (16, 1, [1., -0.3, 0.6, -0.01]),
        ] {
            let next = pose(q);
            let mut bus = vec![0.; channels * 2 * frames];
            for (bank, dir) in bus.chunks_exact_mut(channels * frames).zip(directions) {
                for (stripe, value) in bank.chunks_exact_mut(frames).zip(harmonics(dir)) {
                    stripe.fill(value as f32);
                }
            }
            rot.process(&mut bus, frames, &next);
            for i in 0..frames {
                let p = reference_pose(previous, next, (i + 1) as f64 / frames as f64);
                for (bank, dir) in bus.chunks_exact(channels * frames).zip(directions) {
                    let expected = harmonics(p.relative_direction(dir));
                    let sample = |j: usize| f64::from(bank[j * frames + i]);
                    for (j, &want) in expected[..channels].iter().enumerate() {
                        let error = (sample(j) - want).abs();
                        assert!(error < 1e-6, "ACN {j}, frame {i}/{frames}, {q:?}: {error}");
                        peak = peak.max(error);
                    }
                    // For unit vectors, distance = 2 sin(angle / 2).
                    let norm = sample(1).hypot(sample(2)).hypot(sample(3));
                    let distance = (1..=3)
                        .map(|j| (sample(j) / norm - expected[j]).powi(2))
                        .sum::<f64>()
                        .sqrt();
                    angular = angular.max(2. * (distance * 0.5).asin());
                }
            }
            previous = next;
        }
        eprintln!("G1 moving bilateral peak coefficient error {peak:e}, angle {angular:e} rad");
        assert!(angular < 1e-6);
    }

    #[test]
    fn g1_moving_arbitrary_fields_round_trip_in_sn3d_and_n3d() {
        let (mut forward, mut reverse) = (Rotation::new(4), Rotation::new(4));
        let mut peak = 0_f32;
        let frames = 47;
        for (degree, p) in (0..=4_usize).chain((0..4).rev()).zip(sweep().skip(4)) {
            let channels = (degree + 1).pow(2);
            let mut field = vec![0_f32; 2 * channels * frames];
            let scale = |ch: usize| ((2 * ch.isqrt() + 1) as f32).sqrt();
            for (i, plane) in field.chunks_exact_mut(frames).enumerate() {
                let ch = i % channels;
                let gain = if i < channels { 1. } else { scale(ch) };
                for (frame, x) in plane.iter_mut().enumerate() {
                    *x = gain * (0.31 * (frame + 71 * ch) as f32).sin() * 0.25;
                }
            }
            let original = field.clone();
            forward.process(&mut field, frames, &p);
            let (sn3d, n3d) = field.split_at(channels * frames);
            for (i, (&s, &n)) in sn3d.iter().zip(n3d).enumerate() {
                assert!((s - n / scale(i / frames)).abs() < 1e-6);
            }
            let [x, y, z, w] = p.quat_xyzw;
            reverse.process(&mut field, frames, &pose([-x, -y, -z, w]));
            for (a, b) in field.into_iter().zip(original) {
                let error = (a - b).abs();
                assert!(error < 1e-6, "degree {degree}, round trip {error}");
                peak = peak.max(error);
            }
        }
        eprintln!("G1 moving SN3D/N3D inverse round-trip peak {peak:e}");
    }

    #[test]
    fn reset_ignores_old_poses_and_inactive_tracking_is_bit_exact() {
        let mut rot = Rotation::new(4);
        let mut bus = [1_f32; 50];
        let active = pose([0.2, -0.4, 0.9, 0.3]);
        rot.process(&mut bus, 2, &active);
        assert_ne!(bus, [1.; 50]);
        for p in [
            HeadPose { flags: 2, ..active },
            pose([0.; 4]),
            pose([f32::NAN; 4]),
            pose([0., 0., 0., -1.]),
        ] {
            rot.reset();
            let original = bus;
            rot.process(&mut bus, 2, &p);
            assert_eq!(bus, original);
        }
        let mut expected = bus;
        Rotation::new(4).process(&mut expected, 2, &active);
        rot.reset();
        rot.process(&mut [], 0, &HeadPose::default());
        rot.process(&mut bus, 2, &active);
        assert_eq!(bus, expected);
    }
}
