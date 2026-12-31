//! A/B handoff for measured heads. The direct and HOA paths still receive
//! complementary input amplitudes. Only samples between the endpoints excite
//! this correction. Each input contributes its own interpolated impulse to a
//! ring so that changing a pose or retiring a slot cannot rewrite past tails.
mod crossover;
mod design;
mod guard;
mod settle;
mod terminal;
mod winding;

use crate::{
    SAMPLE_RATE_HZ,
    correction::Correction,
    direct_path::{MIN_DELAY, REFERENCE_DELAY, thiran},
    dvf::Dvf,
    hoa_bus::{
        BILATERAL_BASE, MAX_RADIUS, MIN_RADIUS, OrderPair, PREPARED_RADIUS, encode, prealignment,
    },
    hrtf::Kernel,
    routing::SpatialInput,
    shared_correction::MagCorrection,
};
use design::Design;
use realfft::num_complex::Complex32 as C;
use std::{
    f64::consts::FRAC_PI_2,
    sync::{Arc, OnceLock},
};

pub(crate) const TAPS: usize = 384;
const WIDTH: usize = 16;
const ANCHOR: usize = 2000 * FFT / SAMPLE_RATE_HZ as usize + 1;
const HALF: usize = TAPS / 2;
const FFT: usize = 768;
const BINS: usize = FFT / 2 + 1;
// Delays are restored in the bilateral encoder. A shared bus must also
// traverse the relative propagation phase, which can wrap many more times.
const BILATERAL_INTERVALS: usize = 16;
const SINGLE_INTERVALS: usize = 48;
const SHIFT: usize = 4;
const STRIDE: usize = (2 * SHIFT + 1).next_power_of_two();
pub(super) const FADE: usize = SAMPLE_RATE_HZ as usize * 60 / 1000;
type Pair = [f32; 2];
const ZERO: C = C::new(0., 0.);

/// Quintic angular interpolation has zero first and second derivatives
/// at both ends. Normalize the sine/cosine pair for a coherent input.
pub(super) fn mix(t: f64) -> f64 {
    if t >= 1. {
        return 1.;
    }
    let u = t.clamp(0., 1.);
    let (s, c) = (FRAC_PI_2 * (u * u * u * (10. + u * (-15. + 6. * u)))).sin_cos();
    s / (s + c)
}
#[derive(Default, Clone, Copy)]
struct Bin {
    direct: C,
    bus: C,
    amplitude: [f32; 2],
    axis: C,
    phase: f32,
    detail: f32,
    lift: f32,
    droop: f32,
}
pub(crate) struct Work {
    dispatch: nsp_vector::Dispatch,
    guard: guard::Scratch,
    settle: settle::Scratch,
    // Sequential overflow voices can borrow one pair of design caches.
    // Filter knots in flight and the PCM ring never leave their voice.
    spare: Box<[Ear]>,
    time: Vec<f32>,
    freq: Vec<C>,
    aux: Vec<C>,
    scratch: Vec<C>,
    tmp: Box<[[f32; HALF]; 2]>,
    direct: [Vec<f32>; 2],
    bus: [Vec<f32>; 2],
    centered: Vec<Pair>,
    // Per-call scratch for two adjacent stereo FIRs and both weighted
    // inputs. The per-voice input history always stays in Glide::pending.
    spectra: [Vec<C>; 4],
    weighted: [Vec<C>; 2],
    ready: [bool; 2],
    left: Vec<f32>,
}
impl Work {
    pub(super) fn new(model: &Model) -> Self {
        let plan = model.design;
        let n = plan
            .forward
            .get_scratch_len()
            .max(plan.inverse.get_scratch_len());
        Self {
            dispatch: nsp_vector::Dispatch::default(),
            guard: guard::Scratch::new(),
            settle: settle::Scratch::new(),
            spare: Box::new([Ear::new(), Ear::new()]),
            time: vec![0.; FFT],
            direct: std::array::from_fn(|_| vec![0.; TAPS]),
            bus: std::array::from_fn(|_| vec![0.; TAPS]),
            centered: vec![[0.; 2]; TAPS],
            spectra: std::array::from_fn(|_| vec![ZERO; BINS]),
            weighted: std::array::from_fn(|_| vec![ZERO; BINS]),
            ready: [false; 2],
            left: vec![0.; FFT],
            freq: vec![ZERO; BINS],
            aux: vec![ZERO; BINS],
            scratch: vec![ZERO; n],
            tmp: Box::new([[0.; HALF]; 2]),
        }
    }
}
// Finite f32 components square exactly in f64, throughout the full
// normal and subnormal range. Avoid a platform hypotf call per magnitude.
#[inline(always)]
fn magnitude(z: C) -> f32 {
    let (x, y) = (f64::from(z.re), f64::from(z.im));
    (x * x + y * y).sqrt() as f32
}

// The independent even/odd projections happen before the final f32
// reconstruction and optional corrections. Remove their combined
// roundoff from the two transport moments once the impulse is complete.
#[inline(never)]
fn balance_moments(x: &mut [f32]) {
    const LANES: usize = 4;
    const WINDOW: [f32; 16] = [
        1., 15., 105., 455., 1365., 3003., 5005., 6435., 6435., 5005., 3003., 1365., 455., 105.,
        15., 1.,
    ];
    const {
        assert!(TAPS.is_multiple_of(LANES) && TAPS >= 2 * WINDOW.len());
    }
    let mut dc = [0_f64; LANES];
    // Sample i + j*LANES contributes to TAPS/LANES - j successive
    // prefix sums. Recover its first moment with two multiplies
    // per lane instead of converting every tap index to f64.
    let mut prefix = [0_f64; LANES];
    for row in x[..TAPS].as_chunks::<LANES>().0 {
        for i in 0..LANES {
            dc[i] += f64::from(row[i]);
            prefix[i] += dc[i];
        }
    }
    let mut first = 0.;
    for i in 0..LANES {
        first += (TAPS + i) as f64 * dc[i] - LANES as f64 * prefix[i];
    }
    let dc = dc.into_iter().sum::<f64>();
    // Unit-mass, mirrored binomial bells have centroids (n-1)/2 and
    // TAPS-1-(n-1)/2. They leave the upper response essentially untouched.
    let end = (0.5 * (WINDOW.len() - 1) as f64 * dc - first) / (TAPS - WINDOW.len()) as f64;
    let begin = (-dc - end) / 32768.;
    let end = end / 32768.;
    for (i, v) in WINDOW.into_iter().enumerate() {
        x[i] += v * begin as f32;
        x[TAPS - 1 - i] += v * end as f32;
    }
}

