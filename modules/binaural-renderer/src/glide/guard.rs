//! A compact, time-varying pressure guard above the LF passband.
//! Each observed tap uses the fade weight at its emission time. The
//! look-ahead concerns only deterministic filters, never source samples.
use super::{
    Bin, C, FADE, FFT, SAMPLE_RATE_HZ, SINGLE_INTERVALS, TAPS, Work, ZERO, design::Design,
    magnitude, mix,
};
use crate::direct_path::REFERENCE_DELAY;
use std::f64::consts::TAU;

// The outgoing direct kernel is shorter than the outgoing HOA bus.
// Keep a corresponding local history of their unmodified prototypes.
// The one later prototype models arrivals before the reference delay.
const DIRECT: usize = 2;
const BUS: usize = 4;
const AHEAD: usize = 1;
const ROWS: usize = BUS + 1 + AHEAD;
const _: () = assert!(DIRECT <= BUS && ROWS * TAPS <= u16::MAX as usize);

fn context(k: usize, end: usize, reverse: bool) -> std::ops::RangeInclusive<usize> {
    let earlier = if reverse { AHEAD } else { DIRECT };
    let later = if reverse { BUS } else { AHEAD };
    k.saturating_sub(earlier)..=end.min(k + later)
}

const CHECKS: usize = 5;
const OBSERVATIONS: usize = CHECKS + 2;
const FIRST_HZ: usize = 2000;
const LAST_HZ: usize = 3500;
// Check the 8 ms response on a 40 ms DFT grid. The fivefold
// oversampling resolves narrow notches between ordinary 20 ms bins.
const STEP_HZ: usize = 25;
const COUNT: usize = 1 + (LAST_HZ - FIRST_HZ) / STEP_HZ;
// A narrow cancellation can fall between adjacent checks. Keep the
// coarse quadratures and refine at most three cells per handoff end.
const SUB: usize = 5;
const CELLS: usize = 3;
const EXTRA: usize = CELLS * (SUB - 1);
const FINE: usize = (COUNT - 1) * SUB + 1;
type Impulse = [f32; TAPS];

struct Wave {
    hz: usize,
    re: Impulse,
    im: Impulse,
    left: usize,
    lower: C,
    upper: C,
}

impl Wave {
    fn new(hz: usize) -> Self {
        let freq = hz as f64 / f64::from(SAMPLE_RATE_HZ);
        let pos = freq * FFT as f64;
        let left = pos.floor() as usize;
        let coeff = |v: f64| {
            C::from_polar(
                (1. - v.abs()) as f32,
                (TAU * (REFERENCE_DELAY as f64) * v / FFT as f64) as f32,
            )
        };
        Self {
            hz,
            re: std::array::from_fn(|i| (TAU * freq * i as f64).cos() as f32),
            im: std::array::from_fn(|i| -(TAU * freq * i as f64).sin() as f32),
            left,
            lower: coeff(left as f64 - pos),
            upper: coeff(left as f64 + 1. - pos),
        }
    }

    #[inline(never)]
    fn pressure(&self, impulse: &Impulse) -> C {
        let mut re = [0.; 8];
        let mut im = [0.; 8];
        for ((tap, a), b) in impulse
            .as_chunks::<8>()
            .0
            .iter()
            .zip(self.re.as_chunks::<8>().0)
            .zip(self.im.as_chunks::<8>().0)
        {
            for lane in 0..8 {
                re[lane] += tap[lane] * a[lane];
                im[lane] += tap[lane] * b[lane];
            }
        }
        let sum = |[a, b, c, d, e, f, g, h]: [f32; 8]| ((a + e) + (b + f)) + ((c + g) + (d + h));
        C::new(sum(re), sum(im))
    }
}

struct Observation {
    ratio: f32,
    weights: Impulse,
    taps: Vec<(u16, u16, f32, f32)>,
    shape: Impulse,
    gains: Vec<QuadratureInverse>,
}

// Rows map desired real/imaginary pressure to cosine and sine gains.
// The time window and the low-frequency projection do not commute, so
// the off-diagonal terms are generally different.
#[derive(Clone, Copy)]
struct QuadratureInverse([[f32; 2]; 2]);

impl QuadratureInverse {
    fn apply(self, target: C) -> [f32; 2] {
        self.0.map(|[a, b]| a * target.re + b * target.im)
    }
}

