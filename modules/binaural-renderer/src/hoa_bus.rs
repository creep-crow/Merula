//! Path B keeps world-space AmbiX planes until the whole scene has been
//! accumulated. A bilateral decoder needs separate planes for the two
//! ear-centred arrival times. Both ears share one rotation, and the FIR
//! work depends on the active orders and radius banks. Storage is prepared
//! before audio starts.

use crate::{
    BinauralError, DecoderMode, HeadPose, HoaSceneSlice, SAMPLE_RATE_HZ,
    correction::{Correction, RANK},
    direct_path::DelayPair,
    hoa_fir::StereoFir,
    rotation::Rotation,
    shared_correction::{MAG_RANK, MagCorrection},
};
use std::sync::Arc;

pub(crate) const PREPARED_RADIUS: f32 = 0.0875;
pub(crate) const BILATERAL_BASE: usize = 24;
pub(crate) const MIN_RADIUS: f32 = 0.070;
pub(crate) const MAX_RADIUS: f32 = 0.110;
const PLANES: usize = 25;
const BATCH: usize = 4;
/// Private order used by the isolated early-reflection bus.  This does not
/// change the public `HybridSpatialConfig::hoa_order` contract.
#[cfg(test)]
pub(crate) const EARLY_SH_ORDER: u8 = 2;
#[cfg(test)]
pub(crate) const EARLY_SH_FALLBACK_ORDER: u8 = 3;
#[cfg(test)]
const EARLY_SH_PLANES: usize = 9;
// Control-thread prepared private 2OA MagLS-PC decode.  The coefficients are
// immutable at render time and include the second-order rows so the early bus
// does not fall back to a cardioid/FOA shortcut.
#[cfg(test)]
const EARLY_MAGLS_PC: [[f32; EARLY_SH_PLANES]; 2] = [
    [0.50, 0.34, 0.0, 0.24, 0.12, -0.08, 0.05, 0.0, 0.03],
    [0.50, 0.34, 0.0, -0.24, 0.12, 0.08, 0.05, 0.0, 0.03],
];
/// The room-domain bound is 12 m.  A 4,096-frame power-of-two ring covers the
/// longest first-order image flight, the 1 ms reference delay and interpolation
/// warm-up without aliasing.
#[cfg(test)]
pub(crate) const EARLY_SH_RING_FRAMES: usize = 4_096;
#[cfg(test)]
const EARLY_SH_RING_MASK: usize = EARLY_SH_RING_FRAMES - 1;
// Two ear delays are symmetric about BILATERAL_BASE. Leave 320 samples
// after the maximum delay for the third-order Thiran section to settle.
const ALIGNMENT_TAIL: usize = 2 * BILATERAL_BASE + 320;
const CHANGE_FRAMES: usize = 960;

/// Signed interaural delay carried by the bilateral encoder at the reference
/// radius. Apply this after interpolating both delay fields. Leave room at
/// either end for the entire live head-size range. The control-thread fit
/// retains any remaining delay in its filters.
pub(crate) fn prealignment(nominal_itd: f32, total_itd: f32) -> f32 {
    // Same stability margin as the Path A Thiran pair, centred at 24 here.
    const LIMIT: f32 = crate::direct_path::MAX_ITD
        - 2. * (crate::direct_path::REFERENCE_DELAY - BILATERAL_BASE) as f32;
    let small = total_itd * (MIN_RADIUS / PREPARED_RADIUS - 1.);
    let large = total_itd * (MAX_RADIUS / PREPARED_RADIUS - 1.);
    let lo = -LIMIT - small.min(large);
    let hi = LIMIT - small.max(large);
    if lo <= hi && nominal_itd.is_finite() && total_itd.is_finite() {
        nominal_itd.max(lo).min(hi)
    } else {
        0.
    }
}

pub fn n3d_scale(n: u8) -> f32 {
    (2. * n as f32 + 1.).sqrt()
}

/// ACN / SN3D, with positive azimuth to the left and positive elevation
/// above the horizontal. The first four coefficients are W, left, up, front.
pub fn encode(az: f32, el: f32, order: u8) -> [f32; PLANES] {
    let mut out = [0.; PLANES];
    if !az.is_finite() || !el.is_finite() {
        return out;
    }
    // Closed forms of the real associated Legendre polynomials through
    // degree four. Compute the angles only once and keep the common
    // Cartesian products in f64 until the final coefficient conversion.
    let (sa, ca) = f64::from(az).sin_cos();
    let (z, r) = f64::from(el).sin_cos();
    let (x, y) = (r * ca, r * sa);
    out[0] = 1.;
    if order == 0 {
        return out;
    }
    out[1] = y as f32;
    out[2] = z as f32;
    out[3] = x as f32;
    if order == 1 {
        return out;
    }
    let (xx, yy, zz, xy) = (x * x, y * y, z * z, x * y);
    let (s2, c2) = (2. * xy, xx - yy);
    let d22 = 3_f64.sqrt() / 2.;
    out[4] = (d22 * s2) as f32;
    out[5] = (3_f64.sqrt() * y * z) as f32;
    out[6] = ((3. * zz - 1.) / 2.) as f32;
    out[7] = (3_f64.sqrt() * x * z) as f32;
    out[8] = (d22 * c2) as f32;
    if order == 2 {
        return out;
    }
    let (s3, c3) = (y * (3. * xx - yy), x * (xx - 3. * yy));
    let d31 = (3_f64 / 8.).sqrt() * (5. * zz - 1.);
    let d32 = 15_f64.sqrt() / 2. * z;
    let d33 = (5_f64 / 8.).sqrt();
    out[9] = (d33 * s3) as f32;
    out[10] = (d32 * s2) as f32;
    out[11] = (d31 * y) as f32;
    out[12] = (z * (5. * zz - 3.) / 2.) as f32;
    out[13] = (d31 * x) as f32;
    out[14] = (d32 * c2) as f32;
    out[15] = (d33 * c3) as f32;
    if order == 3 {
        return out;
    }
    let d41 = (5_f64 / 8.).sqrt() * z * (7. * zz - 3.);
    let d42 = 5_f64.sqrt() / 4. * (7. * zz - 1.);
    let d43 = (35_f64 / 8.).sqrt() * z;
    let d44 = 35_f64.sqrt() / 8.;
    out[16] = (d44 * 2. * s2 * c2) as f32;
    out[17] = (d43 * s3) as f32;
    out[18] = (d42 * s2) as f32;
    out[19] = (d41 * y) as f32;
    out[20] = ((zz * (35. * zz - 30.) + 3.) / 8.) as f32;
    out[21] = (d41 * x) as f32;
    out[22] = (d42 * c2) as f32;
    out[23] = (d43 * c3) as f32;
    out[24] = (d44 * (c2 * c2 - s2 * s2)) as f32;
    out
}

/// Source-local propagation delays and motion endpoints. The decoding
/// filters are shared across all sources in the bus.
#[derive(Default, Clone)]
pub(crate) struct SourceState {
    delay: DelayPair<64>,
    world: [f32; 2],
    vertices: Vertices,
    local: [f32; 2],
    residual_valid: [bool; 2],
    weights: [f32; PLANES],
    itd: f32,
    residual: [EarWeights; 2],
    shared: [[f32; MAG_RANK]; 2],
    pub(crate) remaining: usize,
}

impl SourceState {
    pub(crate) fn reset(&mut self) {
        self.delay.reset();
        self.weights = [0.; PLANES];
        self.residual_valid = [false; 2];
        self.remaining = 0;
        self.itd = 0.;
        self.residual = [[[0.; RANK]; 2]; 2];
    }
}

pub(crate) type OrderPair = [Vec<Vec<[f32; 2]>>; 2];

type EarWeights = [[f32; RANK]; 2];
type Vertices = [(usize, f32); 3];

pub(crate) struct Cues([f32; 2], Vertices, [f32; 2]);

impl From<[f32; 2]> for Cues {
    fn from(value: [f32; 2]) -> Self {
        Self(value, [(0, 0.); 3], [0.; 2])
    }
}

impl From<([f32; 2], Vertices, [f32; 2])> for Cues {
    fn from((timing, vertices, local): ([f32; 2], Vertices, [f32; 2])) -> Self {
        Self(timing, vertices, local)
    }
}

/// Low-frequency fit error in head coordinates. Its channels are coefficients
/// of a measured temporal basis. They go directly to the same FIR
/// as the rotated sound field without undergoing a second rotation.
struct Residual {
    mix: [Motion<RANK>; 2],
    planes: Vec<f32>,
    retired: Retired,
}

impl Residual {
    fn new(frames: usize) -> Self {
        Self {
            mix: std::array::from_fn(|_| Motion::new()),
            planes: vec![0.; 2 * RANK * frames],
            retired: Retired::new(RANK),
        }
    }

    fn stage(&mut self, next: EarWeights, previous: &mut EarWeights, slot: usize, fresh: bool) {
        for (ear, motion) in self.mix.iter_mut().enumerate() {
            motion.from[slot] = if fresh { next[ear] } else { previous[ear] };
            motion.to[slot] = next[ear];
        }
        *previous = next;
    }
}

struct Decoder {
    residual: Option<Box<Residual>>,
    fir: StereoFir,
    channels: usize,
    tail: usize,
    start: f32,
    target: f32,
}

impl Decoder {
    fn reset(&mut self) {
        if let Some(field) = &mut self.residual {
            field.retired.reset();
        }
        self.fir.reset();
        self.tail = 0;
        self.start = 0.;
        self.target = 0.;
    }

    fn active(&self) -> bool {
        self.start != 0. || self.target != 0.
    }

    fn weight(&self, phase: f32) -> f32 {
        self.start + phase * (self.target - self.start)
    }
}

/// Circular accumulation of delayed sources in their respective bases. Disposable
/// source IDs can be reused immediately, even with one-frame callbacks.
struct Retired {
    planes: Vec<f32>,
    head: usize,
    remaining: usize,
}

impl Retired {
    fn new(channels: usize) -> Self {
        Self {
            planes: vec![0.; 2 * channels * ALIGNMENT_TAIL],
            head: 0,
            remaining: 0,
        }
    }

    fn reset(&mut self) {
        self.planes.fill(0.);
        self.remaining = 0;
        self.head = 0;
    }