// Keep the original half-away-from-zero rule on wrapping boundaries.
#[inline]
fn unwrap_phase(x: &mut [f32]) {
    let mut previous = x[0];
    let mut turns = 0_f32;
    for v in &mut x[1..] {
        let delta = previous - *v;
        // Reuse the nearest integer until we cross a half-integer.
        // At exact ties and signed zeros retain the ordinary rule.
        if !((delta - turns).abs() < 0.5 && *v != 0.) {
            turns = delta.round();
        }
        *v += turns;
        previous = *v;
    }
}
struct Ear {
    direct_notches: terminal::Direct,
    bus_point: Option<terminal::Point>,
    bus_minimum: Option<terminal::Minimum>,
    guard: guard::Guard,
    ease: f32,
    source: Vec<Bin>,
    dry_delta: Vec<f32>,
    last: [usize; STRIDE],
    raw: Vec<f32>,
}
impl Ear {
    fn new() -> Self {
        Self {
            direct_notches: terminal::Direct::default(),
            bus_point: None,
            bus_minimum: None,
            ease: 0.65,
            guard: guard::Guard::new(),
            source: vec![Bin::default(); BINS],
            dry_delta: vec![0.; TAPS],
            last: [usize::MAX; STRIDE],
            raw: vec![0.; STRIDE * TAPS],
        }
    }
    // Synthesize a single object response. Advance the relative phase
    // continuously across frequency, then move one angular knot at a time.
    #[inline(never)]
    fn start(&mut self, plan: &Design, w: &mut Work, a: &[f32], b: &[f32]) {
        let n = a.len().min(TAPS);
        w.time.fill(0.);
        w.time[..n].copy_from_slice(&a[..n]);
        if !plan.forward(&mut w.time, &mut w.aux, &mut w.scratch) {
            self.clear();
            return;
        }
        let n = b.len().min(TAPS);
        w.time.fill(0.);
        w.time[..n].copy_from_slice(&b[..n]);
        if !plan.forward(&mut w.time, &mut w.freq, &mut w.scratch) {
            self.clear();
            return;
        }
        if a.len() >= TAPS && b.len() >= TAPS {
            for ((v, &x), &y) in self.dry_delta.iter_mut().zip(a).zip(b) {
                *v = y - x;
            }
        } else {
            for (k, v) in self.dry_delta.iter_mut().enumerate() {
                *v = b.get(k).copied().unwrap_or(0.) - a.get(k).copied().unwrap_or(0.);
            }
        }
        // Move ill-conditioned zeros away from the evaluation circle
        // only in the interpolated prototype. The two stationary impulse
        // responses and all overlap already in flight stay unchanged.
        // Absolute f32 bit patterns have the same order as total_cmp.
        // As in max_by, take the last occurrence of a repeated peak.
        let n = a.len().min(TAPS);
        let mut anchor_tap = 0usize;
        let mut peak = 0;
        for (i, x) in a[..n].iter().enumerate() {
            let bits = x.abs().to_bits();
            if bits >= peak {
                peak = bits;
                anchor_tap = i;
            }
        }
        // The precomputed radial weights extend from -42 to +250
        // samples about the anchor. Keep the two clamped runs outside
        // the contiguous portion of the coefficient table.
        const ZERO_LAG: usize = 42;
        let lo = anchor_tap.saturating_sub(ZERO_LAG);
        let hi = (anchor_tap + plan.radius.len() - ZERO_LAG).min(n);
        for (out, &sample) in w.time[..lo].iter_mut().zip(a) {
            *out = sample * plan.radius[0];
        }
        let offset = ZERO_LAG + lo - anchor_tap;
        for ((out, &sample), &coeff) in w.time[lo..hi]
            .iter_mut()
            .zip(&a[lo..])
            .zip(&plan.radius[offset..])
        {
            *out = sample * coeff;
        }
        for (out, &sample) in w.time[hi..n].iter_mut().zip(&a[hi..]) {
            *out = sample * plan.radius[plan.radius.len() - 1];
        }
        w.time[n..].fill(0.);
        if !plan.forward(&mut w.time, &mut w.weighted[0], &mut w.scratch) {
            self.clear();
            return;
        }
        // Mixed-phase filters can have zeros on either side of the unit
        // circle. Continue the response away from each nearby zero in its
        // local radial direction. Only the interpolation target is changed.
        let shared = plan.intervals == SINGLE_INTERVALS;
        let carrier = plan.cis(REFERENCE_DELAY as f32 / FFT as f32);
        self.direct_notches = terminal::Direct::detect(plan, carrier, a, w);
        if shared {
            let scale = FFT as f32 / std::f32::consts::TAU;
            for (m, z) in w.left.iter_mut().zip(&w.freq) {
                *m = z.norm_sqr();
            }
            let slopes = &mut w.weighted[1];
            slopes.fill(ZERO);
            for (h, pair) in slopes[1..BINS - 1].iter_mut().zip(w.freq.windows(3)) {
                let d = pair[2] * carrier - pair[0] * carrier.conj();
                *h = C::new(d.im, -d.re) * (0.5 * scale);
            }
        }
        // The two running boxcars start at DC and reach WIDTH - 2
        // bins beyond the last requested bin. Keep that complete history
        // for the mixed-phase bus even outside the synthesis band.
        let band = if shared {
            0..(plan.support.end + WIDTH - 2).min(BINS)
        } else {
            plan.support.clone()
        };
        // Reuse phase and detail for the principal angle and its
        // signed winding. The second pass consumes both before smoothing.
        // The original spectra determine winding even when the radial
        // continuation lifts a deep notch. Anchor immediately above 2 kHz.
        self.bus_minimum = None;
        // In particular, two finite differences can agree in sign at
        // the sampled bin and still disagree with the physical zero.
        self.bus_point = terminal::identify(plan, &w.aux, &w.freq, b);
        // Unwrap only the synthesis bins. The centered carrier below
        // still includes every boxcar margin on the shared path.
        let anchor = ANCHOR;
        for (q, (a, b)) in self.source[plan.support.clone()].iter_mut().zip(
            w.aux[plan.support.clone()]
                .iter()
                .zip(&w.freq[plan.support.clone()]),
        ) {
            q.phase = (a.conj() * b).arg();
        }
        self.source[anchor].detail = 0.;
        // Each adjacent pair has one signed winding increment.
        // Subtract it when walking down from the same phase anchor.
        let turn = |l: f32, r: f32, k: usize| {
            let diff = l - r;
            i32::from(diff > std::f32::consts::PI) - i32::from(-diff > std::f32::consts::PI)
                + winding::extra_turns(&w.aux, &w.freq, k)
        };
        let mut turns = 0;
        for i in anchor + 1..plan.support.end {
            turns += turn(self.source[i - 1].phase, self.source[i].phase, i - 1);
            self.source[i].detail = turns as f32;
        }
        turns = 0;
        for i in (plan.support.start..anchor).rev() {
            turns -= turn(self.source[i].phase, self.source[i + 1].phase, i);
            self.source[i].detail = turns as f32;
        }
        // The four spectra are only live during Glide::add, which
        // always resets ready. The centering phasor repeats after 16
        // bins. Each phase is an exact binary fraction on the same LUT.
        let [relative, correction, centered, roots] = &mut w.spectra;
        const {
            assert!(16 * REFERENCE_DELAY == FFT);
            assert!(SAMPLE_RATE_HZ == 48000 && FFT == 768);
        }
        let roots = roots.first_chunk_mut::<16>().unwrap();
        if shared {
            for (i, h) in roots.iter_mut().enumerate() {
                *h = plan.cis(i as f32 * REFERENCE_DELAY as f32 / FFT as f32);
            }
        }
        for index in band.clone() {
            let a = w.aux[index];
            let b = w.freq[index];
            let hz = index as f32 * (SAMPLE_RATE_HZ as f32 / FFT as f32);
            let start = if shared { 0.375 } else { 0.1875 };
            let intensity = if hz >= 3000. {
                1.
            } else {
                start + (1. - start) * ((hz - 2000.) / 1000.).clamp(0., 1.)
            };
            let direct = a + w.weighted[0][index] * intensity;
            let mut bus = b;
            let mut rotation = C::new(1., 0.);
            if shared && hz > 2500. && index + 2 < BINS {
                let mut nearest = index;
                let center = &w.left[index - 2..=index + 2];
                let mut value = center[2];
                for j in [0, 1, 3, 4] {
                    if center[j] < value {
                        nearest = index + j - 2;
                        value = center[j];
                    }
                }
                let slope = w.weighted[1][nearest];
                let dot = (w.freq[nearest].conj() * slope).re;
                let mut sign = dot.signum();
                // The two-point tangent can have the wrong radial sign
                // when a deep zero is almost exactly on the unit circle.
                // At ambiguous minima use the sixth-order centred
                // derivative. Retain the original slope for the step size.
                let level = w.left[nearest];
                if level < w.aux[nearest].norm_sqr() / 16.
                    && level < w.left[nearest - 1].min(w.left[nearest + 1])
                    && dot * dot < 0.0025 * level * slope.norm_sqr()
                {
                    let delta =
                        |d: usize, c: C| w.freq[nearest + d] * c - w.freq[nearest - d] * c.conj();
                    let d1 = delta(1, carrier);
                    let d2 = delta(2, carrier * carrier);
                    let d3 = delta(3, carrier * carrier * carrier);
                    let tangent = (45. * d1 - 9. * d2 + d3) / 60.;
                    let refined = (w.freq[nearest].conj() * tangent).im.signum();
                    if index == nearest && (sign != refined || hz > 3500.) {
                        terminal::remember_bus_minimum(
                            &mut self.bus_minimum,
                            plan,
                            index,
                            a,
                            b,
                            tangent,
                            [sign, refined],
                        );
                    }
                    sign = refined;
                }
                // Continue all three to five bins using this minimum.
                if let Some(spot) = self.bus_point
                    && spot.index == nearest
                {
                    sign = spot.sign;
                }
                let step = 0.003 * sign * (0.04 / magnitude(b).max(0.04));
                let scale = FFT as f32 / std::f32::consts::TAU;
                let diff =
                    b * 2. - w.freq[index + 1] * carrier - w.freq[index - 1] * carrier.conj();
                let radial = w.weighted[1][index] + diff * (0.5 * step * scale * scale);
                bus += radial
                    * if hz >= 3500. {
                        step
                    } else {
                        step * ((hz - 2500.) / 1000.)
                    };
                rotation = bus * b.conj();
            }
            relative[index] = rotation;
            correction[index] = direct * a.conj();
            if shared {
                centered[index] = bus * roots[index % 16];
            }
            let ma0 = magnitude(direct);
            let mb0 = magnitude(bus);
            let q = &mut self.source[index];
            q.direct = a;
            q.bus = b;
            q.amplitude = [ma0, mb0];
            q.axis = direct / ma0.max(1e-12);
            q.lift = if shared {
                0.055 * ma0.min(mb0) * (0.05 / (ma0 + mb0).max(0.05))
            } else {
                0.
            };
        }
        // Keep independent atan2 streams contiguous. Only the centered
        // phase needs a full pair of boxcar margins beyond the passband.
        if shared {
            for (phase, z) in w.time[band.clone()].iter_mut().zip(&centered[band.clone()]) {
                *phase = z.arg() / std::f32::consts::TAU;
            }
            // The relative phasor is exactly 1 + 0i below the ramp.
            let start = (2500 * FFT / SAMPLE_RATE_HZ as usize + 1)
                .clamp(plan.support.start, plan.support.end);
            let r = start..plan.support.end;
            w.left[plan.support.start..r.start].fill(0.);
            for (phase, rotor) in w.left[r.clone()].iter_mut().zip(&relative[r]) {
                *phase = rotor.arg();
            }
        }
        for i in plan.support.clone() {
            let q = &mut self.source[i];
            let rotation = if shared { w.left[i] } else { 0. };
            let error = rotation - correction[i].arg();
            q.phase = (q.phase + error) / std::f32::consts::TAU + q.detail;
            q.detail = 0.;
            q.droop = (q.phase.abs() * std::f32::consts::TAU / plan.intervals as f32)
                .min(1.)
                .powi(2);
        }
        if !shared {
            self.continue_bus(plan, &w.freq, carrier);
        }
        self.guard.start(plan, a, b, &mut w.guard, &self.source);
        self.ease = 0.65;
        if shared {
            self.smooth_bus(w, band.end);
            self.protect_shadow(&mut w.time, &mut w.left);
        }
        self.last.fill(usize::MAX);
    }
    // A sharp weak-side zero can fall between two analysis samples.
    // Continue only the interpolated bilateral prototype, leaving the
    // stationary response in Bin::bus untouched for dry subtraction.
    fn continue_bus(&mut self, plan: &Design, bus: &[C], carrier: C) {
        const FIRST: usize = 3500 * FFT / SAMPLE_RATE_HZ as usize + 1;
        let end = plan.support.end;
        // A sharp interior zero can put the late bilateral lobe opposite
        // the bus before the last interval. Increase the radial step by
        // one quarter for this minimum and its immediate shoulders only.
        let steep = self.bus_point.filter(|spot| {
            let q = &self.source[spot.index];
            spot.sign > 0. && spot.width < 5. && q.bus.norm_sqr() < q.direct.norm_sqr() / 16.
        });
        let mut previous = 0.0_f32;
        let mut current = 0.0_f32;
        // Delay the write by one bin so every test sees the original phase
        // and amplitude. The winding across a notch determines on which side
        // of the unit circle to continue the bilateral bus.
        for j in FIRST - 1..end {
            let k = j + 1;
            let mut next = 0.0;
            if k + 1 < end {
                let [x, y] = self.source[k].amplitude;
                if y > 1e-12 && y < x {
                    let left = self.source[k - 1].amplitude[1];
                    let right = self.source[k + 1].amplitude[1];
                    let span = self.source[k + 1].phase - self.source[k - 1].phase;
                    if y < left.min(right) && y < 0.5 * left.max(right) && span.abs() > 0.25 {
                        // A zero between bins can be much deeper than either
                        // sample suggests. Fit a quadratic after removing
                        // common propagation. A marginal sampled dip needs
                        // a much stronger sub-bin null to qualify.
                        let off_grid = || {
                            let l = bus[k - 1] * carrier.conj();
                            let r = bus[k + 1] * carrier;
                            let slope = (r - l) * 0.5;
                            let u = (-(bus[k] * slope.conj()).re / slope.norm_sqr().max(1e-20))
                                .clamp(-0.5, 0.5);
                            let projected =
                                bus[k] + u * (slope + (0.5 * u) * (r + l - 2. * bus[k]));
                            projected.norm_sqr() < (x / 16.).powi(2)
                        };
                        if y < 0.25 * x || off_grid() {
                            next = span.signum();
                            terminal::bilateral_minimum(
                                &mut self.bus_minimum,
                                plan,
                                k,
                                self.source[k].direct,
                                bus,
                                carrier,
                            );
                        }
                    }
                }
            }
            // At a deep zero of both paths, the closest sampled B bin can
            // exceed A even though the off-grid minimum is weaker. When
            // the winding test abstains use the true bus tangent instead.
            if next == 0.
                && let Some(spot) = self.bus_point
                && spot.index == k
                && bus[k].norm_sqr() >= self.source[k].direct.norm_sqr() / 16.
            {
                next = spot.sign;
            }
            // Apply the same 3/16-bin radial step on both shoulders and
            // the minimum. The centered derivative contributes half a step,
            // and the second derivative contributes half a squared step.
            let direction = previous + current + next;
            if direction != 0.0 {
                let left = bus[j - 1] * carrier.conj();
                let right = bus[j + 1] * carrier;
                let slope = right - left;
                let q = &mut self.source[j];
                let curvature = q.bus * 2.0 - left - right;
                let half = direction.signum()
                    * if steep.is_some_and(|p| p.index.abs_diff(j) <= 1) {
                        15.0 / 128.0
                    } else {
                        3.0 / 32.0
                    };
                let lifted =
                    q.bus + C::new(slope.im, -slope.re) * half + curvature * (2.0 * half * half);
                q.amplitude[1] = magnitude(lifted);
                q.phase += (lifted * q.bus.conj()).arg() / std::f32::consts::TAU;
                q.droop = (q.phase.abs() * std::f32::consts::TAU / plan.intervals as f32)
                    .min(1.0)
                    .powi(2);
            }
            previous = current;
            current = next;
        }
    }