fn matrix(
    w: &Wave,
    weights: &Impulse,
    shape: &Impulse,
    reject: &mut impl FnMut(&mut Impulse),
) -> QuadratureInverse {
    // Estimate the response of the two LF-null quadratures after temporal
    // interpolation. Only the inverse matrices are kept in the shared plan.
    let mut sample = |v: &Impulse| {
        let mut h = std::array::from_fn(|i| v[i] * shape[i]);
        reject(&mut h);
        for (x, y) in h.iter_mut().zip(weights) {
            *x *= y;
        }
        let r = w.pressure(&h);
        (f64::from(r.re), f64::from(r.im))
    };
    let (a, c) = sample(&w.re);
    let (b, d) = sample(&w.im);
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() < 1e-16 {
        return QuadratureInverse([[0.; 2]; 2]);
    }
    QuadratureInverse([[d, -b], [-c, a]].map(|row| row.map(|v| (v / det) as f32)))
}

struct Endpoint {
    weights: Vec<f32>,
    window: Vec<f32>,
    start: usize,
}

impl Endpoint {
    fn new(intervals: usize, early: bool) -> Self {
        let weights: Vec<_> = (0..TAPS)
            .map(|i| {
                // The direct lobe leaves the first interval one reference
                // delay before most of the scattered arrivals. Probe the
                // first 1 ms window there and the late tail at half a kernel.
                let t = if early {
                    (REFERENCE_DELAY + REFERENCE_DELAY / 2) as f64 - i as f64
                } else {
                    i as f64 - (REFERENCE_DELAY + TAPS / 2) as f64
                };
                let weight = mix(t / FADE as f64) * intervals as f64;
                assert!(weight <= 1.);
                weight as f32
            })
            .collect();
        let len = TAPS / 4;
        let start = if early { 0 } else { TAPS - len };
        let mut window: Vec<_> = (0..len)
            .map(|i| (1. - (TAU * i as f64 / len as f64).cos()) as f32)
            .collect();
        let gain = window
            .iter()
            .zip(&weights[start..])
            .map(|(w, t)| w * t)
            .sum::<f32>();
        assert!(gain > 0.);
        for w in &mut window {
            *w *= 2. / gain;
        }
        Self {
            weights,
            window,
            start,
        }
    }
}

pub(super) struct Plan {
    waves: &'static [Wave],
    points: Vec<Vec<Observation>>,
    pub(super) tail_bus: Option<super::crossover::Plan>,
    tail: Endpoint,
    onset: Endpoint,
}