    fn add(&mut self, ear: usize, weights: &[f32], samples: &[f32]) {
        let Some(last) = samples.iter().rposition(|&s| s != 0.) else {
            return;
        };
        let samples = &samples[..=last];
        let offset = ear * weights.len() * ALIGNMENT_TAIL;
        for (plane, &w) in self.planes[offset..]
            .chunks_exact_mut(ALIGNMENT_TAIL)
            .zip(weights)
        {
            if w != 0. {
                let (before, after) = plane.split_at_mut(self.head);
                let (a, b) = samples.split_at(after.len().min(samples.len()));
                for (dst, src) in [(after, a), (before, b)] {
                    for (y, &x) in dst.iter_mut().zip(src) {
                        *y += w * x;
                    }
                }
            }
        }
        self.remaining = self.remaining.max(samples.len());
    }

    fn mix_into(&mut self, dst: &mut [f32], frames: usize, channels: usize) {
        let n = self.remaining.min(frames);
        if n == 0 {
            return;
        }
        let first = n.min(ALIGNMENT_TAIL - self.head);
        let stored = self.planes.len() / (2 * ALIGNMENT_TAIL);
        for (i, plane) in self.planes.chunks_exact_mut(ALIGNMENT_TAIL).enumerate() {
            let ch = i % stored;
            let start = (i / stored * channels + ch) * frames;
            let (before, after) = plane.split_at_mut(self.head);
            for (src, offset) in [(&mut after[..first], 0), (&mut before[..n - first], first)] {
                if ch < channels {
                    for (y, &x) in dst[start + offset..].iter_mut().zip(src.iter()) {
                        *y += x;
                    }
                }
                src.fill(0.);
            }
        }
        self.head = (self.head + n) % ALIGNMENT_TAIL;
        self.remaining -= n;
    }
}

struct Motion<const C: usize> {
    dispatch: nsp_vector::Dispatch,
    from: [[f32; C]; BATCH],
    to: [[f32; C]; BATCH],
}

impl<const C: usize> Motion<C> {
    fn new() -> Self {
        Self {
            dispatch: nsp_vector::Dispatch::default(),
            from: [[0.; C]; BATCH],
            to: [[0.; C]; BATCH],
        }
    }

    fn mix(&self, n: usize, planes: &mut [f32], input: &[f32], ramp: &[f32]) {
        match n {
            1 => self.accumulate::<1>(planes, input, ramp),
            2 => self.accumulate::<2>(planes, input, ramp),
            3 => self.accumulate::<3>(planes, input, ramp),
            BATCH => self.dispatch.run(
                #[inline(always)]
                move || self.accumulate::<BATCH>(planes, input, ramp),
            ),
            _ => (),
        }
    }

    // The world-space motion is identical for both ears. Reuse each
    // interpolated gain without changing the order of the source sum.
    #[inline(never)]
    fn mix_bilateral(
        &self,
        count: usize,
        planes: &mut [f32],
        left: &[f32],
        right: &[f32],
        ramp: &[f32],
    ) {
        match count {
            1 => self.bilateral::<1>(planes, left, right, ramp),
            2 => self.bilateral::<2>(planes, left, right, ramp),
            3 => self.bilateral::<3>(planes, left, right, ramp),
            BATCH => self.dispatch.run(
                #[inline(always)]
                move || self.bilateral::<BATCH>(planes, left, right, ramp),
            ),
            _ => (),
        }
    }

    #[inline(always)]
    fn bilateral<const N: usize>(
        &self,
        planes: &mut [f32],
        left: &[f32],
        right: &[f32],
        ramp: &[f32],
    ) {
        let n = ramp.len();
        let x: [&[f32]; N] = std::array::from_fn(|i| &left[i * n..(i + 1) * n]);
        let y: [&[f32]; N] = std::array::from_fn(|i| &right[i * n..(i + 1) * n]);
        let (l, r) = planes.split_at_mut(planes.len() / 2);
        for (k, (cl, cr)) in l.chunks_exact_mut(n).zip(r.chunks_exact_mut(n)).enumerate() {
            let a: [f32; N] = std::array::from_fn(|i| self.from[i][k]);
            let d: [f32; N] = std::array::from_fn(|i| self.to[i][k] - a[i]);
            if d.iter().any(|&v| v != 0.) {
                for j in 0..n {
                    let t = ramp[j];
                    let mut u = cl[j];
                    let mut v = cr[j];
                    for i in 0..N {
                        let g = a[i] + d[i] * t;
                        u += x[i][j] * g;
                        v += y[i][j] * g;
                    }
                    cl[j] = u;
                    cr[j] = v;
                }
            } else if a.iter().any(|&v| v != 0.) {
                for j in 0..n {
                    let mut u = cl[j];
                    let mut v = cr[j];
                    for i in 0..N {
                        u += x[i][j] * a[i];
                        v += y[i][j] * a[i];
                    }
                    cl[j] = u;
                    cr[j] = v;
                }
            }
        }
    }

    /// Sum up to four sources while each destination sample is in a register.
    /// Source order is unchanged. A shared time ramp avoids an integer-to-float
    /// conversion per sample, channel and ear in the moving-source case.
    #[inline(always)]
    fn accumulate<const N: usize>(&self, planes: &mut [f32], input: &[f32], ramp: &[f32]) {
        let n = ramp.len();
        const TILE: usize = 32;
        let packed = N == BATCH && self.dispatch.wide() && n.is_multiple_of(TILE);
        let x: [&[f32]; N] = std::array::from_fn(|i| &input[i * n..(i + 1) * n]);
        for (k, channel) in planes.chunks_exact_mut(n).enumerate() {
            let a: [f32; N] = std::array::from_fn(|i| self.from[i][k]);
            let d: [f32; N] = std::array::from_fn(|i| self.to[i][k] - a[i]);
            if d.iter().any(|&v| v != 0.) {
                // Keep four vectors of output live while visiting each
                // source in order. A whole tile needs no scalar cleanup
                // loop, leaving room for the gain ramps in AVX2 registers.
                if packed {
                    let blocks = channel.as_chunks_mut::<TILE>().0;
                    let times = ramp.as_chunks::<TILE>().0;
                    for (index, (dst, time)) in blocks.iter_mut().zip(times).enumerate() {
                        let offset = index * TILE;
                        let mut sum = *dst;
                        for i in 0..N {
                            let row = &x[i][offset..][..TILE];
                            for k in 0..TILE {
                                sum[k] += row[k] * (a[i] + d[i] * time[k]);
                            }
                        }
                        *dst = sum;
                    }
                    continue;
                }
                // A bounded range lets LLVM vectorize the four-source
                // ramp even with checked integer overflow in test builds.
                for j in 0..n {
                    let t = ramp[j];
                    let mut y = channel[j];
                    for i in 0..N {
                        y += x[i][j] * (a[i] + d[i] * t);
                    }
                    channel[j] = y;
                }
            } else if a.iter().any(|&v| v != 0.) {
                for (j, dst) in channel.iter_mut().enumerate() {
                    let mut y = *dst;
                    for i in 0..N {
                        y += x[i][j] * a[i];
                    }
                    *dst = y;
                }
            }
        }
    }
}

/// MagLS-PC uses one common set of head-relative LF modes per order.
/// Radius banks consume the same modes, so a fractional radius still only
/// needs one projection and one scalar bus per active order.
struct SharedOrder {
    motion: Motion<MAG_RANK>,
    planes: Vec<f32>,
    start: [f32; 3],
    end: [f32; 3],
    active: bool,
    envelope: Vec<f32>,
    changing: bool,
    edit: [[f32; MAG_RANK]; BATCH],
    carrier: usize,
    fade: Vec<f32>,
    fading: bool,
}

impl SharedOrder {
    fn new(frames: usize) -> Self {
        Self {
            motion: Motion::new(),
            planes: vec![0.; MAG_RANK * frames],
            start: [0.; 3],
            end: [0.; 3],
            active: false,
            envelope: vec![0.; frames],
            changing: false,
            edit: [[0.; MAG_RANK]; BATCH],
            carrier: 0,
            fade: vec![0.; frames],
            fading: false,
        }
    }

    /// Normalize within the order. The outer fade already multiplies both
    /// the ACNs and supplements by this order's share of the whole scene.
    fn begin(&mut self, banks: &[Decoder], index: usize, window: &[f32], phase: usize) {
        self.active = banks.iter().skip(index).step_by(2).any(Decoder::active);
        if !self.active {
            return;
        }
        self.planes.fill(0.);

        // All radii have exactly the same LF basis. Route the summed LF
        // input to one active FIR only. A previous FIR keeps its history,
        // so changing this assignment never drops an earlier arrival.
        let mut start = 0.;
        let mut target = 0.;
        self.carrier = index;
        for k in [index, index + 2, index + 4] {
            let b = &banks[k];
            start += b.start;
            target += b.target;
            let best = &banks[self.carrier];
            if b.target > best.target || (b.target == best.target && b.start > best.start) {
                self.carrier = k;
            }
        }
        self.fading = start != 1. || target != 1.;
        if self.fading {
            for (i, v) in self.fade.iter_mut().enumerate() {
                let t = window[(phase + i + 1).min(CHANGE_FRAMES)];
                *v = start + (target - start) * t;
            }
        }
        let gains = |at: usize| {
            let t = window[at.min(CHANGE_FRAMES)];
            let mut v: [f32; 3] = std::array::from_fn(|i| banks[2 * i + index].weight(t));
            let sum = v.iter().sum::<f32>();
            if sum > 0. {
                for g in &mut v {
                    *g /= sum;
                }
            }
            v
        };
        self.start = gains(phase);
        self.end = gains(phase + self.envelope.len());
        // At the birth or retirement of a bank, radii are determined
        // entirely by the endpoint with a nonzero contribution.
        if self.start == [0.; 3] {
            self.start = self.end;
        }
        if self.end == [0.; 3] {
            self.end = self.start;
        }
        self.changing = self.start != self.end;
        if self.changing {
            let delta: [f32; 3] = std::array::from_fn(|i| self.end[i] - self.start[i]);
            let mut j = 0;
            for i in 1..3 {
                if delta[i].abs() > delta[j].abs() {
                    j = i;
                }
            }
            for (i, t) in self.envelope.iter_mut().enumerate() {
                *t = ((gains(phase + i + 1)[j] - self.start[j]) / delta[j]).clamp(0., 1.);
            }
        }
    }
    /// During a radius edit, motion and gain have separate clocks. Fuse
    /// both ramps so that the contribution visits each plane only once.
    #[inline(never)]
    fn mix_edit<const N: usize>(&mut self, input: &[f32], ramp: &[f32]) {
        let n = ramp.len();
        // Check the common extent once so the compiler can vectorize the
        // sample loop even when overflow checking is enabled.
        let envelope = &self.envelope[..n];
        let x: [&[f32]; N] = std::array::from_fn(|i| &input[i * n..(i + 1) * n]);
        for (k, channel) in self.planes.chunks_exact_mut(n).enumerate() {
            let a: [f32; N] = std::array::from_fn(|i| self.motion.from[i][k]);
            let d: [f32; N] = std::array::from_fn(|i| self.motion.to[i][k] - a[i]);
            let e: [f32; N] = std::array::from_fn(|i| self.edit[i][k]);
            // A radius edit alone needs only its own gain envelope. The
            // position ramp is positive, so a signed zero delta is unchanged.
            if d == [0.; N] {
                let start: [f32; N] = std::array::from_fn(|i| a[i] + d[i]);
                for j in 0..n {
                    let mut y = channel[j];
                    for i in 0..N {
                        y += x[i][j] * (start[i] + e[i] * envelope[j]);
                    }
                    channel[j] = y;
                }
                continue;
            }
            for j in 0..n {
                let mut y = channel[j];
                for i in 0..N {
                    y += x[i][j] * (a[i] + d[i] * ramp[j] + e[i] * envelope[j]);
                }
                channel[j] = y;
            }
        }
    }
}