    // Use one time warp per ear, so adjacent bins remain coherent. Long,
    // high-energy arcs already move quickly at mid-fade. Remove only the
    // fine structure of the mixed-phase bus from intermediate targets.
    fn smooth_bus(&mut self, w: &mut Work, end: usize) {
        const FIRST: usize = 3000 * FFT / SAMPLE_RATE_HZ as usize;
        const LAST: usize = 18000 * FFT / SAMPLE_RATE_HZ as usize;
        let power = self.source[FIRST..=LAST]
            .iter()
            .map(|q| (q.amplitude[0] + q.amplitude[1]) * q.phase * q.phase)
            .sum::<f32>()
            / (LAST - FIRST + 1) as f32;
        self.ease -= 0.60 * ((power - 3.) / 12.).clamp(0., 1.);
        let x = &mut w.time;
        unwrap_phase(&mut x[..end]);
        // Two boxcar passes give a triangle centred one bin before k.
        // Only the passband and its immediate neighbours are needed.
        let y = &mut w.left;
        let mut s = x[..WIDTH].iter().sum::<f32>();
        y[0] = s;
        for j in WIDTH..end {
            s += x[j] - x[j - WIDTH];
            y[j + 1 - WIDTH] = s;
        }
        s = y[..WIDTH].iter().sum::<f32>();
        for k in WIDTH..=end - WIDTH + 1 {
            if k > WIDTH {
                s += y[k - 1] - y[k - WIDTH - 1];
            }
            let hz = k as f32 * SAMPLE_RATE_HZ as f32 / FFT as f32;
            let bin = &mut self.source[k];
            bin.detail = (x[k] - s / (WIDTH * WIDTH) as f32) * ((hz - 2900.) / 1000.).clamp(0., 1.);
            // Smoothing the fine phase of a long arc can leave a trough
            // when both endpoints are weak but of comparable strength.
            // Allocate extra radial margin only where the removed phase
            // is large. This vanishes with either endpoint or a short arc.
            let turns = ((bin.phase.abs() - 1.5) * 0.5).clamp(0., 1.);
            if turns > 0. {
                let [a, b] = bin.amplitude;
                let balance = a.min(b) / a.max(b).max(1e-12);
                let detail = (8. * bin.detail.abs()).min(1.);
                bin.lift *= 1. + 8. * balance * (turns * detail).powi(2);
                // Phase smoothing on a long arc also lowers its shoulders.
                // Scale with the removed detail and fade to zero when both
                // paths are faint. Do not fill the stationary notch itself.
                if self
                    .bus_point
                    .is_some_and(|p| p.index.abs_diff(k) <= WIDTH / 4)
                {
                    let level = ((a.max(b) - 0.04) / 0.04).clamp(0., 1.);
                    bin.lift += 0.1 * (turns * turns * detail * level) * a.min(b);
                }
            }
        }
    }
    // A long phase arc can pass through a pressure null in the middle
    // of a broad head shadow, far from either terminal probe. Measure
    // the stronger *original* endpoint in each bin. A single narrow
    // notch in an otherwise strong band must not trigger this margin.
    fn protect_shadow(&mut self, power: &mut [f32], weight: &mut [f32]) {
        const FIRST: usize = 3500 * FFT / SAMPLE_RATE_HZ as usize;
        const END: usize = 16800 * FFT / SAMPLE_RATE_HZ as usize;
        const SHOULDER: usize = WIDTH / 2;
        const LOW: f64 = 0.0125 * 0.0125;
        const HIGH: f64 = 0.016 * 0.016;
        const {
            assert!(WIDTH * SAMPLE_RATE_HZ as usize == 1000 * FFT);
            assert!(FIRST >= SHOULDER && END <= BINS);
        }
        // Reuse both boxcar buffers after the phase fit. Accumulate
        // in f64 so a loud band cannot mask the next quiet window.
        weight[FIRST..END].fill(0.);
        let mut sum = 0.;
        let mut active = false;
        for k in FIRST..END {
            let q = &self.source[k];
            power[k] = q.direct.norm_sqr().max(q.bus.norm_sqr());
            sum += f64::from(power[k]);
            if k + 1 < FIRST + WIDTH {
                continue;
            }
            if k >= FIRST + WIDTH {
                sum -= f64::from(power[k - WIDTH]);
            }
            let gain = ((HIGH - sum / WIDTH as f64) / (HIGH - LOW)).clamp(0., 1.) as f32;
            if gain > 0. {
                active = true;
                let lo = k + 1 - WIDTH - SHOULDER;
                let hi = (k + 1 + SHOULDER).min(END);
                let first = lo.max(FIRST);
                for (offset, value) in weight[first..hi].iter_mut().enumerate() {
                    let j = first - lo + offset;
                    let edge = 1 + j.min(WIDTH + 2 * SHOULDER - 1 - j);
                    *value = value.max(gain * (edge as f32 / SHOULDER as f32).min(1.));
                }
            }
        }
        if !active {
            return;
        }
        for (q, &w) in self.source[FIRST..END].iter_mut().zip(&weight[FIRST..END]) {
            let [a, b] = q.amplitude;
            if w == 0. || a.max(b) >= 0.024 {
                continue;
            }
            // Limit the added energy across the whole auditory band. A full
            // lift can overcompensate a single deep line for half the fade.
            let depth = w * ((0.024 - a.max(b)) / 0.012).min(1.) * 0.55;
            let turns = ((q.phase.abs() - 0.5) * 2.).clamp(0., 1.);
            // Keep a small balanced margin on short arcs. On long
            // arcs the direct pressure carries the rotating axis.
            // Both terms are windowed to zero at the stationary ends.
            q.lift += depth * (0.1 * a.min(b) + turns * 0.7 * a);
            q.detail *= 1. + 0.5 * turns * depth;
        }
    }
    fn clear(&mut self) {
        self.bus_minimum = None;
        self.bus_point = None;
        self.direct_notches = terminal::Direct::default();
        self.guard.clear();
        self.source.fill(Bin::default());
        self.dry_delta.fill(0.);

        self.last.fill(usize::MAX);
    }
    fn prepare(&mut self, plan: &Design, w: &mut Work, k: usize) {
        let idx = k % STRIDE;
        if self.last[idx] == k {
            return;
        }
        self.last[idx] = k;
        let row = &mut self.raw[idx * TAPS..(idx + 1) * TAPS];
        if k == 0 || k == plan.intervals {
            row.fill(0.);
            return;
        }
        let u = k as f32 / plan.intervals as f32;
        let rise = 1. + 0.32 * u * (1. - u);
        let arc = 0.13 * (1. + (-u / 0.055).exp() + ((u - 1.) / 0.055).exp());
        let bend = u * (1. - u) * (2. * u - 1.);
        let band = plan.support.clone();
        w.freq[..band.start].fill(ZERO);
        w.freq[band.end..].fill(ZERO);
        for ((q, y), &mask) in self.source[band.clone()]
            .iter()
            .zip(&mut w.freq[band.clone()])
            .zip(&plan.weight[band])
        {
            let g = (1. - u) * q.amplitude[0] + u * q.amplitude[1];
            let dry = q.direct * (1. - u) + q.bus * u;
            let env = 4. * u * (1. - u);
            let target = q.axis * plan.cis((u + self.ease * bend) * (q.phase - env * q.detail));
            *y = (target * (g * (rise + arc * q.droop) + env * q.lift) - dry) * mask;
        }
        w.freq[BINS - 1].im = 0.;
        w.freq[0] = ZERO;
        if !plan.inverse(&mut w.freq, &mut w.time, &mut w.scratch) {
            row.fill(0.);
            return;
        }

        row.copy_from_slice(&w.time[..TAPS]);
    }
    #[inline(never)]
    fn knot(
        &mut self,
        plan: &Design,
        w: &mut Work,
        k: usize,
        reverse: bool,
        y: &mut [Pair],
        e: usize,
    ) {
        if k == 0 || k == plan.intervals {
            for row in y {
                row[e] = 0.;
            }
            return;
        }
        self.shape(plan, w, k, reverse);
        if k == 1 {
            terminal::match_slope(plan, self, reverse, None, w);
            if reverse {
                settle::settle(self, plan, w);
            } else {
                for k in self.direct_notches.entry {
                    if k != 0 {
                        settle::depart(self, plan, w, usize::from(k));
                    }
                }
            }
        } else if !reverse && k + 1 == plan.intervals && self.bus_minimum.is_some() {
            terminal::match_slope(plan, self, false, self.bus_minimum, w);
        }
        if k + 1 == plan.intervals
            && let Some(spot) = self.bus_point
        {
            settle::bus(self, plan, w, spot, reverse);
        }
        if k + 1 == plan.intervals
            && let Some((seed, limit)) = self.guard.bus_probe()
        {
            crossover::settle(self, plan, w, reverse, seed, limit);
        }
        balance_moments(&mut w.time);
        for (out, &x) in y.iter_mut().zip(&w.time) {
            out[e] = x;
        }
    }
    #[inline(never)]
    fn shape(&mut self, plan: &Design, w: &mut Work, k: usize, reverse: bool) {
        if self.guard.active() {
            for j in self.guard.range(k, plan.intervals, reverse) {
                if self.guard.missing(j) {
                    if j == 0 || j == plan.intervals {
                        w.time[..TAPS].fill(0.);
                    } else {
                        self.prototype(plan, w, j, reverse);
                    }
                    self.guard.store(j, &w.time);
                }
            }
            self.guard
                .lift(plan, w, k, &self.source, self.ease, &self.dry_delta);
        } else {
            self.prototype(plan, w, k, reverse);
        }
    }
    #[inline(never)]
    fn prototype(&mut self, plan: &Design, w: &mut Work, k: usize, reverse: bool) {
        let table = usize::from(reverse) * (plan.intervals + 1) + k;
        for i in plan.rows[table].clone() {
            self.prepare(plan, w, i);
        }
        let offset = table * TAPS;
        let shift = &plan.shifts[offset..offset + TAPS];
        for ((v, s), d) in w.time.iter_mut().zip(shift).zip(&self.dry_delta) {
            let a = self.raw[usize::from(s.left)];
            let b = self.raw[usize::from(s.right)];
            *v = a + (b - a) * s.blend + d * s.difference;
        }
        plan.project(&mut w.time, &mut w.tmp);
    }
}
pub(crate) struct Glide {
    ears: Box<[Ear]>,
    knots: Vec<Pair>,
    valid: [usize; 2],
    pending: Vec<Pair>,
    cursor: usize,
    pub remaining: usize,
    position: Option<Position>,
}
impl Glide {
    pub(crate) fn new() -> Self {
        Self {
            ears: Box::new([Ear::new(), Ear::new()]),
            ..Self::shared()
        }
    }

