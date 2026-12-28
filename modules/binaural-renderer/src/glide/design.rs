//! Control-thread construction of the low-band projector, transform
//! plans and time alignment tables. The per-knot operations below only
//! use these immutable tables and caller-owned work buffers.
use super::{BINS, C, FADE, FFT, HALF, SHIFT, STRIDE, TAPS, mix};
use crate::{SAMPLE_RATE_HZ, correction::principal, direct_path::REFERENCE_DELAY};
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::{f64::consts::TAU, sync::Arc};

const NUM_LF: usize = 34;
const LUT: usize = 4096;
const RIDGE: f64 = 0.002;

pub(super) fn inverse_mix(x: f64) -> f64 {
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..36 {
        let m = (lo + hi) * 0.5;
        if mix(m) < x {
            lo = m;
        } else {
            hi = m;
        }
    }
    0.5 * (lo + hi)
}

// A real, time-limited filter restricted below 1.5 kHz has a small
// numerical rank. Compute even and odd principal axes separately about
// the centre of support. Force exact signed DC and first moment nulls.
#[repr(align(16))]
struct Mode {
    row: [f32; HALF],
    factor: f32,
}
struct Basis {
    modes: Vec<Mode>,
}
fn orthogonal(x: &mut [f64], b: &[[f64; HALF]]) {
    for row in b {
        let g = x.iter().zip(row).map(|(x, y)| x * y).sum::<f64>();
        for (v, &a) in x.iter_mut().zip(row) {
            *v -= g * a;
        }
    }
}
fn scaled(mut x: [f64; HALF]) -> [f64; HALF] {
    let s = x.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-16);
    for a in &mut x {
        *a /= s;
    }
    x
}
fn low_weight(hz: f64) -> f64 {
    ((hz - 1750.) / 170.).clamp(0., 1.)
}

impl Basis {
    fn new(odd: bool) -> Self {
        let t: [f64; HALF] = std::array::from_fn(|i| i as f64 - 0.5 * (TAPS - 1) as f64);
        let mut rows = vec![scaled(if odd { t } else { [1.; HALF] })];
        let mut cov = vec![0.; HALF * HALF];
        let wave = |hz: f64| {
            t.map(|v| {
                let phase = TAU * hz * v / f64::from(SAMPLE_RATE_HZ);
                if odd { phase.sin() } else { phase.cos() }
            })
        };
        let accumulate = |cov: &mut [f64], x: [f64; HALF], weight: f64| {
            for (row, &w) in cov.chunks_exact_mut(HALF).zip(&x) {
                for (y, v) in row.iter_mut().zip(&x) {
                    *y += weight * w * v;
                }
            }
        };
        for j in 0..=120 {
            let mut x = wave(1500. * j as f64 / 120.);
            orthogonal(&mut x, &rows);
            accumulate(&mut cov, x, 1.);
        }
        for mut v in principal::<HALF>(cov, NUM_LF / 2 - 1) {
            orthogonal(&mut v, &rows);
            rows.push(scaled(v));
        }
        // The weighted least-squares normal matrix on the complement
        // is (1 + ridge) I - W W^T. W contains only the discarded band.
        // Its non-negligible eigenmodes are few after removing the LF span.
        let mut low = vec![0.; HALF * HALF];
        for k in 0..BINS {
            let hz = f64::from(SAMPLE_RATE_HZ) * k as f64 / FFT as f64;
            let factor = 1. - low_weight(hz);
            if factor <= 0. {
                break;
            }
            let mut x = wave(hz);
            orthogonal(&mut x, &rows);
            accumulate(&mut low, x, 4. * factor / FFT as f64);
        }
        let mut restore = Vec::new();
        for mut v in principal::<HALF>(low.clone(), 8) {
            orthogonal(&mut v, &rows);
            v = scaled(v);
            let lambda = low
                .chunks_exact(HALF)
                .zip(&v)
                .map(|(r, x)| x * r.iter().zip(&v).map(|(x, y)| x * y).sum::<f64>())
                .sum::<f64>();
            if lambda > 1e-5 {
                restore.push(Mode {
                    row: v.map(|x| x as f32),
                    factor: (lambda / (1. + RIDGE - lambda)) as f32,
                });
            }
        }
        let modes = rows
            .into_iter()
            .map(|r| Mode {
                row: r.map(|x| x as f32),
                factor: -1.,
            })
            .chain(restore)
            .collect();
        Self { modes }
    }