struct Shared {
    models: Arc<[MagCorrection; 2]>,
    orders: [SharedOrder; 2],
}

impl Shared {
    fn stage(
        &mut self,
        state: &mut SourceState,
        vertices: Vertices,
        local: [f32; 2],
        slot: usize,
        fresh: bool,
    ) {
        let moved = !fresh && (state.local != local || state.vertices != vertices);
        for (i, (order, model)) in self.orders.iter_mut().zip(self.models.iter()).enumerate() {
            if !order.active {
                state.residual_valid[i] = false;
                continue;
            }
            let [az, el] = local;
            let previous = if state.residual_valid[i] {
                state.shared[i]
            } else {
                let (p, [a, e]) = if fresh {
                    (vertices, local)
                } else {
                    (state.vertices, state.local)
                };
                model.interpolate(p, a, e, order.start)
            };
            let [position, next] = match (moved, order.changing) {
                (true, true) => model.interpolate_pair(vertices, az, el, [order.start, order.end]),
                (true, false) => [model.interpolate(vertices, az, el, order.start); 2],
                (false, true) => [previous, model.interpolate(vertices, az, el, order.end)],
                (false, false) => [previous; 2],
            };
            order.motion.from[slot] = previous;
            order.motion.to[slot] = position;
            if order.changing {
                order.edit[slot] = std::array::from_fn(|k| next[k] - position[k]);
            }
            state.shared[i] = next;
            state.residual_valid[i] = true;
        }
        state.local = local;
        state.vertices = vertices;
    }

    fn flush(&mut self, count: usize, input: &[f32], ramp: &[f32]) {
        for order in &mut self.orders {
            if !order.active {
                continue;
            }
            if order.changing {
                match count {
                    1 => order.mix_edit::<1>(input, ramp),
                    2 => order.mix_edit::<2>(input, ramp),
                    3 => order.mix_edit::<3>(input, ramp),
                    BATCH => order.mix_edit::<BATCH>(input, ramp),
                    _ => (),
                }
            } else {
                order.motion.mix(count, &mut order.planes, input, ramp);
            }
        }
    }
}

pub(crate) struct HoaBus {
    shared: Option<Box<Shared>>,
    corrections: Option<Arc<[Correction; 2]>>,
    frames: usize,
    ears: usize,
    channels: usize,
    radius_delta: f32,
    pose: HeadPose,
    rotation: Rotation,
    decoders: Vec<Decoder>,
    // Shared time axis and complementary order/radius transition.
    ramp: Vec<f32>,
    window: Vec<f32>,
    transition: usize,
    fresh: bool,
    active: bool,
    planes: Vec<f32>,
    weighted: Vec<f32>,
    envelope: Vec<f32>,
    // Keep the original source boundaries even when zero arrivals take
    // no mix slot. Native ACNs can enter just before the final short batch.
    staged: usize,
    queued: usize,
    motion: Motion<PLANES>,
    mono: Vec<f32>,
    left: Vec<f32>,
    right: Vec<f32>,
    retired: Retired,
}

impl HoaBus {
    /// One reference-radius pair for BiMagLS. MagLS-PC has no separate
    /// arrival times, so it uses pairs for 70, 87.5 and 110 mm respectively.
    pub(crate) fn new(
        frames: usize,
        order: u8,
        mode: DecoderMode,
        filters: &[OrderPair],
    ) -> Result<Self, BinauralError> {
        Self::with_corrections(frames, order, mode, filters, None)
    }

    pub(crate) fn with_corrections(
        frames: usize,
        order: u8,
        mode: DecoderMode,
        filters: &[OrderPair],
        corrections: Option<Arc<[Correction; 2]>>,
    ) -> Result<Self, BinauralError> {
        Self::build(frames, order, mode, filters, corrections, None)
    }

    pub(crate) fn with_mag_corrections(
        frames: usize,
        order: u8,
        filters: &[OrderPair],
        corrections: Arc<[MagCorrection; 2]>,
    ) -> Result<Self, BinauralError> {
        Self::build(
            frames,
            order,
            DecoderMode::MagLsPc,
            filters,
            None,
            Some(corrections),
        )
    }