    pub(crate) fn shared() -> Self {
        Self {
            ears: Box::default(),
            knots: vec![[0.; 2]; 2 * TAPS],
            valid: [usize::MAX; 2],
            pending: vec![[0.; 2]; 2 * TAPS],
            cursor: 0,
            remaining: 0,
            position: None,
        }
    }
    pub(crate) fn reset(&mut self) {
        self.position = None;
        self.pending.fill([0.; 2]);
        self.valid = [usize::MAX; 2];
        self.cursor = 0;
        self.remaining = 0;
    }
    fn start(&mut self, plan: &Design, w: &mut Work, a: [&[f32]; 2], b: [&[f32]; 2]) {
        for e in 0..2 {
            self.ears[e].start(plan, w, a[e], b[e]);
        }
        // Retain the segment already in flight across pose edits and
        // reversals. Each newly visited knot uses the latest endpoint
        // spectra. Changing a model cannot step the impulse at a block edge.
        if self.position.is_none() {
            self.valid = [usize::MAX; 2];
        }
    }
    fn fill_knot(&mut self, plan: &Design, w: &mut Work, k: usize, reverse: bool) {
        let idx = k % 2;
        let key = k;
        if self.valid[idx] != key {
            self.valid[idx] = key;
            w.ready[idx] = false;
            let y = &mut self.knots[idx * TAPS..(idx + 1) * TAPS];
            for (e, ear) in self.ears.iter_mut().enumerate() {
                ear.knot(plan, w, k, reverse, y, e);
            }
        }
    }
    // Lay the complete linear convolution out in one span. Keep at most
    // TAPS - 1 unconsumed arrivals when the write cursor needs to wrap.
    #[inline(always)]
    fn reserve_run(&mut self, n: usize) {
        debug_assert!(n <= TAPS);
        if self.cursor + n > TAPS {
            self.pending.copy_within(self.cursor..self.cursor + TAPS, 0);
            self.pending[TAPS..].fill([0.; 2]);
            self.cursor = 0;
        }
    }