    // Inner products are evaluated on even and odd halves. The crop
    // is asymmetric, so the two sets of coefficients must be solved
    // together, even though their time-domain contributions are separate.
    #[inline(never)]
    fn analyze(&self, buf: &[f32; HALF], out: &mut [f32]) {
        for (axis, dot) in self.modes.iter().zip(out) {
            let mut s = [0.; 8];
            for (x, m) in buf
                .as_chunks::<8>()
                .0
                .iter()
                .zip(axis.row.as_chunks::<8>().0)
            {
                for k in 0..8 {
                    s[k] += x[k] * m[k];
                }
            }
            let [a, b, c, d, e, f, g, h] = s;
            *dot = ((a + e) + (c + g)) + ((b + f) + (d + h));
        }
    }

    #[inline(never)]
    fn accumulate(&self, buf: &mut [f32; HALF], gains: &[f32]) {
        // A small group of adjacent taps fits in registers. Iterate modes
        // in the original order so every tap keeps its own reduction.
        const GROUP: usize = 16;
        const {
            assert!(HALF.is_multiple_of(GROUP));
        }
        for (i, dst) in buf.as_chunks_mut::<GROUP>().0.iter_mut().enumerate() {
            let mut sum = *dst;
            for (axis, &gain) in self.modes.iter().zip(gains) {
                let src = &axis.row.as_chunks::<GROUP>().0[i];
                for j in 0..GROUP {
                    sum[j] += gain * src[j];
                }
            }
            *dst = sum;
        }
    }

    #[inline(never)]
    fn apply_diagonal(&self, buf: &mut [f32; HALF]) {
        let mut dots = [0.; AXES / 2];
        self.analyze(buf, &mut dots);
        for (axis, dot) in self.modes.iter().zip(&mut dots) {
            *dot *= axis.factor;
        }
        self.accumulate(buf, &dots);
        Self::polish(buf, &self.modes[0]);
    }

    #[inline(never)]
    fn polish(buf: &mut [f32; HALF], axis: &Mode) {
        const {
            assert!(HALF.is_multiple_of(8));
        }
        let mut s = [0.; 8];
        for (x, m) in buf
            .as_chunks::<8>()
            .0
            .iter()
            .zip(axis.row.as_chunks::<8>().0)
        {
            for k in 0..8 {
                s[k] += x[k] * m[k];
            }
        }
        let [a, b, c, d, e, f, g, h] = s;
        let residual = ((a + e) + (c + g)) + ((b + f) + (d + h));
        for (x, &v) in buf.iter_mut().zip(&axis.row) {
            *x -= residual * v;
        }
    }
}

// 17 constraints per parity and at most 8 transition modes on each
// side. Keeping the fixed-size coefficient buffers separate from the
// impulse scratch avoids allocating or inverting a matrix per knot.
const AXES: usize = NUM_LF + 16;

struct Boundary {
    mask: [f32; TAPS],
    transform: Vec<[f32; AXES]>,
}

impl Boundary {
    fn new(even: &Basis, odd: &Basis, pre: f64, post: f64) -> Self {
        // Weight support endpoints in the least-squares problem itself.
        // Multiplying the final FIR by this window would undo its DC,
        // delay and low-band constraints.
        let fade = |n: usize, width: f64| {
            (std::f64::consts::FRAC_PI_2 * ((n as f64 + 0.5) / width).min(1.))
                .sin()
                .powi(2)
        };
        let mask: [f64; TAPS] = std::array::from_fn(|i| fade(i, pre) * fade(TAPS - 1 - i, post));
        let axes: Vec<_> = even.modes.iter().chain(&odd.modes).collect();
        let n = axes.len();
        let split = even.modes.len();
        assert!(n <= AXES);
        // F is the signed diagonal update of the unweighted inverse.
        // Woodbury reduces the weighted solve to
        // (F^-1 + A' (I - W) A)^-1, A being the orthonormal axes.
        let mut lhs = vec![[0.; AXES]; n];
        let mut inv = vec![[0.; AXES]; n];
        for (i, a) in axes.iter().enumerate() {
            inv[i][i] = 1.;
            for (j, b) in axes.iter().enumerate() {
                let same = (i < split) == (j < split);
                lhs[i][j] = (0..HALF)
                    .map(|k| {
                        let l = 1. - mask[k];
                        let r = 1. - mask[TAPS - 1 - k];
                        let w = if same { l + r } else { l - r };
                        0.5 * w * f64::from(a.row[k]) * f64::from(b.row[k])
                    })
                    .sum::<f64>();
            }
            lhs[i][i] += f64::from(a.factor).recip();
        }
        // The fixed system contains negative and positive modes. Use
        // pivoting in f64, never normal equations on the normal matrix.
        for j in 0..n {
            let pivot = (j..n)
                .max_by(|&a, &b| lhs[a][j].abs().total_cmp(&lhs[b][j].abs()))
                .unwrap();
            lhs.swap(j, pivot);
            inv.swap(j, pivot);
            let d = lhs[j][j];
            assert!(d.is_finite() && d.abs() > 1e-12);
            for k in 0..n {
                lhs[j][k] /= d;
                inv[j][k] /= d;
            }
            for i in 0..n {
                if i != j {
                    let t = lhs[i][j];
                    for k in 0..n {
                        lhs[i][k] -= t * lhs[j][k];
                        inv[i][k] -= t * inv[j][k];
                    }
                }
            }
        }
        Self {
            mask: mask.map(|v| v as f32),
            transform: inv.into_iter().map(|v| v.map(|x| x as f32)).collect(),
        }
    }