impl Plan {
    pub(super) fn new(intervals: usize, mut reject: impl FnMut(&mut Impulse)) -> Self {
        const {
            assert!(TAPS.is_multiple_of(8));
        }
        // The grid is independent of the decoder and the knot count.
        // Build it on the control thread once for both decoder plans.
        static GRID: std::sync::OnceLock<Vec<Wave>> = std::sync::OnceLock::new();
        let waves = GRID.get_or_init(|| {
            (0..FINE)
                .map(|i| Wave::new(FIRST_HZ + i * STEP_HZ / SUB))
                .collect()
        });
        let mut points = Vec::new();
        // The shared HOA response has a longer tail. Centre its
        // correction farther inside the filter to reduce edge energy
        // leaking into deep, narrow upper-band notches.
        let centre = if intervals == SINGLE_INTERVALS {
            3 * REFERENCE_DELAY
        } else {
            REFERENCE_DELAY
        };
        let window: [f64; TAPS] =
            std::array::from_fn(|i| (-((i as f64 - centre as f64) / 180.).powi(2)).exp());
        for reverse in [false, true] {
            let sign = if reverse { -1. } else { 1. };
            for k in 1..intervals {
                let (lo, hi) = context(k, intervals, reverse).into_inner();
                let mut list = Vec::new();
                let mut add = |u: f64, t: f64| {
                    let mut weights = [0.; TAPS];
                    let mut taps = Vec::with_capacity(TAPS);
                    for (i, weight) in weights.iter_mut().enumerate() {
                        let r = mix(t + sign * (REFERENCE_DELAY as f64 - i as f64) / FADE as f64);
                        let at = r * intervals as f64;
                        let j = (at as usize).min(intervals - 1);
                        let row = |j: usize| ((j.clamp(lo, hi) % ROWS) * TAPS + i) as u16;
                        taps.push((row(j), row(j + 1), (at - j as f64) as f32, r as f32));
                        *weight = (1. - (at - k as f64).abs()).max(0.) as f32;
                    }
                    if weights.iter().any(|&w| w > 1e-7) {
                        // Weight the correction by the contribution of this knot.
                        // Earlier and later arrivals have their own coefficients.
                        let shape = std::array::from_fn(|i| weights[i] * window[i] as f32);
                        let gains = waves
                            .iter()
                            .step_by(SUB)
                            .map(|v| matrix(v, &weights, &shape, &mut reject))
                            .collect();
                        list.push(Observation {
                            ratio: u as f32,
                            weights,
                            taps,
                            shape,
                            gains,
                        });
                    }
                };
                let centre = k as f64 / intervals as f64;
                add(centre, super::design::inverse_mix(centre));
                if k == 1 || k + 1 == intervals {
                    for j in 1..=CHECKS {
                        let r = 0.5_f64.powi(j as i32) / intervals as f64;
                        let u = if k == 1 { r } else { 1. - r };
                        add(u, super::design::inverse_mix(u));
                    }
                    if k == 1 { add(0., 0.) } else { add(1., 1.) }
                }
                points.push(list);
            }
        }
        Self {
            waves,
            points,
            tail_bus: (intervals == super::BILATERAL_INTERVALS).then(super::crossover::Plan::new),
            tail: Endpoint::new(intervals, false),
            onset: Endpoint::new(intervals, true),
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Reading {
    point: usize,
    wave: usize,
    pressure: C,
    direction: C,
    target: f32,
    lo: f32,
}

pub(super) struct Scratch {
    impulse: Box<Impulse>,
    pub(super) residual: Box<Impulse>,
    finer: Vec<Band>,
    directions: Vec<C>,
    state: Vec<Reading>,
}
impl Scratch {
    pub(super) fn new() -> Self {
        Self {
            impulse: Box::new([0.; TAPS]),
            residual: Box::new([0.; TAPS]),
            finer: vec![Band::default(); EXTRA],
            directions: vec![ZERO; COUNT + EXTRA],
            state: vec![Reading::default(); OBSERVATIONS * (COUNT + EXTRA)],
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Band {
    wave: usize,
    a: C,
    b: C,
    start: f32,
    slope: f32,
    lo: f32,
}

pub(super) struct Guard {
    pub(super) direct: Box<Impulse>,
    // Each quadrature contributes at most one candidate. Fixed storage
    // keeps even a cold allocator branch out of the render call graph.
    bands: Box<[Band; COUNT]>,
    count: usize,

    narrow: [u64; 2],
    maximum: f32,
    // Flags are determined solely by the two stationary responses.
    joint: bool,
    bus_seed: f32,
    retreat: f32,
    crossover: [u64; 2],
    slots: Vec<Impulse>,
    valid: [usize; ROWS],
    reverse: bool,
}
impl Guard {
    pub(super) fn new() -> Self {
        Self {
            direct: Box::new([0.; TAPS]),
            bands: Box::new([Band::default(); COUNT]),
            count: 0,
            narrow: [0; 2],
            maximum: 0.,
            joint: false,
            bus_seed: 0.,
            retreat: 0.,
            crossover: [0; 2],
            slots: vec![[0.; TAPS]; ROWS],
            valid: [usize::MAX; ROWS],
            reverse: false,
        }
    }
    pub(super) fn clear(&mut self) {
        self.count = 0;
        self.narrow = [0; 2];
        self.crossover = [0; 2];
        self.joint = false;
        self.retreat = 0.;
        self.bus_seed = 0.;
        self.valid.fill(usize::MAX);
    }
    #[inline(never)]
    pub(super) fn start(
        &mut self,
        plan: &Design,
        a: &[f32],
        b: &[f32],
        scratch: &mut Scratch,
        source: &[Bin],
    ) {
        self.clear();
        let pad = |x: &mut Impulse, src: &[f32]| {
            let n = src.len().min(TAPS);
            x[..n].copy_from_slice(&src[..n]);
            x[n..].fill(0.);
        };
        pad(&mut self.direct, a);
        pad(&mut scratch.impulse, b);
        let rms = (0.5
            * self
                .direct
                .iter()
                .zip(scratch.impulse.iter())
                .map(|(u, v)| u * u + v * v)
                .sum::<f32>())
        .sqrt();
        if rms < 1e-12 || !rms.is_finite() {
            return;
        }
        self.maximum = rms / 12.;
        let mut best = f32::INFINITY;
        let mut joint = f32::INFINITY;
        let shared = plan.intervals == SINGLE_INTERVALS;
        for (index, v) in plan.guard.waves.iter().enumerate().step_by(SUB) {
            // Reuse the already-transformed endpoints. Compute the exact
            // off-bin pressure only beside a potential notch or inversion.
            let risk = |q: &Bin| {
                let x = q.direct.norm_sqr();
                let y = q.bus.norm_sqr();
                x.min(y) < 0.16 * rms * rms
                    || x.max(y) < 0.81 * rms * rms
                    || (v.hz <= 2250 && (q.direct * q.bus.conj()).re < 0.55 * (x * y).sqrt())
            };
            let first = &source[v.left];
            let (a, b) = if v.upper == ZERO {
                (first.direct, first.bus)
            } else if risk(first) || risk(&source[v.left + 1]) {
                (v.pressure(&self.direct), v.pressure(&scratch.impulse))
            } else {
                continue;
            };
            let x = magnitude(a);
            let y = magnitude(b);
            let lo = x.min(y);
            let hi = x.max(y);
            if !shared && v.hz <= FIRST_HZ + 2 * STEP_HZ {
                joint = joint.min(hi);
                if y < best {
                    best = y;
                    self.bus_seed = v.hz as f32;
                }
            }
            if lo < 1e-10 * rms {
                continue;
            }
            if lo < 0.30 * rms
                || hi < 0.75 * rms
                || (v.hz <= 2250 && (a * b.conj()).re < 0.4 * x * y)
            {
                self.bands[self.count] = Band {
                    wave: index,
                    a,
                    b,
                    start: x,
                    slope: y - x,
                    lo,
                };
                self.count += 1;
            }
        }
        // When both endpoints are weak, the minimum can approach
        // either end of the handoff. Probe both branches. Ease the
        // mid-fade bridge only for simultaneous deep nulls, keeping
        // both steady endpoints and the protected low band intact.
        self.joint = joint < 0.125 * rms;
        if self.joint {
            self.retreat = (2. - 32. * joint / rms).clamp(0., 1.).powi(2);
        }
        // Remove the common delay. A chord close to the origin relative
        // to both its length and the broadband level signals a deep zero.
        // Allow a small extension beyond the cell for curvature.
        const {
            assert!(COUNT - 1 <= u64::BITS as usize && STEP_HZ.is_multiple_of(SUB));
        }
        let rot = plan.cis((STEP_HZ * REFERENCE_DELAY) as f32 / SAMPLE_RATE_HZ as f32);
        for pair in self.bands[..self.count].windows(2) {
            let (p, q) = (pair[0], pair[1]);
            if q.wave != p.wave + SUB {
                continue;
            }
            for (end, (seen, (a, b))) in self
                .narrow
                .iter_mut()
                .zip([(p.a, q.a), (p.b, q.b)])
                .enumerate()
            {
                let low = a.norm_sqr().min(b.norm_sqr());
                if self.joint && p.wave < 3 * SUB && low < (0.15 * rms).powi(2) {
                    self.crossover[end] |= 1 << (p.wave / SUB);
                }
                if low >= (0.065 * rms).powi(2) {
                    continue;
                }
                let tangent = b * rot - a;
                let power = tangent.norm_sqr();
                if power < 1.8 * 1.8 * low {
                    continue;
                }
                let t = -(a.conj() * tangent).re / power.max(1e-30);
                if (-0.1..=1.1).contains(&t) && (a + t * tangent).norm_sqr() < (0.03 * rms).powi(2)
                {
                    // Late bus arrivals need the extra constraint only
                    // when the residual phase advances through the null.
                    // Test a short chord, since curvature can invert its
                    // apparent sign on the coarse grid.
                    if end == 1 {
                        let slot = (t * SUB as f32).clamp(0., (SUB - 1) as f32) as usize;
                        let probe = |offset: usize| {
                            plan.guard.waves[p.wave + offset].pressure(&scratch.impulse)
                        };
                        let step = plan
                            .cis((STEP_HZ / SUB * REFERENCE_DELAY) as f32 / SAMPLE_RATE_HZ as f32);
                        if (probe(slot).conj() * probe(slot + 1) * step).im <= 0. {
                            continue;
                        }
                    }
                    *seen |= 1 << (p.wave / SUB);
                }
            }
        }
    }

    #[inline(never)]
    fn refine(&self, plan: &Plan, delta: &Impulse, mut cells: u64, out: &mut [Band]) -> usize {
        let mut len = 0;
        for _ in 0..CELLS {
            if cells == 0 {
                break;
            }
            let first = cells.trailing_zeros() as usize * SUB;
            cells &= cells - 1;
            for wave in first + 1..first + SUB {
                let probe = &plan.waves[wave];
                let a = probe.pressure(&self.direct);
                let b = a + probe.pressure(delta);
                let start = magnitude(a);
                let end = magnitude(b);
                let lo = start.min(end);
                if lo > 1e-9 * self.maximum {
                    out[len] = Band {
                        wave,
                        a,
                        b,
                        start,
                        slope: end - start,
                        lo,
                    };
                    len += 1;
                }
            }
        }
        len
    }
    // A near-unit-circle zero may turn by almost half a cycle in
    // less than one refined interval. The time probes use only the
    // single segment adjacent to the stationary response.
    #[inline(never)]
    fn settle_endpoint(
        &self,
        plan: &Design,
        early: bool,
        finer: &[Band],
        delta: &Impulse,
        output: &mut [f32],
        correction: &mut Impulse,
    ) -> bool {
        const STEP: f32 = (STEP_HZ / SUB) as f32;
        const SLOPE: f32 = 0.25;
        let step = STEP / SAMPLE_RATE_HZ as f32;
        let rot = plan.cis(step * REFERENCE_DELAY as f32);
        let direct = early || self.reverse;
        let endpoint = if early {
            &plan.guard.onset
        } else {
            &plan.guard.tail
        };
        let sign = if direct { 1. } else { -1. };
        let inverse = sign / plan.intervals as f32;
        let pressure = |band: &Band| if direct { band.a } else { band.b };
        let mut changed = false;
        // A zero-pressure probe may be omitted during refinement.
        // Never let a missing probe merge adjacent cells or drop the
        // remaining valid observations from the final cell.
        for cell in finer.chunk_by(|a, b| a.wave / SUB == b.wave / SUB) {
            let q = cell
                .iter()
                .min_by(|x, y| pressure(x).norm_sqr().total_cmp(&pressure(y).norm_sqr()))
                .unwrap();
            let at = |i: usize| {
                let probe = &plan.guard.waves[i];
                let a = probe.pressure(&self.direct);
                if direct { a } else { a + probe.pressure(delta) }
            };
            let z = pressure(q);
            let l = at(q.wave - 1) * rot.conj();
            let r = at(q.wave + 1) * rot;
            let tangent = (r - l) * 0.5;
            let curve = (r + l) * 0.5 - z;
            let mut t = 0.;
            let eval = |u: f32| z + u * (tangent + curve * u);
            for _ in 0..2 {
                let d = tangent + curve * (2. * t);
                t -= (eval(t).conj() * d).re / d.norm_sqr().max(1e-25);
            }
            let minimum = eval(t);
            let d = tangent + curve * (2. * t);
            // A short early window has broader spectral support. Reserve
            // it for widths below 1/20 of an already refined interval.
            let width = if early { 0.05_f32 } else { 0.20 };
            if t.abs() > 0.6
                || minimum.norm_sqr() > width.powi(2) * d.norm_sqr()
                || minimum.norm_sqr() < 1e-24
            {
                continue;
            }
            let normal =
                minimum / magnitude(minimum) * plan.cis(-step * t * REFERENCE_DELAY as f32);
            let cycles = plan.guard.waves[q.wave].hz as f32 / SAMPLE_RATE_HZ as f32 + t * step;
            let advance = plan.cis(-cycles);
            let mut wave = normal.conj();
            let mut drift = ZERO;
            for (i, &a) in endpoint.weights.iter().enumerate() {
                if a > 0. {
                    drift += wave * (a * (output[i] + inverse * delta[i]));
                }
                wave *= advance;
            }
            let side = drift.im.abs();
            if side <= SLOPE * drift.re {
                continue;
            }
            let along = ((drift.re + SLOPE * side) / (1. + SLOPE * SLOPE)).max(0.);
            let shift = C::new(along, (along * SLOPE).copysign(drift.im)) - drift;
            if !changed {
                correction.fill(0.);
            }
            let start = endpoint.start;
            wave = normal.conj() * plan.cis(-cycles * start as f32);
            for (out, &a) in correction[start..].iter_mut().zip(&endpoint.window) {
                *out += (wave.conj() * shift).re * a;
                wave *= advance;
            }
            changed = true;
        }
        changed
    }

    pub(super) fn bus_probe(&self) -> Option<(f32, f32)> {
        self.joint.then_some((self.bus_seed, self.maximum))
    }

    pub(super) fn active(&self) -> bool {
        self.count != 0
    }
    pub(super) fn range(
        &mut self,
        k: usize,
        end: usize,
        reverse: bool,
    ) -> std::ops::RangeInclusive<usize> {
        if self.reverse != reverse {
            self.valid.fill(usize::MAX);
            self.reverse = reverse;
        }
        context(k, end, reverse)
    }
    pub(super) fn missing(&self, k: usize) -> bool {
        self.valid[k % ROWS] != k
    }
    pub(super) fn store(&mut self, k: usize, taps: &[f32]) {
        self.valid[k % ROWS] = k;
        self.slots[k % ROWS].copy_from_slice(&taps[..TAPS]);
    }

    #[inline(never)]
    pub(super) fn lift(
        &self,
        plan: &Design,
        w: &mut Work,
        k: usize,
        source: &[Bin],
        ease: f32,
        delta: &[f32],
    ) {
        let work = &mut w.guard;
        let slot = k % ROWS;
        // Never feed a corrected kernel back into its neighbours. A pose,
        // route and knot must produce the same impulse after silence,
        // a jump over several intervals, or a different request order.
        let output = &mut w.time[..TAPS];
        output.copy_from_slice(&self.slots[slot]);
        let n = plan.intervals;
        let shared = n == SINGLE_INTERVALS;
        let j = usize::from(self.reverse) * (n - 1) + k - 1;
        let points = &plan.guard.points[j];
        let u = k as f32 / n as f32;
        let arc = 0.13 * (1. + (-u / 0.055).exp() + ((u - 1.) / 0.055).exp());
        let env = 4. * u * (1. - u);
        let position = u + ease * u * (1. - u) * (2. * u - 1.);
        let ideal = |q: &Bin| {
            let g = (1. - u) * q.amplitude[0] + u * q.amplitude[1];
            let dir = q.axis * plan.cis(position * (q.phase - env * q.detail));
            dir * (g * (1. + 0.08 * env + arc * q.droop) + env * q.lift)
        };
        // The incoming branch has little authority far from its own
        // endpoint. On the low crossover the transition band also limits
        // the quadrature, so steer a few adjacent knots together.
        let cells = self.narrow[usize::from(!self.reverse)];
        const EDGE: usize = SAMPLE_RATE_HZ as usize / TAPS / STEP_HZ;
        let near = self.reverse && cells & ((1 << EDGE) - 1) != 0;
        let distance = if self.reverse { k } else { n - k };
        let mut edge = near && distance <= 6;
        let mut cells = if edge || (!near && distance <= n / 4) {
            cells
        } else {
            0
        };
        let active = self.crossover[usize::from(k > n / 2)];
        if active != 0 {
            cells |= active;
            edge = if self.reverse { k <= 4 } else { k + 1 == n };
        }
        let extra = if cells != 0 {
            self.refine(
                &plan.guard,
                delta.first_chunk().unwrap(),
                cells,
                &mut work.finer,
            )
        } else {
            0
        };
        let threshold = if edge { 0.35 * 12. * self.maximum } else { 0. };
        let bands = self.bands[..self.count].iter().chain(&work.finer[..extra]);
        for (entry, out) in bands.clone().zip(&mut work.directions) {
            let w = &plan.guard.waves[entry.wave];
            *out = ideal(&source[w.left]) * w.lower + ideal(&source[w.left + 1]) * w.upper;
        }
        let mut len = 0;
        let rows = self.slots.as_flattened();
        let blend = if shared { 0.35 } else { 0.24 };
        let margin = if shared { 0.98 } else { 0.96 };
        // Adjacent corrections overlap in arrival time. Relax the
        // interior update while preserving full endpoint authority.
        let relaxation = if k == 1 || k + 1 == n {
            1.
        } else if edge {
            0.60
        } else {
            // Near equal weights, several guard updates can fill the
            // same ERB at once. Taper the correction there, leaving
            // the endpoint and narrow-edge solves at full authority.
            0.75 * (1. - 0.5 * env * env)
        };
        let unit = |q: C| q / magnitude(q).max(1e-16);
        for (point, sample) in points.iter().enumerate() {
            let mut ready = false;
            let left = (1. - sample.ratio * n as f32).max(0.);
            let right = (1. - (1. - sample.ratio) * n as f32).max(0.);
            // A narrow zero between analysis bins can rotate the bilateral
            // target away from the measured endpoint. Anchor the angular
            // constraint at each end, leaving its mid-fade arc intact.
            let start = (1. - sample.ratio).powi(8);
            let end = sample.ratio.powi(8);
            for (band, &d) in bands.clone().zip(&work.directions) {
                // Subinterval checks matter only for a weak endpoint.
                if point > 0 {
                    let tail = if k == 1 {
                        band.start
                    } else {
                        band.start + band.slope
                    };
                    let head = if k == 1 {
                        band.start + band.slope
                    } else {
                        band.start
                    };
                    if tail > 0.085 * head && tail >= threshold {
                        continue;
                    }
                }
                if !ready {
                    for (i, &(a, b, v, t)) in sample.taps.iter().enumerate() {
                        let x = rows[usize::from(a)];
                        let y = rows[usize::from(b)];
                        work.impulse[i] = self.direct[i] + t * delta[i] + x + (y - x) * v;
                    }
                    ready = true;
                }
                let wave = band.wave;
                let pressure = plan.guard.waves[wave].pressure(&work.impulse);
                let direction = unit(d * (1. - left - right) + band.a * left + band.b * right);
                let direction = if shared {
                    direction
                } else {
                    unit(direction * (1. - start - end) + unit(band.a) * start + unit(band.b) * end)
                };
                // At the crossover, a weak direct response can turn by
                // half a cycle inside one cell, even when both ends are
                // quiet. Fade its true phase into the ordinary arc.
                let follow = active == 0 || (self.reverse && band.wave <= 3 * SUB);
                let direction = if follow && band.start < threshold {
                    let depth = if active == 0 { 6. } else { 4. };
                    let w = 1. - (k - 1) as f32 / depth;
                    unit(direction * (1. - w) + unit(band.a) * w)
                } else {
                    direction
                };
                let target =
                    margin * band.lo + blend * (band.start + sample.ratio * band.slope - band.lo);
                work.state[len] = Reading {
                    point,
                    wave,
                    pressure,
                    direction,
                    target,
                    lo: band.lo,
                };
                len += 1;
            }
        }
        let mut changed = false;
        let readings = &mut work.state[..len];
        // The joint crossover already probes the narrow cells at every
        // interior knot. Reserve the longer solve for an isolated return.
        let rounds = if edge && self.reverse && !self.joint {
            16
        } else {
            6
        };
        for iteration in 0..rounds {
            let mut worst = 1e-5;
            let mut choice = 0;
            for (i, q) in readings.iter().enumerate() {
                let height = if shared && q.lo >= threshold {
                    magnitude(q.pressure)
                } else {
                    (q.pressure * q.direction.conj()).re
                };
                let error = (q.target - height) / q.lo;
                if error > worst {
                    worst = error;
                    choice = i;
                }
            }
            if worst <= 1e-5 {
                break;
            }
            let q = readings[choice];
            let direction = if shared && q.lo >= threshold {
                unit(q.pressure * 0.65 + q.direction * (0.35 * q.target))
            } else {
                q.direction
            };
            let target = direction * (1.1 * worst * q.lo);
            let observation = &points[q.point];
            // Quadrature normalization varies smoothly over one check interval.
            let i = q.wave / SUB;
            let mut gain = observation.gains[i].apply(target);
            if !q.wave.is_multiple_of(SUB) {
                let r = observation.gains[i + 1].apply(target);
                let t = (q.wave % SUB) as f32 / SUB as f32;
                for j in 0..2 {
                    gain[j] += (r[j] - gain[j]) * t;
                }
            }
            let [re, im] = gain;
            let wave = &plan.guard.waves[q.wave];
            for (i, x) in work.residual.iter_mut().enumerate() {
                *x = (re * wave.re[i] + im * wave.im[i]) * observation.shape[i];
            }
            plan.reject_low(&mut work.residual, &mut w.tmp);
            let norm = work.residual.iter().map(|x| x * x).sum::<f32>().sqrt();
            if !norm.is_finite() || norm == 0. {
                break;
            }
            let limit = (self.maximum / norm).min(1.);
            for (x, y) in output.iter_mut().zip(work.residual.iter_mut()) {
                *y *= limit;
                *x += relaxation * *y;
            }
            changed = true;
            if iteration + 1 == rounds {
                break;
            }
            let mut previous = usize::MAX;
            for r in readings.iter_mut() {
                if r.point != previous {
                    let sample = &points[r.point];
                    for (i, x) in work.impulse.iter_mut().enumerate() {
                        *x = sample.weights[i] * work.residual[i];
                    }
                    previous = r.point;
                }
                r.pressure += plan.guard.waves[r.wave].pressure(&work.impulse);
            }
        }
        if self.retreat > 0. {
            let scale = 1. - self.retreat * u * (1. - u);
            for x in &mut *output {
                *x *= scale;
            }
        }
        if changed && shared && (k > 1 || edge) {
            plan.limit_guard(output, &self.slots[slot], &mut w.tmp);
        }
        let early = shared && !self.reverse && k == 1 && self.narrow[0] != 0;
        let count = if early {
            self.refine(
                &plan.guard,
                delta.first_chunk().unwrap(),
                self.narrow[0],
                &mut work.finer,
            )
        } else if distance == 1 {
            extra
        } else {
            0
        };
        if count != 0
            && self.settle_endpoint(
                plan,
                early,
                &work.finer[..count],
                delta.first_chunk().unwrap(),
                output,
                &mut work.residual,
            )
        {
            plan.reject_low(&mut work.residual, &mut w.tmp);
            let norm = work.residual.iter().map(|x| x * x).sum::<f32>().sqrt();
            if norm.is_finite() && norm > 0. {
                let scale = (self.maximum / norm).min(1.);
                for (y, x) in output.iter_mut().zip(work.residual.iter()) {
                    *y += scale * x;
                }
            }
        }
    }
}

#[test]
fn time_weighted_projection_reaches_both_quadratures() {
    // A tilted time envelope and projection onto a two-tap difference
    // deliberately yield a nonsymmetric response. Check the end pressure
    // against the requested complex value, without reading matrix entries.
    let wave = Wave::new(2650);
    let weights = std::array::from_fn(|i| if i.is_multiple_of(2) { 0.2 } else { 0.9 });
    let shape = std::array::from_fn(|i| weights[i] * (1. - i as f32 / TAPS as f32));
    let mut project = |h: &mut Impulse| {
        for pair in h.as_chunks_mut::<2>().0 {
            let v = (pair[0] - pair[1]) * 0.5;
            *pair = [v, -v];
        }
    };
    let gains = matrix(&wave, &weights, &shape, &mut project);
    for goal in [C::new(1., 0.), C::new(0., 1.), C::new(-0.7, 0.2)] {
        let [a, b] = gains.apply(goal);
        let mut taps = std::array::from_fn(|i| (a * wave.re[i] + b * wave.im[i]) * shape[i]);
        project(&mut taps);
        for (x, &weight) in taps.iter_mut().zip(&weights) {
            *x *= weight;
        }
        assert!((wave.pressure(&taps) - goal).norm() < 1e-6);
    }
    let singular = matrix(&wave, &[0.; TAPS], &shape, &mut project);
    assert_eq!(singular.apply(C::new(1., 2.)), [0.; 2]);
}

#[test]
fn reciprocal_zeros_choose_opposite_bus_branches_and_clear_on_silence() {
    // Reflecting the same three taps leaves every stationary magnitude
    // unchanged. Only the phase of the incoming bus changes the decision.
    let plan = Design::new(super::BILATERAL_INTERVALS);
    let mut guard = Guard::new();
    let mut scratch = Scratch::new();
    let mut source = vec![Bin::default(); super::BINS];
    let radius = 0.99998_f32;
    let cell = 3;
    let hz = FIRST_HZ as f64 + (cell as f64 + 0.5) * STEP_HZ as f64;
    let omega = TAU * hz / f64::from(SAMPLE_RATE_HZ);
    let taps = [1., -2. * radius * omega.cos() as f32, radius * radius];
    let mut direct = [0.; TAPS];
    direct[REFERENCE_DELAY..REFERENCE_DELAY + 3].copy_from_slice(&taps);
    let mut bus = direct;
    for reflected in [false, true, false] {
        bus.copy_from_slice(&direct);
        if reflected {
            bus[REFERENCE_DELAY..REFERENCE_DELAY + 3].reverse();
        }
        for (k, q) in source.iter_mut().enumerate() {
            let pressure = |h: &Impulse| {
                let phase = -TAU * k as f64 / FFT as f64;
                (REFERENCE_DELAY..REFERENCE_DELAY + 3)
                    .map(|i| C::from_polar(h[i], (phase * i as f64) as f32))
                    .sum::<C>()
            };
            q.direct = pressure(&direct);
            q.bus = pressure(&bus);
        }
        guard.start(&plan, &direct, &bus, &mut scratch, &source);
        let bit = 1_u64 << cell;
        assert_eq!(guard.narrow[0] & bit, bit);
        assert_eq!(guard.narrow[1] & bit != 0, !reflected);
    }
    let silent = [0.; TAPS];
    guard.start(&plan, &silent, &silent, &mut scratch, &source);
    assert_eq!(guard.narrow, [0; 2]);
    assert!(!guard.active());
}