    fn emit(&mut self, out: &mut [Pair]) {
        debug_assert!(self.cursor + out.len() <= TAPS);
        for (y, p) in out.iter_mut().zip(&self.pending[self.cursor..]) {
            y[0] += p[0];
            y[1] += p[1];
        }
        self.cursor += out.len();
        self.remaining = self.remaining.saturating_sub(out.len());
    }

    #[inline(always)]
    fn direct_run(&mut self, slot: usize, left: &[f32], right: &[f32]) {
        let (a, b) = self.knots.split_at(TAPS);
        let (a, b) = if slot == 0 { (a, b) } else { (b, a) };
        let a = a[..TAPS].as_flattened();
        let b = b[..TAPS].as_flattened();
        for (i, (&x, &y)) in left.iter().zip(right).enumerate() {
            let dst = self.pending[self.cursor + i..][..TAPS].as_flattened_mut();
            for j in 0..2 * TAPS {
                dst[j] += x * a[j] + y * b[j];
            }
        }
    }

    // A run uses two fixed adjacent kernels. Weight each source sample
    // before transforming, so every delayed arrival retains its own ratio.
    // 384 + 384 - 1 < FFT. Commit both ears only after the transforms succeed.
    #[inline(never)]
    fn fft_run(&mut self, plan: &Design, w: &mut Work, slot: usize, n: usize) -> bool {
        let frames = n + TAPS - 1;
        for arm in 0..2 {
            let row = arm ^ slot;
            if !w.ready[row] {
                let kernel = &self.knots[row * TAPS..][..TAPS];
                for ear in 0..2 {
                    for (x, v) in w.time.iter_mut().zip(kernel) {
                        *x = v[ear];
                    }
                    w.time[TAPS..].fill(0.);
                    if !plan.forward(&mut w.time, &mut w.spectra[2 * row + ear], &mut w.scratch) {
                        return false;
                    }
                }
                w.ready[row] = true;
            }
            w.time[..n].copy_from_slice(&w.direct[arm][..n]);
            w.time[n..].fill(0.);
            if !plan.forward(&mut w.time, &mut w.weighted[row], &mut w.scratch) {
                return false;
            }
        }
        for ear in 0..2 {
            let ha = &w.spectra[ear];
            let hb = &w.spectra[2 + ear];
            for ((v, (&x, &y)), (&a, &b)) in w
                .freq
                .iter_mut()
                .zip(w.weighted[0].iter().zip(&w.weighted[1]))
                .zip(ha.iter().zip(hb))
            {
                *v = x * a + y * b;
            }
            if !plan.inverse(&mut w.freq, &mut w.time, &mut w.scratch) {
                return false;
            }
            if ear == 0 {
                std::mem::swap(&mut w.time, &mut w.left);
            }
        }
        let dst = &mut self.pending[self.cursor..][..frames];
        for ((v, &l), &r) in dst.iter_mut().zip(&w.left).zip(&w.time) {
            v[0] += l * (1. / FFT as f32);
            v[1] += r * (1. / FFT as f32);
        }
        true
    }