    #[inline(never)]
    fn solve(&self, dots: &[f32; AXES], output: &mut [f32; AXES]) {
        for (row, gain) in self.transform.iter().zip(output) {
            *gain = Self::dot(row, dots);
        }
    }

    // Keep four independent sums in the original order. A separate
    // function also keeps the compiler from spilling the whole matrix.
    #[inline(never)]
    fn dot(row: &[f32; AXES], dots: &[f32; AXES]) -> f32 {
        let (a, at) = row.as_chunks::<4>();
        let (b, bt) = dots.as_chunks::<4>();
        let mut sums = [0.; 4];
        for (x, y) in a.iter().zip(b) {
            for k in 0..4 {
                sums[k] += x[k] * y[k];
            }
        }
        for k in 0..at.len() {
            sums[k] += at[k] * bt[k];
        }
        (sums[0] + sums[2]) + (sums[1] + sums[3])
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Selection {
    pub(super) left: u16,
    pub(super) right: u16,
    pub(super) blend: f32,
    pub(super) difference: f32,
}

// Project the complete low-shoulder correction once, not every iteration.
// A stationary spectral fit alone can alter the leading/trailing pressure
// during a fast fade. Include both fourth-power time envelopes in the fit.
struct GuardBand {
    analyze: Basis,
    synthesize: Basis,
}

impl GuardBand {
    const RANK: usize = 40;

    fn new(axes: &Basis, odd: bool) -> Self {
        const LIMIT: f64 = 4800.;
        const STOP: f64 = 48.;
        const TRANSIENT: f64 = 20.;
        // Continuous unit-weight Fourier Gram up to LIMIT, split by parity.
        let width = 2. * LIMIT / f64::from(SAMPLE_RATE_HZ);
        let spectrum: [f64; TAPS] = std::array::from_fn(|i| {
            if i == 0 {
                width
            } else {
                let y = std::f64::consts::PI * i as f64;
                // A Gaussian transition suppresses ringing from a sharp
                // band edge. Its time-domain dual multiplies the sinc.
                let omega = std::f64::consts::TAU * 125. * i as f64 / f64::from(SAMPLE_RATE_HZ);
                (width * y).sin() / y * (-0.5 * omega.powi(2)).exp()
            }
        });
        let tail: [f64; TAPS] = std::array::from_fn(|i| ((i as f64 + 0.5) / TAPS as f64).powi(4));
        let weight = |i: usize, j: usize| {
            1. + TRANSIENT * (tail[i] * tail[j] + tail[TAPS - 1 - i] * tail[TAPS - 1 - j])
        };
        let mut normal = vec![[0.; HALF]; HALF];
        let mut target = normal.clone();
        let sign = if odd { -1. } else { 1. };
        for (i, (a, b)) in normal.iter_mut().zip(&mut target).enumerate() {
            for (j, (m, y)) in a.iter_mut().zip(b).enumerate() {
                let u = spectrum[i.abs_diff(j)];
                let v = sign * spectrum[TAPS - 1 - i - j];
                let z = if i == j { 1. } else { 0. };
                *y = u * weight(i, j) + v * weight(i, TAPS - 1 - j);
                *m = *y + STOP * (z - u - v) + 0.001 * z;
            }
        }
        // Restrict both sides to the existing LF-null subspace.
        let mut nulls = Vec::with_capacity(NUM_LF / 2);
        for q in &axes.modes[..NUM_LF / 2] {
            let mut row = q.row.map(f64::from);
            orthogonal(&mut row, &nulls);
            nulls.push(scaled(row));
        }
        for matrix in [&mut normal, &mut target] {
            for row in matrix.iter_mut() {
                orthogonal(row, &nulls);
            }
            for q in &nulls {
                let mut column = [0.; HALF];
                for (row, &a) in matrix.iter().zip(q) {
                    for (x, y) in column.iter_mut().zip(row) {
                        *x += a * y;
                    }
                }
                for (row, &a) in matrix.iter_mut().zip(q) {
                    for (x, y) in row.iter_mut().zip(column) {
                        *x -= a * y;
                    }
                }
            }
        }
        for q in &nulls {
            for (row, &a) in normal.iter_mut().zip(q) {
                for (x, y) in row.iter_mut().zip(q) {
                    *x += a * y;
                }
            }
        }
        // Positive definite on both the protected span and its complement.
        // All matrix work and rank selection is confined to plan construction.
        for k in 0..HALF {
            let d = normal[k][k];
            assert!(d.is_finite() && d > 0.);
            for x in &mut normal[k][k + 1..] {
                *x /= d;
            }
            for x in &mut target[k] {
                *x /= d;
            }
            let (u, v) = (normal[k], target[k]);
            for (i, (row, out)) in normal.iter_mut().zip(&mut target).enumerate() {
                if i == k {
                    continue;
                }
                let t = row[k];
                for (x, y) in row[k + 1..].iter_mut().zip(&u[k + 1..]) {
                    *x -= t * y;
                }
                for (x, y) in out.iter_mut().zip(&v) {
                    *x -= t * y;
                }
            }
        }
        // A pivoted row factorization compresses the band-limited map.
        let mut analyze = Basis { modes: Vec::new() };
        let mut synthesize = Basis { modes: Vec::new() };
        for _ in 0..Self::RANK {
            let (norm, pivot) = target
                .iter()
                .map(|r| (r.iter().map(|x| x * x).sum::<f64>(), r))
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap();
            if norm < 1e-18 {
                break;
            }
            let row = scaled(*pivot);
            let mut taps = [0.; HALF];
            for (a, v) in taps.iter_mut().zip(&mut target) {
                let scale = v.iter().zip(&row).map(|(a, b)| a * b).sum::<f64>();
                for (z, y) in v.iter_mut().zip(&row) {
                    *z -= scale * y;
                }
                *a = scale as f32;
            }
            analyze.modes.push(Mode {
                row: row.map(|v| v as f32),
                factor: 1.,
            });
            synthesize.modes.push(Mode {
                row: taps,
                factor: 1.,
            });
        }
        Self {
            analyze,
            synthesize,
        }
    }

    #[inline(never)]
    fn apply(&self, taps: &mut [f32; HALF]) {
        let mut dots = [0.; Self::RANK];
        self.analyze.analyze(taps, &mut dots);
        taps.fill(0.);
        self.synthesize.accumulate(taps, &dots);
    }
}

pub(super) struct Design {
    pub(super) terminal: super::terminal::Plan,
    guard_band: Option<[GuardBand; 2]>,
    pub(super) guard: super::guard::Plan,
    pub(super) intervals: usize,
    pub(super) forward: Arc<dyn RealToComplex<f32>>,
    pub(super) inverse: Arc<dyn ComplexToReal<f32>>,
    boundary: Option<Boundary>,
    pub(super) radius: [f32; 293],
    even: Basis,
    odd: Basis,
    pub(super) weight: Vec<f32>,
    pub(super) support: std::ops::Range<usize>,
    pub(super) rows: Vec<std::ops::RangeInclusive<usize>>,
    pub(super) shifts: Vec<Selection>,
    rotations: Vec<C>,
}
impl Design {
    // Keep the bounds and scratch-based FFT calls visible in the compiled
    // worker stack audit. All callers share the same transform layout.
    #[inline(never)]
    pub(super) fn forward(&self, time: &mut [f32], bins: &mut [C], scratch: &mut [C]) -> bool {
        self.forward
            .process_with_scratch(&mut time[..FFT], &mut bins[..BINS], scratch)
            .is_ok()
    }

    #[inline(never)]
    pub(super) fn inverse(&self, bins: &mut [C], time: &mut [f32], scratch: &mut [C]) -> bool {
        self.inverse
            .process_with_scratch(&mut bins[..BINS], &mut time[..FFT], scratch)
            .is_ok()
    }

    #[inline(always)]
    pub(super) fn cis(&self, cycles: f32) -> C {
        let t = cycles * LUT as f32;
        let n = t as i32;
        let j = (n as usize) & (LUT - 1);
        let a = self.rotations[j];
        let b = self.rotations[(j.wrapping_add(if t < 0. { LUT - 1 } else { 1 })) & (LUT - 1)];
        a + (b - a) * (t - n as f32).abs()
    }
    pub(super) fn new(intervals: usize) -> Self {
        let mut plan = RealFftPlanner::new();
        let forward = plan.plan_fft_forward(FFT);
        let inverse = plan.plan_fft_inverse(FFT);
        let weight: Vec<f32> = (0..BINS)
            .map(|i| {
                let hz = f64::from(SAMPLE_RATE_HZ) * i as f64 / FFT as f64;
                let taper = ((19000. - hz) / 2200.).clamp(0., 1.);
                (low_weight(hz) * taper / ((1. + RIDGE) * FFT as f64)) as f32
            })
            .collect();
        // Unwrap both ways from the phase anchor through every nonzero
        // coefficient. Original FFT bins outside this span remain available
        // to the winding refinement and the local derivative.
        let first = weight.iter().position(|&x| x != 0.).unwrap();
        let last = weight.iter().rposition(|&x| x != 0.).unwrap();
        let support = first..last + 1;
        assert!(support.contains(&super::ANCHOR));
        // Convert each knot back to wall time, then advance it by the
        // tap's offset from the common 48-frame reference. Reversing the
        // route changes this sign. Limit each look-up to the local ring.
        const {
            assert!(STRIDE * TAPS <= (u16::MAX as usize) + 1);
        }
        let mut shifts = Vec::with_capacity(2 * (intervals + 1) * TAPS);
        let mut rows = Vec::with_capacity(2 * (intervals + 1));
        for sign in [1., -1.] {
            for k in 0..=intervals {
                let t = inverse_mix(k as f64 / intervals as f64);
                let (mut first, mut last) = (intervals, 0);
                // On return to the direct path, the long final interval
                // of the bilateral fade must anticipate the bus tail.
                // Keep earlier intervals and the stationary endpoints fixed.
                let advance = if intervals == super::BILATERAL_INTERVALS && sign < 0. && k == 1 {
                    1.75
                } else {
                    1.
                };
                for lag in 0..TAPS {
                    let query =
                        mix(t + sign * advance * (lag as f64 - REFERENCE_DELAY as f64)
                            / FADE as f64);
                    let u =
                        (query * intervals as f64 - k as f64).clamp(-(SHIFT as f64), SHIFT as f64);
                    let at = (k as f64 + u).clamp(0., intervals as f64);
                    let left = (at as usize).min(intervals - 1);
                    let blend = (at - left as f64) as f32;
                    let right = left + usize::from(blend != 0.);
                    first = first.min(left);
                    last = last.max(right);
                    let address = |row| ((row % STRIDE) * TAPS + lag) as u16;
                    shifts.push(Selection {
                        left: address(left),
                        right: address(right),
                        blend,
                        difference: (u / intervals as f64) as f32,
                    });
                }
                // Prepare exactly the rows touched by this shift table.
                assert!(last - first < STRIDE);
                rows.push(first..=last);
            }
        }
        let even = Basis::new(false);
        let odd = Basis::new(true);
        let shared = intervals == super::SINGLE_INTERVALS;
        let boundary = shared.then(|| Boundary::new(&even, &odd, 28., 72.));
        let steepness = if shared { 0.004_f32 } else { 0.008 };
        Self {
            guard_band: shared.then(|| [GuardBand::new(&even, false), GuardBand::new(&odd, true)]),
            terminal: super::terminal::Plan::new(intervals),
            guard: {
                let mut tmp = [[0.; HALF]; 2];
                super::guard::Plan::new(intervals, |h| Self::reject(&even, &odd, h, &mut tmp))
            },
            boundary,
            radius: std::array::from_fn(|k| (-steepness * (k as f32 - 42.)).exp_m1()),
            intervals,
            forward,
            inverse,
            even,
            odd,
            weight,
            support,
            rows,
            shifts,
            rotations: (0..=LUT)
                .map(|i| C::from_polar(1., std::f32::consts::TAU * (i % LUT) as f32 / LUT as f32))
                .collect(),
        }
    }
    #[inline(never)]
    fn reject(e: &Basis, o: &Basis, x: &mut [f32; TAPS], tmp: &mut [[f32; HALF]; 2]) {
        let [a, b] = tmp;
        for i in 0..HALF {
            a[i] = 0.5 * (x[i] + x[TAPS - 1 - i]);
            b[i] = 0.5 * (x[i] - x[TAPS - 1 - i]);
        }
        for (axis, buf) in [(e, &mut *a), (o, &mut *b)] {
            let mut coeffs = [0.; NUM_LF / 2];
            axis.analyze(buf, &mut coeffs);
            for g in &mut coeffs {
                *g = -*g;
            }
            axis.accumulate(buf, &coeffs);
            Basis::polish(buf, &axis.modes[0]);
        }
        for i in 0..HALF {
            x[i] = a[i] + b[i];
            x[TAPS - 1 - i] = a[i] - b[i];
        }
    }
    // Keep the endpoint prototype unchanged. The first angular knot
    // anchors the direct endpoint and has its own terminal constraints.
    #[inline(never)]
    pub(super) fn limit_guard(
        &self,
        output: &mut [f32],
        original: &[f32; TAPS],
        tmp: &mut [[f32; HALF]; 2],
    ) {
        let Some([even, odd]) = &self.guard_band else {
            return;
        };
        let [a, b] = tmp;
        for i in 0..HALF {
            let left = output[i] - original[i];
            let right = output[TAPS - 1 - i] - original[TAPS - 1 - i];
            a[i] = (left + right) * 0.5;
            b[i] = (left - right) * 0.5;
        }
        even.apply(a);
        odd.apply(b);
        Basis::polish(a, &self.even.modes[0]);
        Basis::polish(b, &self.odd.modes[0]);
        for i in 0..HALF {
            output[i] = original[i] + (a[i] + b[i]);
            output[TAPS - 1 - i] = original[TAPS - 1 - i] + (a[i] - b[i]);
        }
    }
    pub(super) fn reject_low(&self, x: &mut [f32; TAPS], tmp: &mut [[f32; HALF]; 2]) {
        Self::reject(&self.even, &self.odd, x, tmp);
    }
    #[inline(never)]
    pub(super) fn project(&self, x: &mut [f32], work: &mut [[f32; HALF]; 2]) {
        let (early, late) = x[..TAPS].split_at_mut(HALF);
        let [even, odd] = work;
        // Bilateral phase prealignment keeps the response compact.
        // With unit support weight the Woodbury solve is diagonal.
        let Some(boundary) = &self.boundary else {
            for i in 0..HALF {
                even[i] = 0.5 * (early[i] + late[HALF - 1 - i]);
                odd[i] = 0.5 * (early[i] - late[HALF - 1 - i]);
            }
            self.even.apply_diagonal(even);
            self.odd.apply_diagonal(odd);
            for i in 0..HALF {
                early[i] = even[i] + odd[i];
                late[HALF - 1 - i] = even[i] - odd[i];
            }
            return;
        };
        for i in 0..HALF {
            let a = early[i] * boundary.mask[i];
            let b = late[HALF - 1 - i] * boundary.mask[TAPS - 1 - i];
            even[i] = 0.5 * (a + b);
            odd[i] = 0.5 * (a - b);
        }
        let split = self.even.modes.len();
        let mut dots = [0.; AXES];
        let mut gains = [0.; AXES];
        self.even.analyze(even, &mut dots);
        self.odd.analyze(odd, &mut dots[split..]);
        boundary.solve(&dots, &mut gains);
        even.fill(0.);
        odd.fill(0.);
        self.even.accumulate(even, &gains);
        self.odd.accumulate(odd, &gains[split..]);
        for i in 0..HALF {
            let a = boundary.mask[i] * (early[i] + (even[i] + odd[i]));
            let b = boundary.mask[TAPS - 1 - i] * (late[HALF - 1 - i] + (even[i] - odd[i]));
            even[i] = 0.5 * (a + b);
            odd[i] = 0.5 * (a - b);
        }
        // Remove the last f32 roundoff in the two transport moments.
        Basis::polish(even, &self.even.modes[0]);
        Basis::polish(odd, &self.odd.modes[0]);
        for i in 0..HALF {
            early[i] = even[i] + odd[i];
            late[HALF - 1 - i] = even[i] - odd[i];
        }
    }
}