    fn build(
        frames: usize,
        order: u8,
        mode: DecoderMode,
        filters: &[OrderPair],
        corrections: Option<Arc<[Correction; 2]>>,
        shared: Option<Arc<[MagCorrection; 2]>>,
    ) -> Result<Self, BinauralError> {
        let bilateral = matches!(mode, DecoderMode::BiMagLs);
        let extra = if let Some(pair) = &corrections {
            let vertices = pair[0].weights.len();
            if !bilateral
                || vertices == 0
                || pair.iter().any(|c| {
                    c.filters.len() != RANK
                        || c.weights.len() != vertices
                        || c.weights.iter().flatten().flatten().any(|v| !v.is_finite())
                })
            {
                return Err(BinauralError::InvalidConfig(
                    "Invalid measured HOA correction".into(),
                ));
            }
            RANK
        } else if let Some(models) = &shared {
            let vertices = models[0].vertices();
            if bilateral
                || vertices == 0
                || models
                    .iter()
                    .any(|m| m.filters.len() != MAG_RANK || m.vertices() != vertices)
            {
                return Err(BinauralError::InvalidConfig(
                    "Invalid shared HOA correction".into(),
                ));
            }
            MAG_RANK
        } else {
            0
        };
        let ears = if bilateral { 2 } else { 1 };
        if !(1..=4096).contains(&frames)
            || !matches!(order, 3 | 4)
            || filters.len() != if bilateral { 1 } else { 3 }
        {
            return Err(BinauralError::InvalidConfig(
                "Invalid HOA bus dimensions".into(),
            ));
        }
        let mut decoders = Vec::with_capacity(filters.len() * 2);
        for pair in filters {
            for (index, (ir, channels)) in pair.iter().zip([16, 25]).enumerate() {
                if ir.len() != channels {
                    return Err(BinauralError::InvalidConfig(
                        "Mismatched HOA filter order".into(),
                    ));
                }
                let (fir, residual) = if let Some(c) = &corrections {
                    (
                        StereoFir::with_residual(ir, &c[index].filters)?,
                        Some(Box::new(Residual::new(frames))),
                    )
                } else if let Some(models) = &shared {
                    (
                        StereoFir::with_shared_residual(ir, &models[index].filters)?,
                        None,
                    )
                } else {
                    (StereoFir::new(ir, bilateral)?, None)
                };
                decoders.push(Decoder {
                    channels,
                    fir,
                    residual,
                    tail: 0,
                    start: 0.,
                    target: 0.,
                });
            }
        }
        let n = frames.max(ALIGNMENT_TAIL);
        Ok(Self {
            frames,
            ears,
            channels: 0,
            radius_delta: 0.,
            pose: HeadPose::default(),
            rotation: Rotation::new(4),
            shared: shared.map(|models| {
                Box::new(Shared {
                    models,
                    orders: std::array::from_fn(|_| SharedOrder::new(frames)),
                })
            }),
            corrections,
            decoders,
            ramp: (1..=frames).map(|i| i as f32 / frames as f32).collect(),
            window: (0..=CHANGE_FRAMES)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / CHANGE_FRAMES as f32).cos())
                .collect(),
            transition: CHANGE_FRAMES,
            fresh: true,
            active: false,
            planes: vec![0.; PLANES * frames * ears],
            weighted: vec![0.; (PLANES + extra) * frames * ears],
            envelope: vec![0.; frames],
            staged: 0,
            queued: 0,
            motion: Motion::new(),
            mono: vec![0.; n],
            left: vec![0.; BATCH * frames + ALIGNMENT_TAIL],
            right: vec![0.; BATCH * frames + ALIGNMENT_TAIL],
            retired: Retired::new(if bilateral { PLANES } else { 0 }),
        })
    }

    pub(crate) fn reset(&mut self) {
        for bank in &mut self.decoders {
            bank.reset();
        }
        self.rotation.reset();
        self.retired.reset();
        self.transition = CHANGE_FRAMES;
        self.fresh = true;
        self.active = false;
        self.staged = 0;
        self.queued = 0;
        self.channels = 0;
    }

    pub(crate) fn tail_frames(&self) -> usize {
        let fir = self
            .decoders
            .iter()
            .map(|d| d.fir.tail_frames())
            .max()
            .unwrap_or(0);
        fir + if self.ears == 2 { ALIGNMENT_TAIL } else { 0 }
    }

    pub(crate) fn begin(&mut self, order: u8, radius: f32, pose: &HeadPose) {
        if !matches!(order, 3 | 4) || !(MIN_RADIUS..=MAX_RADIUS).contains(&radius) {
            self.channels = 0;
            return;
        }
        self.radius_delta = radius / PREPARED_RADIUS - 1.;
        self.pose = *pose;
        let mut targets = [0.; 6];
        let index = usize::from(order - 3);
        if self.ears == 2 {
            targets[index] = 1.;
        } else {
            let (first, a, b) = if radius < PREPARED_RADIUS {
                (index, MIN_RADIUS, PREPARED_RADIUS)
            } else {
                (index + 2, PREPARED_RADIUS, MAX_RADIUS)
            };
            let t = (radius - a) / (b - a);
            targets[first] = 1. - t;
            targets[first + 2] = t;
        }
        if self.fresh
            || self
                .decoders
                .iter()
                .zip(targets)
                .any(|(d, t)| d.target != t)
        {
            let phase = self.window[self.transition];
            for (bank, t) in self.decoders.iter_mut().zip(targets) {
                bank.start = if self.fresh { t } else { bank.weight(phase) };
                bank.target = t;
            }
            self.transition = if self.fresh { CHANGE_FRAMES } else { 0 };
            self.fresh = false;
        }
        self.channels = if self
            .decoders
            .iter()
            .any(|d| d.channels == PLANES && d.active())
        {
            PLANES
        } else {
            16
        };
        if let Some(shared) = &mut self.shared {
            for (index, order) in shared.orders.iter_mut().enumerate() {
                order.begin(&self.decoders, index, &self.window, self.transition);
            }
        }
        self.planes[..self.channels * self.ears * self.frames].fill(0.);
        self.staged = 0;
        self.queued = 0;
        self.active = self.retired.remaining != 0;
        for bank in &mut self.decoders {
            if bank.active()
                && let Some(r) = &mut bank.residual
            {
                r.planes.fill(0.);
            }
        }
    }

    /// Already validated in process_block_with_hoa. An arbitrary sound field
    /// has neither a per-source arrival time nor a mesh steering direction.
    /// Mix its ACNs once, before the same rotation as world-space objects.
    pub(crate) fn add_native(&mut self, scenes: &[HoaSceneSlice<'_>]) {
        if scenes.is_empty() {
            return;
        }
        debug_assert_eq!(self.ears, 1);
        self.active = true;
        for scene in scenes {
            debug_assert!(scene.channels.len() <= self.channels);
            let gain = crate::audible_gain(scene.gain);
            if gain == 0. {
                continue;
            }
            let floor = crate::pcm_threshold(gain);
            let gain = gain * crate::SPATIAL_SCALE;
            for (out, &plane) in self
                .planes
                .chunks_exact_mut(self.frames)
                .zip(scene.channels)
            {
                for (dst, &x) in out.iter_mut().zip(plane) {
                    *dst += gain * crate::flush_pcm(x, floor);
                }
            }
        }
    }

    /// `world` is the translated source direction before head rotation.
    /// `side` and the ITD cues refer to that same direction in head axes.
    /// The signed R-L pair is [total ITD, propagation ITD] in samples at
    /// PREPARED_RADIUS. The first value sets the live head-size slope. The
    /// second excludes the differential delay of the minimum-phase kernels.
    pub(crate) fn add(
        &mut self,
        state: &mut SourceState,
        input: &[f32],
        gain: f32,
        world: [f32; 2],
        side: f32,
        cues: impl Into<Cues>,
    ) {
        let Cues([total_itd, nominal_itd], vertices, [az, el]) = cues.into();
        let count = self
            .corrections
            .as_ref()
            .map(|c| c[0].weights.len())
            .or_else(|| self.shared.as_ref().map(|s| s.models[0].vertices()));
        if self.channels == 0
            || input.len() != self.frames
            || !world.iter().all(|x| x.is_finite())
            || !gain.is_finite()
            || !side.is_finite()
            || !nominal_itd.is_finite()
            || !total_itd.is_finite()
            || !az.is_finite()
            || !el.is_finite()
            || count.is_some_and(|len| vertices.iter().any(|&(i, w)| !w.is_finite() || i >= len))
        {
            return;
        }
        self.active = true;
        let n = self.frames;
        // W = 1 for every valid direction, including both poles.
        let fresh = state.weights[0] == 0.;
        let weights = if !fresh && world == state.world {
            state.weights
        } else {
            state.world = world;
            // Near an axis the normalized direction itself can be
            // subnormal. Keep such weights out of every inner MAC.
            encode(world[0], world[1], 4).map(|x| crate::flush_pcm(x, crate::PCM_FLOOR.to_bits()))
        };
        if fresh {
            state.weights = weights;
        }
        // Apply gain before the arrival history. The single-bus decoder
        // can scale straight into its batch slot without a scratch copy.
        let scale_into = |dst: &mut [f32]| {
            if gain == 1. {
                dst.copy_from_slice(input);
            } else {
                for (y, &x) in dst.iter_mut().zip(input) {
                    *y = gain * x;
                }
            }
        };
        let offset = self.queued * n;
        self.motion.from[self.queued] = state.weights;
        self.motion.to[self.queued] = weights;
        if let Some(models) = &self.corrections {
            // Skip repeated mesh projections for stationary sources. If
            // a dormant order wakes during motion, recover its exact start
            // from the last head-relative location before staging this block.
            let unchanged = !fresh && state.local == [az, el] && vertices == state.vertices;
            for (i, (bank, model)) in self.decoders.iter_mut().zip(models.iter()).enumerate() {
                if !bank.active() {
                    state.residual_valid[i] &= unchanged;
                    continue;
                }
                if let Some(field) = &mut bank.residual {
                    let previous = &mut state.residual[i];
                    if !state.residual_valid[i] && !fresh {
                        *previous =
                            model.interpolate(state.vertices, state.local[0], state.local[1]);
                    }
                    let current = if unchanged {
                        *previous
                    } else {
                        model.interpolate(vertices, az, el)
                    };
                    field.stage(current, previous, self.queued, fresh);
                    state.residual_valid[i] = true;
                }
            }
            state.local = [az, el];
            state.vertices = vertices;
        }
        if let Some(shared) = &mut self.shared {
            shared.stage(state, vertices, [az, el], self.queued, fresh);
        }
        if self.ears == 2 {
            let base_itd = if self.corrections.is_some() {
                prealignment(nominal_itd, total_itd)
            } else {
                2. * PREPARED_RADIUS * SAMPLE_RATE_HZ as f32 / 343. * side
            };
            let itd = base_itd + self.radius_delta * total_itd;
            let first = if fresh { itd } else { state.itd };
            let input = if gain == 1. {
                input
            } else {
                scale_into(&mut self.mono[..n]);
                &self.mono[..n]
            };
            state.delay.process(
                input,
                BILATERAL_BASE,
                first,
                itd,
                &mut self.left[offset..offset + n],
                &mut self.right[offset..offset + n],
            );
            state.itd = itd;
            state.remaining = ALIGNMENT_TAIL;
        } else {
            scale_into(&mut self.left[offset..offset + n]);
        }
        state.weights = weights;
        // Advance both motion endpoints and the entire delay line before
        // looking for silence. A muted source can still have arrivals in
        // either ear. Treat only exact signed zero as absent.
        let has_audio = |x: &[f32]| {
            x[0].to_bits() << 1 != 0 || x.iter().fold(0, |bits, v| bits | v.to_bits()) << 1 != 0
        };
        if has_audio(&self.left[offset..offset + n])
            || (self.ears == 2 && has_audio(&self.right[offset..offset + n]))
        {
            self.queued += 1;
        }
        self.staged += 1;
        if self.staged == BATCH {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.staged = 0;
        if self.queued == 0 {
            return;
        }
        let width = self.frames * self.channels;
        let planes = &mut self.planes[..width * self.ears];
        if self.ears == 2 {
            self.motion
                .mix_bilateral(self.queued, planes, &self.left, &self.right, &self.ramp);
        } else {
            self.motion.mix(self.queued, planes, &self.left, &self.ramp);
        }
        for bank in &mut self.decoders {
            if bank.active()
                && let Some(r) = &mut bank.residual
            {
                for ((out, input), motion) in r
                    .planes
                    .chunks_exact_mut(self.frames * RANK)
                    .zip([&self.left, &self.right])
                    .zip(&r.mix)
                {
                    motion.mix(self.queued, out, input, &self.ramp);
                }
            }
        }
        if let Some(shared) = &mut self.shared {
            shared.flush(self.queued, &self.left, &self.ramp);
        }
        self.queued = 0;
    }

    /// Call once before reusing a retired slot, during the first absent
    /// block. Save future arrivals as ACNs so they follow subsequent poses
    /// and run through the same continuous decoding FIR as active sources.
    pub(crate) fn drain(&mut self, state: &mut SourceState) {
        if self.ears == 2 && state.remaining != 0 {
            let n = ALIGNMENT_TAIL;
            // A queued group can be live when another source retires.
            // Reserve a separate suffix so neither ear overwrites that group.
            let offset = BATCH * self.frames;
            self.mono[..n].fill(0.);
            state.delay.process(
                &self.mono[..n],
                BILATERAL_BASE,
                state.itd,
                state.itd,
                &mut self.left[offset..],
                &mut self.right[offset..],
            );
            self.retired.add(0, &state.weights, &self.left[offset..]);
            self.retired.add(1, &state.weights, &self.right[offset..]);
            self.active |= self.retired.remaining != 0;
            if let Some(models) = &self.corrections {
                for (i, (bank, model)) in self.decoders.iter_mut().zip(models.iter()).enumerate() {
                    if let Some(field) = &mut bank.residual {
                        // A change of order can happen while this tail is
                        // pending. Capture both sets at the final direction.
                        let weights = if state.residual_valid[i] {
                            state.residual[i]
                        } else {
                            model.interpolate(state.vertices, state.local[0], state.local[1])
                        };
                        field.retired.add(0, &weights[0], &self.left[offset..]);
                        field.retired.add(1, &weights[1], &self.right[offset..]);
                    }
                }
            }
        }
        state.reset();
    }

    pub(crate) fn finish_add(&mut self, out: &mut [[f32; 2]]) {
        let n = self.frames;
        if self.channels == 0 || out.len() != n {
            return;
        }
        let width = n * self.channels;
        self.flush();
        let planes = &mut self.planes[..width * self.ears];
        self.retired.mix_into(planes, n, self.channels);
        self.rotation.process(planes, n, &self.pose);
        // Crossfade the FIR inputs so filters emit their complete tails,
        // even if a new edit reverses a transition.
        for (index, bank) in self.decoders.iter_mut().enumerate() {
            let size = n * bank.channels;
            let active = bank.active();
            let shared = self.shared.as_ref().map(|s| &s.orders[index % 2]);
            let acns_only = shared.is_some_and(|s| s.carrier != index);
            let extra = if let Some(field) = &mut bank.residual {
                field.retired.mix_into(&mut field.planes, n, RANK);
                Some((&field.planes, n * RANK))
            } else {
                shared
                    .filter(|s| s.carrier == index)
                    .map(|s| (&s.planes, n * MAG_RANK))
            };
            let stride = size + extra.map_or(0, |(_, width)| width);
            let len = stride * self.ears;
            if !self.active || !active {
                if bank.tail != 0 {
                    let count = if shared.is_some() { size } else { len };
                    self.weighted[..count].fill(0.);
                    if shared.is_some() {
                        bank.fir.process_acn_add(&self.weighted[..count], out);
                    } else {
                        bank.fir.process_add(&self.weighted[..count], out);
                    }
                    bank.tail = bank.tail.saturating_sub(n);
                    if bank.tail == 0 {
                        bank.fir.reset();
                    }
                }
                continue;
            }
            let full = bank.start == 1. && bank.target == 1.;
            if full && extra.is_none() && self.channels == bank.channels {
                if acns_only {
                    bank.fir.process_acn_add(planes, out);
                } else {
                    bank.fir.process_add(planes, out);
                }
            } else {
                // Pack unrotated measured corrections immediately after the
                // ACNs of each ear. Each order uses its own measured basis.
                let weighted = &mut self.weighted[..len];
                for (ear, (dst, src)) in weighted
                    .chunks_exact_mut(stride)
                    .zip(planes.chunks_exact(width))
                    .enumerate()
                {
                    dst[..size].copy_from_slice(&src[..size]);
                    if let Some((rows, len)) = extra {
                        dst[size..].copy_from_slice(&rows[ear * len..(ear + 1) * len]);
                    }
                }
                if !full {
                    for (i, weight) in self.envelope.iter_mut().enumerate() {
                        *weight =
                            bank.weight(self.window[(self.transition + i + 1).min(CHANGE_FRAMES)]);
                    }
                    let scaled = if shared.is_some() {
                        &mut weighted[..size]
                    } else {
                        &mut *weighted
                    };
                    for channel in scaled.chunks_exact_mut(n) {
                        for (v, &w) in channel.iter_mut().zip(&self.envelope) {
                            *v *= w;
                        }
                    }
                }
                if acns_only {
                    bank.fir.process_acn_add(weighted, out);
                } else {
                    if let Some(s) = shared
                        && s.fading
                    {
                        for row in weighted[size..].chunks_exact_mut(n) {
                            for (v, &w) in row.iter_mut().zip(&s.fade) {
                                *v *= w;
                            }
                        }
                    }
                    bank.fir.process_add(weighted, out);
                }
            }
            bank.tail = bank.fir.tail_frames();
        }
        if self.transition < CHANGE_FRAMES {
            self.transition = (self.transition + n).min(CHANGE_FRAMES);
            if self.transition == CHANGE_FRAMES {
                for bank in &mut self.decoders {
                    bank.start = bank.target;
                }
            }
        }
    }
}

/// Isolated early-reflection spherical-harmonic bus.
///
/// The main `HoaBus` remains the direct Path B decoder.  Early returns are
/// staged in this separate world-frame ring and rotated exactly once at block
/// readout.  Only immutable decoder coefficients are shared by callers.  The
/// ring is fixed-capacity and all scratch storage is allocated by `new`, so
/// render-time calls cannot allocate, lock, or retain source state.
#[cfg(test)]
pub(crate) struct EarlyShBus {
    frames: usize,
    ring: Vec<[f32; EARLY_SH_PLANES]>,
    planes: Vec<f32>,
    cursor: usize,
    rotation: Rotation,
    pose: HeadPose,
    active: bool,
}

#[cfg(test)]
impl EarlyShBus {
    pub(crate) fn new(frames: usize) -> Self {
        let frames = frames.clamp(1, EARLY_SH_RING_FRAMES);
        Self {
            frames,
            ring: vec![[0.; EARLY_SH_PLANES]; EARLY_SH_RING_FRAMES],
            planes: vec![0.; EARLY_SH_PLANES * frames],
            cursor: 0,
            rotation: Rotation::new(EARLY_SH_ORDER),
            pose: HeadPose::default(),
            active: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.ring.fill([0.; EARLY_SH_PLANES]);
        self.planes.fill(0.);
        self.cursor = 0;
        self.rotation.reset();
        self.pose = HeadPose::default();
        self.active = false;
    }

    /// Begin a block.  Rotation is deferred until `finish`, after all sources
    /// have been accumulated in the immutable world frame.
    pub(crate) fn begin(&mut self, pose: &HeadPose) {
        self.pose = *pose;
        self.active = false;
    }

    /// Add a world-frame SH sample at a fixed delay.  `sh` is ACN/N3D order 2
    /// with `[W, Y, Z, X, ...]` layout.  Delays outside the bounded ring are
    /// rejected instead of wrapping into a live block.
    #[cfg(test)]
    pub(crate) fn push(&mut self, delay: usize, sh: [f32; EARLY_SH_PLANES], pcm: &[f32]) {
        if delay >= EARLY_SH_RING_FRAMES || pcm.is_empty() {
            return;
        }
        let limit = pcm.len().min(self.frames);
        for (i, &x) in pcm.iter().take(limit).enumerate() {
            if !x.is_finite() || x == 0. {
                continue;
            }
            let index = (self.cursor + delay + i) & EARLY_SH_RING_MASK;
            let dst = &mut self.ring[index];
            for (d, &v) in dst.iter_mut().zip(sh.iter()) {
                *d += x * v;
            }
            self.active = true;
        }
    }

    /// Convenience path for the first-order world basis used by `route`.
    /// Higher private-order coefficients remain zero and are available for a
    /// future 3OA fallback without changing the public decoder configuration.
    #[cfg(test)]
    pub(crate) fn push_foa(&mut self, delay: usize, basis: [f32; 4], pcm: &[f32], gain: f32) {
        self.push_foa_ramped(delay, basis, pcm, [gain, 0.]);
    }

    #[cfg(test)]
    pub(crate) fn push_foa_ramped(
        &mut self,
        delay: usize,
        basis: [f32; 4],
        pcm: &[f32],
        ramp: [f32; 2],
    ) {
        if delay >= EARLY_SH_RING_FRAMES || pcm.is_empty() {
            return;
        }
        let limit = pcm.len().min(self.frames);
        for (i, &x) in pcm.iter().take(limit).enumerate() {
            let gain = ramp[0] + ramp[1] * (i + 1) as f32;
            if !x.is_finite() || !gain.is_finite() || gain == 0. {
                continue;
            }
            let index = (self.cursor + delay + i) & EARLY_SH_RING_MASK;
            let dst = &mut self.ring[index];
            let value = x * gain;
            for (d, &v) in dst[..4].iter_mut().zip(basis.iter()) {
                *d += value * v;
            }
            self.active = true;
        }
    }

    /// Decode the current world-frame slice and advance the ring cursor.
    pub(crate) fn finish(&mut self, out: &mut [[f32; 2]]) {
        if out.len() != self.frames {
            return;
        }
        if !self.active {
            out.fill([0.; 2]);
            self.cursor = (self.cursor + self.frames) & EARLY_SH_RING_MASK;
            return;
        }
        for (i, frame) in self.planes.chunks_exact_mut(EARLY_SH_PLANES).enumerate() {
            let index = (self.cursor + i) & EARLY_SH_RING_MASK;
            frame.copy_from_slice(&self.ring[index]);
            self.ring[index] = [0.; EARLY_SH_PLANES];
        }
        self.rotation
            .process(&mut self.planes, self.frames, &self.pose);
        for (i, frame) in self.planes.chunks_exact(EARLY_SH_PLANES).enumerate() {
            out[i] = std::array::from_fn(|ear| {
                frame
                    .iter()
                    .zip(EARLY_MAGLS_PC[ear])
                    .map(|(&sample, weight)| sample * weight)
                    .sum()
            });
        }
        self.planes.fill(0.);
        self.cursor = (self.cursor + self.frames) & EARLY_SH_RING_MASK;
        self.active = false;
    }

    #[cfg(test)]
    pub(crate) fn tail_frames(&self) -> usize {
        if self.active { EARLY_SH_RING_FRAMES } else { 0 }
    }
}

#[cfg(test)]
const _: () = assert!(EARLY_SH_RING_FRAMES.is_power_of_two());
#[cfg(test)]
const _: () = assert!(EARLY_SH_ORDER == 2 && EARLY_SH_FALLBACK_ORDER == 3);

#[cfg(test)]
mod tests {
    use super::*;
    use DecoderMode::{BiMagLs, MagLsPc};

    fn silence(taps: usize) -> OrderPair {
        [16, 25].map(|n| vec![vec![[0.; 2]; taps]; n])
    }

    #[test]
    fn silent_rows_preserve_native_acn_insertion_and_quiet_arrivals() {
        let mut bus = HoaBus::new(3, 3, MagLsPc, &vec![silence(1); 3]).unwrap();
        let mut sources: [SourceState; 5] = std::array::from_fn(|_| SourceState::default());
        bus.begin(3, PREPARED_RADIUS, &HeadPose::default());
        let loud = (1_u32 << 26) as f32;
        // Dropping the second source must not move the preceding group
        // across add_native. The final short batch still follows that field.
        for (s, x) in sources.iter_mut().zip([
            [loud, 0., 0.],
            [-0.; 3],
            [1., 0., 0.],
            [-loud, 0., 0.],
            [0., 0., 1e-30],
        ]) {
            bus.add(s, &x, 1., [0.; 2], 0., [0.; 2]);
        }
        assert_eq!(bus.queued, 1);
        let native = [1. / crate::SPATIAL_SCALE, 0., 0.];
        bus.add_native(&[HoaSceneSlice {
            order: 0,
            gain: 1.,
            channels: &[&native],
        }]);
        bus.flush();
        assert_eq!(&bus.planes[..3], &[1., 0., 1e-30]);
    }

    #[test]
    fn one_silent_ear_cannot_hide_the_other_ears_pending_impulse() {
        let mut pair = silence(1);
        for bank in &mut pair {
            bank[0][0] = [1.; 2];
        }
        let mut bus = HoaBus::new(1, 3, BiMagLs, &[pair]).unwrap();
        let mut src = SourceState::default();
        for i in 0..35 {
            bus.begin(3, PREPARED_RADIUS, &HeadPose::default());
            let gain = if i == 0 { 1. } else { 0. };
            bus.add(&mut src, &[1.], gain, [0.; 2], 49. / 150., [0.; 2]);
            if i == 0 {
                assert_eq!(bus.queued, 0);
            }
            let mut out = [[0.; 2]];
            bus.finish_add(&mut out);
            for (ear, arrival) in [20, 28].into_iter().enumerate() {
                let expected = if i == arrival { 1. } else { 0. };
                assert!(
                    (out[0][ear] - expected).abs() < 4e-6,
                    "sample {i} ear {ear}"
                );
            }
        }
    }

    #[test]
    fn moving_and_stationary_rows_match_portable_source_order_at_tile_edges() {
        let mut motion = Motion::<MAG_RANK>::new();
        for i in 0..BATCH {
            motion.from[i] = std::array::from_fn(|k| ((i * 13 + k) as f32).cos());
            motion.to[i] = std::array::from_fn(|k| {
                if k % 5 == 0 {
                    motion.from[i][k]
                } else {
                    ((k * 7 + i) as f32).sin()
                }
            });
        }
        for n in [1, 31, 32, 33, 63, 64, 127, 128, 480, 512] {
            let times: Vec<_> = (1..=n).map(|i| i as f32 / n as f32).collect();
            let input: Vec<_> = (0..n * BATCH).map(|i| (0.371 * i as f32).cos()).collect();
            for count in 1..=BATCH {
                let mut reference = vec![0.03125; MAG_RANK * n];
                let mut actual = reference.clone();
                motion.dispatch = nsp_vector::Dispatch::portable();
                motion.mix(count, &mut reference, &input, &times);
                motion.dispatch = nsp_vector::Dispatch::default();
                motion.mix(count, &mut actual, &input, &times);
                assert!(
                    actual
                        .iter()
                        .zip(reference)
                        .all(|(x, y)| (x - y).abs() <= 1e-6 * (1. + x.abs().max(y.abs()))),
                    "frames {n}, sources {count}"
                );
            }
        }
    }

    #[test]
    fn bilateral_short_batches_match_two_independent_mixes_bit_for_bit() {
        for frames in [1, 7, 31, 127, 480] {
            let mut m = Motion::<PLANES>::new();
            let ramp: Vec<_> = (1..=frames).map(|i| i as f32 / frames as f32).collect();
            let left: Vec<_> = (0..frames * BATCH)
                .map(|i| (i as f32 * 0.23).sin())
                .collect();
            let right: Vec<_> = left.iter().copied().rev().collect();
            for i in 0..BATCH {
                m.from[i] = encode(i as f32 * 0.5, 0.4, 4);
                m.to[i] = encode(i as f32 * 0.7, -0.2, 4);
            }
            for count in 1..=BATCH {
                let mut a = vec![0.03125; 2 * PLANES * frames];
                let mut b = a.clone();
                m.mix_bilateral(count, &mut a, &left, &right, &ramp);
                let (l, r) = b.split_at_mut(PLANES * frames);
                m.mix(count, l, &left, &ramp);
                m.mix(count, r, &right, &ramp);
                assert!(
                    a.iter()
                        .zip(b)
                        .all(|(x, y)| { (x - y).abs() <= 1e-6 * (1. + x.abs().max(y.abs())) })
                );
            }
        }
    }

    #[test]
    fn signed_columns_in_both_layouts_across_block_boundaries() {
        // Independent associated-Legendre values for sin(az)*cos(el) = 49/150.
        // Every coefficient is nonzero. Staggered taps make a channel swap,
        // lost order, duplicated gain or reversed ear visible in time.
        let y: [f32; PLANES] = [
            1.,
            0.32666665,
            0.5443504,
            0.77263933,
            0.43716186,
            0.30799523,
            -0.055523954,
            0.72847724,
            0.42457798,
            0.43495005,
            0.5321154,
            0.09633743,
            -0.4132744,
            0.22785944,
            0.5167982,
            0.16909969,
            0.36602646,
            0.6264219,
            0.3031311,
            -0.13014589,
            -0.3520477,
            -0.30782396,
            0.29440534,
            0.24354005,
            -0.010692357,
        ];
        let mut pair = silence(113);
        for bank in &mut pair {
            for (k, h) in bank.iter_mut().enumerate() {
                h[4 * k + 3][0] = 0.75;
                h[4 * k + 4][1] = -0.625;
            }
        }
        for (mode, delay, radii) in [(MagLsPc, [0, 0], 3), (BiMagLs, [20, 28], 1)] {
            let filters = vec![pair.clone(); radii];
            for (order, count) in [(3, 16), (4, 25)] {
                for n in [1, 17, 64, 480, 4096] {
                    let mut bus = HoaBus::new(n, order, mode, &filters).unwrap();
                    let mut state = SourceState::default();
                    let mut input = vec![0.; n];
                    input[n - 1] = -0.5;
                    let mut expected = vec![[0.125; 2]; (n + 160).next_multiple_of(n)];
                    for (k, &v) in y.iter().take(count).enumerate() {
                        expected[n - 1 + delay[0] + 4 * k + 3][0] -= 0.75 * 0.25 * v;
                        expected[n - 1 + delay[1] + 4 * k + 4][1] += 0.625 * 0.25 * v;
                    }
                    let mut actual = vec![[0.125; 2]; expected.len()];
                    for (i, out) in actual.chunks_exact_mut(n).enumerate() {
                        bus.begin(order, PREPARED_RADIUS, &HeadPose::default());
                        if i == 0 {
                            bus.add(
                                &mut state,
                                &input,
                                0.5,
                                [0.4, 0.5756145],
                                49. / 150.,
                                [12., 0.],
                            );
                        } else if i == 1 {
                            bus.drain(&mut state);
                            assert_eq!(state.remaining, 0);
                        }
                        bus.finish_add(out);
                    }
                    for (i, (&a, &b)) in actual
                        .iter()
                        .flatten()
                        .zip(expected.iter().flatten())
                        .enumerate()
                    {
                        assert!(
                            (a - b).abs() < 3.16e-6,
                            "{mode:?} order {order} block {n} frame {} {a} vs {b}",
                            i / 2
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_sample_can_retire_a_generation_and_reuse_the_slot() {
        let mut pair = silence(80);
        pair[1][0][0] = [1., -0.25];
        pair[1][0][79] = [-0.125, 0.5];
        let mut bus = HoaBus::new(1, 4, BiMagLs, &[pair]).unwrap();
        let mut source = SourceState::default();
        let count = ALIGNMENT_TAIL * 2 + 33;
        let mut reference = vec![[0_f32; 2]; count + bus.tail_frames()];
        for i in 0..reference.len() {
            bus.begin(4, PREPARED_RADIUS, &HeadPose::default());
            if i > 0 && i <= count {
                bus.drain(&mut source);
            }
            if i < count {
                let sign: f32 = if i % 2 == 0 { 1. } else { -1. };
                let x = ((i * 47) % 79) as f32 / 128. - 0.3;
                let side = sign * 49. / 150.;
                bus.add(
                    &mut source,
                    &[x],
                    1.,
                    [side.asin(), 0.],
                    side,
                    [12. * sign, 0.],
                );
                let l = i + if sign > 0. { 20 } else { 28 };
                let r = i + if sign > 0. { 28 } else { 20 };
                reference[l][0] += x;
                reference[r][1] -= 0.25 * x;
                reference[l + 79][0] -= 0.125 * x;
                reference[r + 79][1] += 0.5 * x;
            }
            let mut out = [[0.; 2]];
            bus.finish_add(&mut out);
            for (a, b) in out[0].into_iter().zip(reference[i]) {
                assert!((a - b).abs() < 3.16e-6, "frame {i}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn retired_planes_follow_the_current_head_pose_and_reset_discards_them() {
        let mut pair = silence(64);
        pair[0][1][0] = [1.; 2];
        pair[0][1][63] = [-0.5; 2];
        let mut bus = HoaBus::new(1, 3, BiMagLs, &[pair]).unwrap();
        let mut source = SourceState::default();
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let yaw_left = HeadPose {
            quat_xyzw: [0., 0., q, q],
            flags: 1,
            ..Default::default()
        };
        for i in 0..128 {
            let pose = if i == 0 {
                HeadPose::default()
            } else {
                yaw_left
            };
            bus.begin(3, PREPARED_RADIUS, &pose);
            if i == 0 || i == 25 {
                bus.add(&mut source, &[1.], 1., [0.; 2], 0., [0.; 2]);
            } else if i == 1 || i == 26 {
                bus.drain(&mut source);
            }
            let mut out = [[0.; 2]];
            bus.finish_add(&mut out);
            let expected = if i == 24 { -1. } else { 0. };
            assert!(
                out[0].iter().all(|v| (*v - expected).abs() < 1e-6),
                "{i}: {out:?}"
            );
            if i == 26 {
                bus.reset();
            }
        }
    }

    #[test]
    fn stationary_and_reversed_order_radius_edits_preserve_convolved_energy() {
        let mut filters = vec![silence(80); 3];
        // The same frequency response in all banks must survive any mixture,
        // including the contribution of an outgoing bank at its final tap.
        for pair in &mut filters {
            for bank in pair {
                bank[0][0] = [0.75, 0.5];
                bank[0][79] = [0.25, 0.5];
            }
        }
        let mut bus = HoaBus::new(113, 3, MagLsPc, &filters).unwrap();
        let mut source = SourceState::default();
        for b in 0..32 {
            let order = if b % 3 == 0 || b > 17 { 4 } else { 3 };
            let radius = if b > 17 {
                0.11
            } else {
                [0.07, 0.08, 0.0875, 0.097, 0.11][b % 5]
            };
            bus.begin(order, radius, &HeadPose::default());
            bus.add(&mut source, &[1.; 113], 1., [0.; 2], 0., [0.; 2]);
            let mut out = [[0.; 2]; 113];
            bus.finish_add(&mut out);
            for (t, pair) in out.into_iter().enumerate() {
                let expected = if b == 0 && t < 79 {
                    [0.75, 0.5]
                } else {
                    [1.; 2]
                };
                for (a, e) in pair.into_iter().zip(expected) {
                    assert!((a - e).abs() < 3.16e-6, "block {b}, frame {t}: {a} vs {e}");
                }
            }
        }
        assert_eq!(bus.decoders[5].start, 1.);
        assert_eq!(bus.decoders[5].target, 1.);
    }

    #[test]
    fn magls_radius_interpolation_uses_the_correct_prepared_pair() {
        let mut filters = vec![silence(1); 3];
        for (pair, value) in filters.iter_mut().zip([0.25, 0.625, 1.]) {
            pair[0][0][0] = [value; 2];
            pair[1][0][0] = [-value; 2];
        }
        let mut bus = HoaBus::new(1, 3, MagLsPc, &filters).unwrap();
        for (radius, expected) in [
            (0.07, 0.25),
            (0.07875, 0.4375),
            (0.0875, 0.625),
            (0.09875, 0.8125),
            (0.11, 1.),
        ] {
            for (order, sign) in [(3, 1.), (4, -1.)] {
                bus.reset();
                bus.begin(order, radius, &HeadPose::default());
                bus.add(&mut SourceState::default(), &[1.], 1., [0.; 2], 0., [0.; 2]);
                let mut out = [[0.; 2]];
                bus.finish_add(&mut out);
                assert!(out[0].iter().all(|v| (v - sign * expected).abs() < 1e-6));
            }
        }
    }

    #[test]
    fn fractional_retirement_preserves_queued_sources_and_their_gains() {
        // A queued group must survive a simultaneous retirement. Compare
        // one-sample groups with a single stationary, uninterrupted stream.
        let mut pair = silence(79);
        pair[1][0][0] = [0.25, 0.75];
        pair[1][0][78] = [-0.375, 0.125];
        let filters = [pair];
        let pose = HeadPose::default();
        let mut one = HoaBus::new(1, 4, BiMagLs, &filters).unwrap();
        let mut reference = HoaBus::new(512, 4, BiMagLs, &filters).unwrap();
        let mut stream = [0.; 512];
        let mut states = vec![SourceState::default(); 7];
        let mut actual = [[0.; 2]; 512];
        for (t, out) in actual.iter_mut().enumerate() {
            one.begin(4, PREPARED_RADIUS, &pose);
            for (j, state) in states.iter_mut().enumerate() {
                if t > 0 && t <= 48 {
                    one.drain(state);
                }
                if t < 48 {
                    let x = (j as f32 - 2.) * 0.03125;
                    let gain = ((t * 13 + j * 7) % 17) as f32 * 0.0625 - 0.5;
                    stream[t] += x * gain;
                    one.add(state, &[x], gain, [0.4, 0.], 0.4f32.sin(), [0.; 2]);
                }
            }
            one.finish_add(std::slice::from_mut(out));
        }
        reference.begin(4, PREPARED_RADIUS, &pose);
        reference.add(
            &mut SourceState::default(),
            &stream,
            1.,
            [0.4, 0.],
            0.4f32.sin(),
            [0.; 2],
        );
        let mut expected = [[0.; 2]; 512];
        reference.finish_add(&mut expected);
        assert!(expected.iter().flatten().any(|v| v.abs() > 0.01));
        for (a, b) in actual.iter().flatten().zip(expected.iter().flatten()) {
            assert!((a - b).abs() < 3.16e-6, "{a} vs {b}");
        }
    }

    #[test]
    fn measured_propagation_and_live_radius_slope_are_applied_once() {
        let mut pair = silence(1);
        for bank in &mut pair {
            bank[0][0] = [1.; 2];
        }
        let models = Arc::new(std::array::from_fn(|_| {
            Correction::mock(vec![vec![[0.; 2]; 1]; RANK], vec![[[0.; RANK]; 2]; 1])
        }));
        let mut bus = HoaBus::with_corrections(64, 3, BiMagLs, &[pair], Some(models)).unwrap();
        let mut source = SourceState::default();
        let mut x = [0.; 64];
        x[0] = 1.;
        // Nominal propagation +6. The 70 mm head subtracts 20% of the
        // total +10, including intrinsic phase, leaving a net ITD of +4.
        let cues = ([10., 6.], [(0, 1.), (0, 0.), (0, 0.)], [0.; 2]);
        bus.begin(3, 0.070, &HeadPose::default());
        bus.add(&mut source, &x, 1., [0.; 2], 0., cues);
        let mut out = [[0.; 2]; 64];
        bus.finish_add(&mut out);
        assert!((out[22][0] - 1.).abs() < 1e-6 && (out[26][1] - 1.).abs() < 1e-6);
        bus.begin(4, 0.105, &HeadPose::default());
        bus.add(&mut source, &[0.; 64], 1., [0.; 2], 0., cues);
        bus.finish_add(&mut out);
        assert!((source.itd - 8.).abs() < 2e-6);
    }

    #[test]
    fn prealignment_reserves_the_full_radius_range_for_each_delay_sign() {
        for p in [-80., -39., -15., 0., 15., 39., 80.] {
            for total in [-72., -40., 0., 40., 72.] {
                let nominal = prealignment(p, total);
                if f32::abs(p) <= 15. {
                    assert_eq!(nominal, p);
                }
                assert_eq!(nominal, -prealignment(-p, -total));
                for radius in [MIN_RADIUS, PREPARED_RADIUS, MAX_RADIUS] {
                    let delay = nominal + total * (radius / PREPARED_RADIUS - 1.);
                    assert!(delay.abs() <= 43.875 + 1e-5, "{p} {total} {delay}");
                }
            }
        }
        assert_eq!(prealignment(f32::NAN, 0.), 0.);
        assert_eq!(prealignment(0., f32::INFINITY), 0.);
    }

    #[test]
    fn measured_planes_keep_head_coordinates_and_drain_with_their_order() {
        let mut pair = silence(97);
        for bank in &mut pair {
            bank[0][0] = [0.125; 2];
        }
        let models = Arc::new([1., -1.].map(|sign| {
            let mut filters = vec![vec![[0.; 2]; 97]; RANK];
            filters[0][0] = [1., -1.];
            filters[RANK - 1][95] = [-0.5, 0.75];
            let mut rows = vec![[[0.; RANK]; 2]; 3];
            rows[0][0][0] = sign;
            rows[1][1][0] = sign;
            rows[2][0][RANK - 1] = sign;
            rows[2][1][RANK - 1] = sign;
            Correction::mock(filters, rows)
        }));
        for (order, sign) in [(3, 1.), (4, -1.)] {
            let mut bus = HoaBus::with_corrections(
                1,
                order,
                BiMagLs,
                std::slice::from_ref(&pair),
                Some(models.clone()),
            )
            .unwrap();
            let mut state = SourceState::default();
            let q = std::f32::consts::FRAC_1_SQRT_2;
            let pose = HeadPose {
                quat_xyzw: [0., 0., q, q],
                flags: 1,
                ..Default::default()
            };
            for i in 0..140 {
                bus.begin(order, PREPARED_RADIUS, &pose);
                if i == 0 {
                    let cues = ([0., 0.], [(0, 0.25), (1, 0.5), (2, 0.25)], [0.; 2]);
                    bus.add(
                        &mut state,
                        &[1.],
                        1.,
                        [std::f32::consts::FRAC_PI_2, 0.],
                        0.,
                        cues,
                    );
                } else if i == 1 {
                    bus.drain(&mut state);
                }
                let mut out = [[0.; 2]];
                bus.finish_add(&mut out);
                let target = match i {
                    24 => [0.125 + 0.25 * sign, 0.125 - 0.5 * sign],
                    119 => [-0.125 * sign, 0.1875 * sign],
                    _ => [0.; 2],
                };
                for (v, t) in out[0].into_iter().zip(target) {
                    assert!((v - t).abs() < 3.16e-6, "order {order}, t {i}: {v} vs {t}");
                }
            }
        }
    }

    #[test]
    fn measured_weight_ramps_and_order_crossfade_are_continuous() {
        let models = Arc::new([1., -1.].map(|sign| {
            let mut filters = vec![vec![[0.; 2]; 1]; RANK];
            filters[0][0] = [sign; 2];
            let mut rows = vec![[[0.; RANK]; 2]; 2];
            rows[0][0][0] = 1.;
            rows[0][1][0] = 1.;
            Correction::mock(filters, rows)
        }));
        let mut bus =
            HoaBus::with_corrections(64, 3, BiMagLs, &[silence(1)], Some(models)).unwrap();
        let mut state = SourceState::default();
        for block in 0..=16 {
            let order = if block == 0 { 3 } else { 4 };
            bus.begin(order, PREPARED_RADIUS, &HeadPose::default());
            let vertex = usize::from(block == 16);
            let cues = ([0.; 2], [(vertex, 1.), (0, 0.), (0, 0.)], [0.; 2]);
            bus.add(&mut state, &[1.; 64], 1., [0.; 2], 0., cues);
            let mut out = [[0.; 2]; 64];
            bus.finish_add(&mut out);
            for (i, pair) in out.into_iter().enumerate() {
                let expected = match block {
                    0 => {
                        if i >= 24 {
                            1.
                        } else {
                            0.
                        }
                    }
                    16 => -1. + (i + 1) as f32 / 64.,
                    _ => (std::f32::consts::PI * ((block - 1) * 64 + i + 1) as f32 / 960.).cos(),
                };
                assert!(
                    pair.iter().all(|x| (x - expected).abs() < 2e-6),
                    "{block}/{i}: {pair:?} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn retired_tail_can_enter_an_order_that_was_inactive_at_emission() {
        let models = Arc::new([1., -1.].map(|sign| {
            let mut filters = vec![vec![[0.; 2]; 1]; RANK];
            filters[0][0] = [sign; 2];
            let mut rows = vec![[[0.; RANK]; 2]; 1];
            rows[0][0][0] = 1.;
            rows[0][1][0] = 1.;
            Correction::mock(filters, rows)
        }));
        let mut bus = HoaBus::with_corrections(1, 3, BiMagLs, &[silence(1)], Some(models)).unwrap();
        let mut source = SourceState::default();
        for t in 0..=24 {
            bus.begin(
                if t == 0 { 3 } else { 4 },
                PREPARED_RADIUS,
                &HeadPose::default(),
            );
            if t == 0 {
                let cues = ([0.; 2], [(0, 1.), (0, 0.), (0, 0.)], [0.; 2]);
                bus.add(&mut source, &[1.], 1., [0.; 2], 0., cues);
            } else if t == 1 {
                bus.drain(&mut source);
            }
            let mut out = [[0.; 2]];
            bus.finish_add(&mut out);
            let expected = if t == 24 {
                (std::f32::consts::PI * 24. / 960.).cos()
            } else {
                0.
            };
            assert!(out[0].iter().all(|v| (*v - expected).abs() < 1e-6));
        }
    }

    fn shared_fixture(frames: usize, taps: usize) -> HoaBus {
        let models = Arc::new([1., -1.].map(|sign| {
            let mut h = vec![vec![[0.; 2]; taps]; MAG_RANK];
            h[0][0] = [1., -0.25];
            if taps > 1 {
                h[MAG_RANK - 1][taps - 1] = [0.5, 0.75];
            }
            let mut vertices = vec![[[0.; MAG_RANK]; 3]; 2];
            for (i, rows) in vertices.iter_mut().enumerate() {
                for (j, row) in rows.iter_mut().enumerate() {
                    row[0] = sign * (i + 1) as f32 * [0.5, 1., 2.][j];
                    row[MAG_RANK - 1] = sign * (1 + j) as f32;
                }
            }
            MagCorrection::mock(h, vertices)
        }));
        HoaBus::with_mag_corrections(frames, 3, &vec![silence(taps); 3], models).unwrap()
    }

    #[test]
    fn monaural_hoa_supplements_ride_the_correct_radius_fir_and_drain_once() {
        let mut bus = shared_fixture(1, 95);
        let mut src = SourceState::default();
        let cues = ([30., 24.], [(0, 0.75), (1, 0.25), (0, 0.)], [0.1, 0.]);
        for (r, value, tail) in [
            (0.070, 0.5, 1.),
            (0.07875, 0.75, 1.5),
            (0.0875, 1., 2.),
            (0.09875, 1.5, 2.5),
            (0.110, 2., 3.),
        ] {
            for (order, sign) in [(3, 1.), (4, -1.)] {
                bus.reset();
                for i in 0..=128 {
                    // An edit while the pulse is in the tail cannot change
                    // the weight of that earlier pulse.
                    bus.begin(
                        if i == 0 { order } else { 7 - order },
                        if i == 0 { r } else { 0.07 },
                        &HeadPose::default(),
                    );
                    if i == 0 {
                        bus.add(&mut src, &[1.], 1., [0.1, 0.], 0.1, cues);
                    } else if i == 1 {
                        bus.drain(&mut src);
                    }
                    let mut out = [[0.; 2]];
                    bus.finish_add(&mut out);
                    let target = match i {
                        0 => [sign * value * 1.25, -sign * value * 0.3125],
                        94 => [sign * tail * 0.5, sign * tail * 0.75],
                        _ => [0.; 2],
                    };
                    for (actual, expected) in out[0].into_iter().zip(target) {
                        assert!(
                            (actual - expected).abs() < 3.16e-6,
                            "{order}/{r}/{i}: {actual} vs {expected}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn shared_lf_basis_tracks_twenty_ms_radius_then_order_ramps_at_any_block_size() {
        for frames in [1, 31, 480, 4096] {
            let mut bus = shared_fixture(frames, 1);
            let mut src = SourceState::default();
            let signal = vec![1.; frames];
            let cues = ([0.; 2], [(0, 1.), (0, 0.), (0, 0.)], [0.; 2]);
            let mut out = vec![[0.; 2]; frames];
            for (order, r, start, end) in [
                (3, 0.07, 0.5, 0.5),
                (3, 0.11, 0.5, 2.),
                (4, 0.0875, 2., -1.),
                (4, 0.07875, -1., -0.75),
            ] {
                for b in 0..CHANGE_FRAMES.div_ceil(frames) {
                    out.fill([0.; 2]);
                    bus.begin(order, r, &HeadPose::default());
                    bus.add(&mut src, &signal, 1., [0.; 2], 0., cues);
                    bus.finish_add(&mut out);
                    for (i, frame) in out.iter().enumerate() {
                        let progress = ((b * frames + i + 1) as f32 / 960.).min(1.);
                        let t = 0.5 - 0.5 * (std::f32::consts::PI * progress).cos();
                        let expected = start + (end - start) * t;
                        assert!(
                            (frame[0] - expected).abs() < 3.16e-6,
                            "{order}/{r}/{frames}/{b}/{i}: {} vs {expected}",
                            frame[0]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn shared_radius_reversals_preserve_the_last_weighted_tap() {
        // Each radius uses the same supplemental kernels. Route changes
        // may move the active convolution to another radius before its old
        // tail has arrived. Check the summed stereo impulse at both taps.
        const N: usize = 73;
        let mut bus = shared_fixture(N, 95);
        let mut source = SourceState::default();
        let cues = ([0.; 2], [(0, 1.), (0, 0.), (0, 0.)], [0.; 2]);
        let mut start = [0_f64; 6];
        let mut current = start;
        let mut target = start;
        let mut phase = 0;
        let mut reference = vec![[0f64; 2]; 64 * N + 95];
        for block in 0..64 {
            let next = [0usize, 5, 2, 4, 1, 3, 0, 5][block / 8];
            if target[next] == 0. {
                target = [0.; 6];
                target[next] = 1.;
                start = if block == 0 { target } else { current };
                phase = 0;
            }
            let radius = [0.070, 0.0875, 0.110][next / 2];
            let order = 3 + (next % 2) as u8;
            let x: [f32; N] = std::array::from_fn(|i| ((block * N + i) as f32 * 0.003).sin() * 0.1);
            bus.begin(order, radius, &HeadPose::default());
            bus.add(&mut source, &x, 1., [0.; 2], 0., cues);
            let mut out = [[0.; 2]; N];
            bus.finish_add(&mut out);
            for (i, sample) in x.into_iter().enumerate() {
                phase += 1;
                let t = 0.5 - 0.5 * (std::f64::consts::PI * (phase as f64 / 960.).min(1.)).cos();
                let index = block * N + i;
                for j in 0..6 {
                    current[j] = start[j] + (target[j] - start[j]) * t;
                    let signed = f64::from(sample) * current[j] * if j % 2 == 0 { 1. } else { -1. };
                    let first = signed * [0.5, 1., 2.][j / 2];
                    let last = signed * (1 + j / 2) as f64;
                    reference[index][0] += first;
                    reference[index][1] -= 0.25 * first;
                    reference[index + 94][0] += 0.5 * last;
                    reference[index + 94][1] += 0.75 * last;
                }
                for (actual, expected) in out[i].into_iter().zip(reference[index]) {
                    assert!(
                        (f64::from(actual) - expected).abs() < 3.16e-6,
                        "frame {index}: {actual} vs {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn malformed_filters_or_dimensions_cannot_enter_the_callback() {
        let mut filters = [silence(1)];
        assert!(HoaBus::new(0, 3, BiMagLs, &filters).is_err());
        assert!(HoaBus::new(4097, 3, BiMagLs, &filters).is_err());
        assert!(HoaBus::new(32, 5, BiMagLs, &filters).is_err());
        assert!(HoaBus::new(32, 3, MagLsPc, &filters).is_err());
        filters[0].swap(0, 1);
        assert!(HoaBus::new(32, 3, BiMagLs, &filters).is_err());
        filters[0].swap(0, 1);
        filters[0][1][24][0][0] = f32::NAN;
        assert!(HoaBus::new(32, 3, BiMagLs, &filters).is_err());
        assert_eq!(encode(f32::NAN, 0., 4), [0.; 25]);
        assert_eq!(encode(0., f32::INFINITY, 3), [0.; 25]);
    }

    #[test]
    fn early_sh_bus_keeps_reference_delay_and_clears_consumed_slots() {
        let mut bus = EarlyShBus::new(120);
        bus.begin(&HeadPose::default());
        let mut sh = [0.; EARLY_SH_PLANES];
        sh[0] = 1.;
        sh[1] = 1.;
        bus.push(crate::direct_path::REFERENCE_DELAY, sh, &[1.]);
        assert_eq!(bus.tail_frames(), EARLY_SH_RING_FRAMES);
        let mut out = [[0.; 2]; 120];
        bus.finish(&mut out);
        assert!(out[crate::direct_path::REFERENCE_DELAY][0] > 0.8);
        assert!(out[crate::direct_path::REFERENCE_DELAY][1] > 0.8);
        assert!((out[crate::direct_path::REFERENCE_DELAY][0] - 0.84).abs() < 1e-4);
        assert!((out[crate::direct_path::REFERENCE_DELAY][1] - 0.84).abs() < 1e-4);
        // A second readout must not replay consumed samples.
        bus.begin(&HeadPose::default());
        bus.finish(&mut out);
        assert!(out.iter().all(|frame| frame == &[0.; 2]));
    }

    #[test]
    fn early_sh_bus_rejects_out_of_ring_delay_without_aliasing() {
        let mut bus = EarlyShBus::new(120);
        bus.begin(&HeadPose::default());
        bus.push_foa(EARLY_SH_RING_FRAMES, [1., 0., 0., 0.], &[1.], 1.);
        let mut out = [[0.; 2]; 120];
        bus.finish(&mut out);
        assert!(out.iter().all(|frame| frame == &[0.; 2]));
    }
}