    fn add(
        &mut self,
        plan: &Design,
        w: &mut Work,
        signal: (&[f32], f32),
        position: &[f32],
        reverse: bool,
        out: &mut [Pair],
    ) {
        // Work is shared across voices. Cache only within this call.
        w.ready = [false; 2];
        let (input, gain) = signal;
        debug_assert_eq!(input.len(), position.len());
        debug_assert_eq!(input.len(), out.len());
        let frames = input.len();
        let active =
            |i: usize| position[i] > 0. && position[i] < 1. && gain != 0. && input[i] != 0.;
        let node =
            |i: usize| ((position[i] * plan.intervals as f32) as usize).min(plan.intervals - 1);
        let mut i = 0;
        while i < frames {
            let start = i;
            let limit = (start + TAPS).min(frames);
            if !active(start) {
                i += 1;
                while i < limit && !active(i) {
                    i += 1;
                }
                self.reserve_run(i - start);
                self.emit(&mut out[start..i]);
                continue;
            }
            let k = node(start);
            self.fill_knot(plan, w, k, reverse);
            self.fill_knot(plan, w, k + 1, reverse);
            let slot = k % 2;
            // start() has finished consuming the two direct impulse buffers.
            while i < limit && active(i) && node(i) == k {
                let x = input[i] * gain;
                let b = x * (position[i] * plan.intervals as f32 - k as f32);
                w.direct[0][i - start] = x - b;
                w.direct[1][i - start] = b;
                i += 1;
            }
            let n = i - start;
            self.reserve_run(n);
            if n < 96 || !self.fft_run(plan, w, slot, n) {
                w.dispatch.run(
                    #[inline(always)]
                    || self.direct_run(slot, &w.direct[0][..n], &w.direct[1][..n]),
                );
            }
            self.remaining = TAPS + n - 1;
            self.emit(&mut out[start..i]);
        }
    }
}

enum Decoder {
    Single(Arc<[MagCorrection; 2]>),
    Bilateral(Arc<[Correction; 2]>),
}

pub(super) struct Model {
    design: &'static Design,
    banks: Arc<[OrderPair]>,
    decoder: Decoder,
}

impl Model {
    pub(super) fn single(banks: Arc<[OrderPair]>, correction: Arc<[MagCorrection; 2]>) -> Self {
        static DESIGN: OnceLock<Design> = OnceLock::new();
        Self {
            design: DESIGN.get_or_init(|| Design::new(SINGLE_INTERVALS)),
            banks,
            decoder: Decoder::Single(correction),
        }
    }

    pub(super) fn bilateral(banks: Arc<[OrderPair]>, correction: Arc<[Correction; 2]>) -> Self {
        static DESIGN: OnceLock<Design> = OnceLock::new();
        Self {
            design: DESIGN.get_or_init(|| Design::new(BILATERAL_INTERVALS)),
            banks,
            decoder: Decoder::Bilateral(correction),
        }
    }
}

/// The per-source direct and bilateral delays use the same all-pass
/// denominator and integer split. At a fixed pose the all-pass and the FIR
/// commute, so we can apply it to the finite filter rather than the input.
fn delayed(out: &mut [f32], fir: &[f32], delay: f32) {
    let integer = (delay - MIN_DELAY) as usize;
    let a = thiran(delay - (integer as f32 + 3.));
    let mut x = [0.; 3];
    let mut y = [0.; 3];
    out.fill(0.);
    for (i, v) in out[integer..].iter_mut().enumerate() {
        let u = fir.get(i).copied().unwrap_or(0.);
        *v = (x[2] + a[2] * (u - y[2])) + (a[1] * (x[0] - y[1]) + a[0] * x[1]) - a[0] * y[0];
        x = [u, x[0], x[1]];
        y = [*v, y[0], y[1]];
        if i > fir.len() + 4 && y.iter().all(|v| v.abs() < 1e-16) {
            break;
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
struct Position {
    direction: [f32; 2],
    radius: f32,
    dvf_radius: f32,
    order: u8,
    distance: f32,
}

pub(super) struct Target<'a> {
    pub kernel: &'a Kernel,
    pub direction: [f32; 2],
    pub distance: f32,
    pub reverse: bool,
    pub weights: &'a [f32],
}

impl Glide {
    #[inline(never)]
    pub(crate) fn drain(&mut self, out: &mut [Pair]) {
        let count = self.remaining.min(out.len());
        self.reserve_run(count);
        self.emit(&mut out[..count]);
        // No handoff is in progress. A later departure from this endpoint
        // must start at the current pose, even when an older tail is audible.
        self.position = None;
        self.valid = [usize::MAX; 2];
    }
    #[inline(never)]
    fn rebuild(
        &mut self,
        model: &Model,
        w: &mut Work,
        input: &SpatialInput<'_>,
        kernel: &Kernel,
        position: Position,
    ) {
        let Some(p) = input.head.profile.as_deref() else {
            return;
        };
        let Position {
            direction: [az, el],
            radius,
            dvf_radius,
            order,
            distance,
        } = position;
        let idx = usize::from(order - 3);
        let mut bank = [0.; 3];
        if radius < PREPARED_RADIUS {
            bank[0] = (PREPARED_RADIUS - radius) / (PREPARED_RADIUS - MIN_RADIUS);
        } else {
            bank[2] = (radius - PREPARED_RADIUS) / (MAX_RADIUS - PREPARED_RADIUS);
        }
        bank[1] = 1. - bank[0] - bank[2];
        let y = encode(az, el, order);
        let mut times = None;
        let vertices = p.weights(az, el);
        w.centered.fill([0.; 2]);
        // Reconstruct the finite directional response of the actual bus.
        // Do not substitute a geometric delay or a full-order target.
        match &model.decoder {
            Decoder::Bilateral(models) => {
                let nominal = p.residual(vertices, PREPARED_RADIUS);
                let total = p.weighted_delay(vertices, PREPARED_RADIUS);
                let center = BILATERAL_BASE as f32;
                let itd = prealignment(nominal, total) + total * (radius / PREPARED_RADIUS - 1.);
                times = Some([center - 0.5 * itd, center + 0.5 * itd]);
                let correction = &models[idx];
                let weights = correction.interpolate(vertices, az, el);
                for (h, &g) in model.banks[0][idx].iter().zip(&y) {
                    for (v, x) in w.centered.iter_mut().zip(h) {
                        v[0] += g * x[0];
                        v[1] += g * x[1];
                    }
                }
                for ((h, &l), &r) in correction.filters.iter().zip(&weights[0]).zip(&weights[1]) {
                    for (v, x) in w.centered.iter_mut().zip(h) {
                        v[0] += l * x[0];
                        v[1] += r * x[1];
                    }
                }
            }
            Decoder::Single(models) => {
                let correction = &models[idx];
                let weights = correction.interpolate(vertices, az, el, bank);
                let mut add = |h: &[Pair], g: f32| {
                    for (v, x) in w.centered.iter_mut().zip(h) {
                        v[0] += g * x[0];
                        v[1] += g * x[1];
                    }
                };
                for (filters, scale) in model.banks.iter().zip(bank) {
                    if scale != 0. {
                        for (h, &s) in filters[idx].iter().zip(&y) {
                            add(h, scale * s);
                        }
                    }
                }
                for (h, &g) in correction.filters.iter().zip(&weights) {
                    add(h, g);
                }
            }
        }
        for (e, sign) in [-0.5, 0.5].into_iter().enumerate() {
            if let Some(times) = times {
                for (a, s) in w.time.iter_mut().zip(&w.centered) {
                    *a = s[e];
                }
                delayed(&mut w.bus[e], &w.time[..256], times[e]);
            } else {
                for (a, s) in w.bus[e].iter_mut().zip(&w.centered) {
                    *a = s[e];
                }
            }
            delayed(
                &mut w.direct[e],
                &kernel.ears[e],
                REFERENCE_DELAY as f32 + sign * kernel.itd,
            );
        }
        if distance < 1. {
            for (i, pair) in w.centered.iter_mut().enumerate() {
                *pair = [w.direct[0][i], w.direct[1][i]];
            }
            Dvf::default().process(
                &mut w.centered,
                az.sin() * el.cos(),
                distance,
                dvf_radius,
                true,
            );
            for (i, pair) in w.centered.iter().enumerate() {
                w.direct[0][i] = pair[0];
                w.direct[1][i] = pair[1];
            }
        }
        let a = std::mem::take(&mut w.direct);
        let b = std::mem::take(&mut w.bus);
        self.start(model.design, w, [&a[0], &a[1]], [&b[0], &b[1]]);
        w.direct = a;
        w.bus = b;
        self.position = Some(position);
    }

    // A pose update can wait while the same pair of knots spans the
    // block. This decision must be independent of PCM and pending tails.
    fn cached_block(&self, plan: &Design, weights: &[f32]) -> bool {
        self.position.is_some()
            && weights.iter().all(|&v| {
                let k = ((v * plan.intervals as f32) as usize).min(plan.intervals - 1);
                self.valid[k % 2] == k && self.valid[(k + 1) % 2] == k + 1
            })
    }

    #[inline(never)]
    pub(super) fn render(
        &mut self,
        model: &Model,
        w: &mut Work,
        input: &SpatialInput<'_>,
        target: Target<'_>,
        y: &mut [Pair],
    ) {
        if !target.weights.iter().any(|&v| v > 0. && v < 1.) {
            self.drain(y);
            return;
        }
        let borrowed = self.ears.is_empty();
        if borrowed {
            std::mem::swap(&mut self.ears, &mut w.spare);
        }
        let position = Position {
            direction: target.direction,
            order: input.config.hoa_order,
            radius: input.config.head_radius_m,
            dvf_radius: input.head.dvf_radius_m(input.config.head_radius_m),
            distance: if input.config.near_field_dvf {
                target.distance.min(1.)
            } else {
                1.
            },
        };
        if (borrowed || self.position != Some(position))
            && !self.cached_block(model.design, target.weights)
        {
            self.rebuild(model, w, input, target.kernel, position);
        }
        self.add(
            model.design,
            w,
            (input.pcm, input.gain),
            target.weights,
            target.reverse,
            y,
        );
        // The handoff clock is monotone within a block. Silent samples
        // need no convolution, but the pair at its final position must
        // survive the next pose change or reversal just as for dense PCM.
        let last = target.weights[target.weights.len() - 1];
        if last > 0. && last < 1. {
            let k =
                ((last * model.design.intervals as f32) as usize).min(model.design.intervals - 1);
            self.fill_knot(model.design, w, k, target.reverse);
            self.fill_knot(model.design, w, k + 1, target.reverse);
        } else {
            self.position = None;
            self.valid = [usize::MAX; 2];
        }
        if borrowed {
            std::mem::swap(&mut self.ears, &mut w.spare);
        }
    }
}

#[cfg(test)]
mod tests;
