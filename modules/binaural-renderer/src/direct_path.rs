//! Apply one propagation delay per ear and sample before the DTF convolution.
use crate::hrtf::{Kernel, TAPS};

/// Time origin shared with the HOA decoder, in 48 kHz samples.
pub const REFERENCE_DELAY: usize = 48;
/// Leave 1/16 sample above the stability boundary. The bilateral encoder
/// needs the resulting 43.875-sample ITD range at its 24-sample centre.
/// A 2.5-sample floor also causes a 1.56 dB dip at 16 kHz during motion.
pub(super) const MIN_DELAY: f32 = 2.0625;
/// Maximum legal absolute R-L delay in samples after scaling the head radius.
pub const MAX_ITD: f32 = 2. * (REFERENCE_DELAY as f32 - MIN_DELAY);
/// Covers the longest propagation delay (94 samples), all 128 taps and
/// 258 samples of all-pass decay (largest steady pole radius below 0.936).
pub const HISTORY: usize = 480;
const LEN: usize = 96;
const LANES: usize = 8;
const _: () = assert!(TAPS.is_power_of_two() && TAPS >= LANES && LEN >= 2 * REFERENCE_DELAY);

/// The first half holds the mono history, the second half receives new PCM.
/// Both ears read contiguous windows, including across integer delay changes.
#[derive(Clone)]
pub(crate) struct DelayPair<const N: usize> {
    samples: [[f32; N]; 2],
    previous: [[f32; 3]; 2],
}

impl<const N: usize> Default for DelayPair<N> {
    fn default() -> Self {
        const { assert!(N >= 8) }
        Self {
            samples: [[0.; N]; 2],
            previous: [[0.; 3]; 2],
        }
    }
}

// Denominator [1,a1,a2,a3] of the third-order Thiran all-pass with D=3+t.
// The numerator is its reversal. Factoring the products leaves one division
// and avoids the removable singularity at the pure three-sample delay.
pub(super) fn thiran(t: f32) -> [f32; 3] {
    let f = t / ((t + 4.) * (t + 5.) * (t + 6.));
    [
        -3. * (t + 5.) * (t + 6.) * f,
        3. * (t + 1.) * (t + 6.) * f,
        -(t + 1.) * (t + 2.) * f,
    ]
}

// Evaluate the independent feedback paths together so the CPU can work
// on one ear while the other waits for its previous output.
#[inline(always)]
fn allpass(
    [l, r]: [&[f32]; 2],
    [left, right]: [&mut [f32]; 2],
    state: &mut [[f32; 3]; 2],
    start: [f32; 2],
    end: [f32; 2],
) {
    let a = start.map(thiran);
    let b = end.map(thiran);
    let inv = 1. / (left.len() - 1).max(1) as f32;
    let step: [[f32; 3]; 2] =
        std::array::from_fn(|e| std::array::from_fn(|i| (b[e][i] - a[e][i]) * inv));
    // Keep each coefficient as a stereo pair. LLVM can advance the two
    // feedback recurrences in packed lanes with the same arithmetic order.
    let mut a1 = [a[0][0], a[1][0]];
    let mut a2 = [a[0][1], a[1][1]];
    let mut a3 = [a[0][2], a[1][2]];
    let mut y = *state;
    // Only one new pair enters the window each sample. The three
    // earlier pairs are already in registers in ear order.
    let mut v0 = [l[0], r[0]];
    let mut v1 = [l[1], r[1]];
    let mut v2 = [l[2], r[2]];
    for ((&xl, &xr), (dst_l, dst_r)) in l[3..].iter().zip(&r[3..]).zip(left.iter_mut().zip(right)) {
        let v3 = [xl, xr];
        let sample = |e: usize| {
            (v0[e] + a3[e] * (v3[e] - y[e][2])) + (a2[e] * (v2[e] - y[e][1]) + a1[e] * v1[e])
                - a1[e] * y[e][0]
        };
        // Form both results before either store. Reading back dst_l here
        // otherwise puts a store-to-load dependency on the feedback path.
        let mut next_l = sample(0);
        let mut next_r = sample(1);
        const FLOOR: u32 = crate::STATE_FLOOR.to_bits();
        // Keep the ordinary feedback path free of a serial mask after
        // every subtraction. Positive silence needs no work. Negative
        // zero, subnormals and the last tail values still flush before
        // the sample can enter either the output or the feedback state.
        let min_bits = next_l.abs().to_bits().min(next_r.abs().to_bits());
        if min_bits < FLOOR && (next_l.to_bits() | next_r.to_bits()) != 0 {
            std::hint::cold_path();
            next_l = crate::flush_pcm(next_l, FLOOR);
            next_r = crate::flush_pcm(next_r, FLOOR);
        }
        v0 = v1;
        v1 = v2;
        v2 = v3;
        y = [[next_l, y[0][0], y[0][1]], [next_r, y[1][0], y[1][1]]];
        *dst_l = next_l;
        *dst_r = next_r;
        for e in 0..2 {
            a1[e] += step[e][0];
            a2[e] += step[e][1];
            a3[e] += step[e][2];
        }
    }
    *state = y;
}

/// Use one sample clock for the entire block even when an FIR consumes the
/// delay output in smaller slices. The transition and HOA must agree on the
/// exact samples where either integer tap changes.
#[derive(Clone, Copy)]
pub(super) struct DelayRamp<const N: usize> {
    center: f32,
    initial: f32,
    step: f32,
    span: usize,
}
impl<const N: usize> DelayRamp<N> {
    pub(super) fn new(center: usize, start_itd: f32, end_itd: f32, frames: usize) -> Self {
        debug_assert!((3..=N - 2).contains(&center));
        let center = center as f32;
        let limit = (center - MIN_DELAY).min((N - 2) as f32 - center);
        let initial = (0.5 * start_itd).clamp(-limit, limit);
        let final_offset = (0.5 * end_itd).clamp(-limit, limit);
        let step = (final_offset - initial) / frames.max(1) as f32;
        // Bound the motion in a coefficient ramp to 1/8 sample. Both
        // endpoints have D in [2.0625, 3.0625), where the feedback L1 norm
        // is below one. Linear interpolation preserves that stability bound.
        let span = if step.abs() <= 1. / (8. * N as f32) {
            N
        } else {
            (1. / 8. / step.abs()) as usize + 1
        };
        Self {
            center,
            initial,
            step,
            span,
        }
    }
}

impl<const N: usize> DelayPair<N> {
    pub(crate) fn reset(&mut self) {
        self.samples[0].fill(0.);
        self.previous = [[0.; 3]; 2];
    }

    /// Overwrite equal-length ear buffers. The delay ramp starts immediately
    /// after the preceding sample and reaches the target on the last frame.
    pub(crate) fn process(
        &mut self,
        input: &[f32],
        center: usize,
        start_itd: f32,
        end_itd: f32,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        debug_assert_eq!(left.len(), input.len());
        debug_assert_eq!(right.len(), input.len());
        // An empty delay line can bypass a silent block. An impulse near
        // the end of the previous block can still be in mono history even
        // when neither ear has produced a sample yet.
        if input.first() == Some(&0.)
            && self.previous == [[0.; 3]; 2]
            && self.samples[0]
                .iter()
                .chain(input)
                .all(|v| v.to_bits() == 0)
        {
            left.fill(0.);
            right.fill(0.);
            return;
        }
        let ramp = DelayRamp::<N>::new(center, start_itd, end_itd, input.len());
        if input.len() <= N {
            self.process_chunk(input, ramp, 0, left, right);
            return;
        }
        // Only the first chunk needs the previous block's saved prefix.
        // Later windows can borrow the preceding N samples from input.
        // A stationary delay has identical coefficients at all boundaries.
        // Coalesce its remaining samples, but retain every ramp boundary
        // in the moving case so interpolation rounds in the same order.
        self.samples[1].copy_from_slice(&input[..N]);
        let (first_left, left) = left.split_at_mut(N);
        let (first_right, right) = right.split_at_mut(N);
        Self::filter_chunk(
            &mut self.previous,
            self.samples.as_flattened(),
            ramp,
            0,
            first_left,
            first_right,
        );
        if ramp.step == 0. {
            let fixed = DelayRamp {
                span: left.len(),
                ..ramp
            };
            Self::filter_chunk(&mut self.previous, input, fixed, N, left, right);
        } else {
            for (k, (l, r)) in left.chunks_mut(N).zip(right.chunks_mut(N)).enumerate() {
                Self::filter_chunk(&mut self.previous, &input[k * N..], ramp, (k + 1) * N, l, r);
            }
        }
        self.samples[0].copy_from_slice(&input[input.len() - N..]);
    }

    pub(super) fn process_chunk(
        &mut self,
        pcm: &[f32],
        ramp: DelayRamp<N>,
        start: usize,
        l: &mut [f32],
        r: &mut [f32],
    ) {
        self.samples[1][..pcm.len()].copy_from_slice(pcm);
        let history = self.samples.as_flattened_mut();
        Self::filter_chunk(&mut self.previous, history, ramp, start, l, r);
        history.copy_within(pcm.len()..pcm.len() + N, 0);
    }

    fn filter_chunk(
        previous: &mut [[f32; 3]; 2],
        history: &[f32],
        ramp: DelayRamp<N>,
        start: usize,
        l: &mut [f32],
        r: &mut [f32],
    ) {
        let DelayRamp {
            center,
            initial,
            step,
            span,
        } = ramp;
        // Block indices and integer delays are bounded by the engine
        // frame limit and the delay-line capacity respectively. Narrow
        // the conversions to avoid a saturating f32 -> u64 sequence.
        let delay = |i| {
            let half = initial + step * (start + i + 1) as u32 as f32;
            [center - half, center + half]
        };
        let integer = |d: f32| (d - MIN_DELAY) as u32;
        let mut offset = 0;
        while offset < l.len() {
            let first = delay(offset);
            let heads = first.map(integer);
            let mut n = span.min(l.len() - offset);
            let mut last = delay(offset + n - 1);
            // Never ramp across a change in either integer tap. Keep the
            // preceding outputs for the next segment, even at a crossing.
            while n > 1 && last.map(integer) != heads {
                n = n.div_ceil(2);
                last = delay(offset + n - 1);
            }
            let base = heads.map(|i| i as f32 + 3.);
            allpass(
                heads.map(|i| &history[N + offset - i as usize - 3..]),
                [&mut l[offset..offset + n], &mut r[offset..offset + n]],
                previous,
                [first[0] - base[0], first[1] - base[1]],
                [last[0] - base[0], last[1] - base[1]],
            );
            offset += n;
        }
    }
}

// Interleaved stereo pairs with native Win64 SSE alignment.
#[derive(Clone)]
#[repr(align(16))]
pub(super) struct Stereo<const N: usize>(pub(super) [[f32; 2]; N]);

impl<const N: usize> Default for Stereo<N> {
    fn default() -> Self {
        Self([[0.; 2]; N])
    }
}

// Independent lane sums let LLVM use packed multiplies and adds without
// relaxing floating point semantics. Any partial last group is zero-padded.
#[inline(always)]
pub(super) fn convolve<const MOVING: bool, const WIDTH: usize>(
    samples: &[[f32; 2]],
    kernel: &[[f32; 2]],
    delta: &[[f32; 2]],
    mix: f32,
) -> [f32; 2] {
    let mut sums = [[0.; 2]; WIDTH];
    for ((x, a), d) in samples
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .zip(kernel.as_chunks::<WIDTH>().0)
        .zip(delta.as_chunks::<WIDTH>().0)
    {
        for k in 0..WIDTH {
            for ear in 0..2 {
                let c = if MOVING {
                    a[k][ear] + mix * d[k][ear]
                } else {
                    a[k][ear]
                };
                sums[k][ear] += x[k][ear] * c;
            }
        }
    }
    let mut out = [0.; 2];
    for [l, r] in sums {
        out[0] += l;
        out[1] += r;
    }
    out
}

/// Dispatch the stationary FIR through the same runtime-selected vector path
/// as moving kernels. Keeping this wrapper leaf-like gives the stack checker a
/// stable anchor while preserving the scalar arithmetic order in portable
/// builds.
#[inline(always)]
pub(super) fn convolve_static<const WIDTH: usize>(
    dispatch: nsp_vector::Dispatch,
    samples: &[[f32; 2]],
    kernel: &[[f32; 2]],
) -> [f32; 2] {
    let mut out = [0.; 2];
    // `convolve` keeps a third slice in its zipped loop for the moving
    // monomorphization. Reusing the stationary kernel here keeps that slice
    // non-empty without allocating, and the `MOVING = false` branch ignores
    // it completely.
    dispatch.run(
        #[inline(always)]
        || {
            out = convolve::<false, WIDTH>(samples, kernel, kernel, 0.);
        },
    );
    out
}

// The foreground pool owns these working buffers. Keeping them with the
// voice avoids both allocation and large transient render-worker frames.
#[derive(Clone)]
pub(crate) struct Scratch {
    retimed: Kernel,
    delta: Stereo<TAPS>,
    midpoint: Stereo<TAPS>,
    mono: [f32; LEN],
    left: [f32; LEN],
    right: [f32; LEN],
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            retimed: Kernel::default(),
            delta: Stereo::default(),
            midpoint: Stereo::default(),
            mono: [0.; LEN],
            left: [0.; LEN],
            right: [0.; LEN],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct LookupKey {
    az: u32,
    el: u32,
    head_radius_m: u32,
    profile_id: usize,
}

impl LookupKey {
    pub(crate) fn new(
        az: f32,
        el: f32,
        head_radius_m: f32,
        profile: Option<&std::sync::Arc<crate::sofa::Profile>>,
    ) -> Self {
        Self {
            az: az.to_bits(),
            el: el.to_bits(),
            head_radius_m: head_radius_m.to_bits(),
            profile_id: profile.map_or(0, |p| std::sync::Arc::as_ptr(p).addr()),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Voice {
    dispatch: nsp_vector::Dispatch,
    delay: DelayPair<LEN>,
    history: Stereo<{ TAPS + LEN }>,
    kernel: Stereo<TAPS>,
    itd: f32,
    taps: usize,
    cache_key: Option<LookupKey>,
    last_retimed: bool,
    #[cfg(test)]
    cache_hits: u64,
    pub remaining: usize,
}

// With ear delay d changing by v samples per frame, delayed input lag k
// addresses source lag k*(1-v). Read tap j at k=j/(1-v) so the DTF still
// acts at the source frequency. This retains the pitch change of the delay
// itself. A three-point Lagrange redistribution preserves DC, keeps both
// endpoints causal and limits the interior shifts to half a tap even on
// a discontinuous position update.
fn retime(ear: &mut [f32], velocity: f32) {
    let limit = 0.5 / ear.len() as f32;
    let v = velocity.clamp(-limit, limit);
    let rate = v / (1. - v);
    let mut current = ear[1];
    for i in 1..ear.len() - 1 {
        let shift = rate * i as f32;
        let half = current * shift * 0.5;
        let next = ear[i + 1];
        ear[i - 1] += half * (shift - 1.);
        ear[i] -= current * shift * shift;
        ear[i + 1] += half * (shift + 1.);
        current = next;
    }
}

// A straight coefficient ramp can cancel high frequencies when adjacent
// DTFs have different phase. Find the causal geometric midpoint M of A and
// B by matching M*M to A*B through the retained taps (* denotes convolution).
// At tap i the unknown occurs only as 2*M[0]*M[i]. Entries below i hold
// solved samples. Entries above i accumulate the remaining cross-products
// in contiguous runs, counting off-diagonal terms in both orders.
#[inline(never)]
fn midpoint(
    new: &[[f32; 2]; TAPS],
    delta: &[[f32; 2]; TAPS],
    m: &mut [[f32; 2]; TAPS],
    prev: &mut [[f32; 2]],
) -> bool {
    // Reconstruct the same rounded previous coefficients once. Reusing
    // the old kernel itself would change (x + (old - x)) at cancellation.
    debug_assert_eq!(prev.len(), TAPS);
    let (delta_energy, kernel_energy) =
        delta
            .iter()
            .zip(new)
            .fold((0_f64, 0_f64), |(delta_energy, kernel_energy), (d, k)| {
                let delta_energy = delta_energy
                    + f64::from(d[0]).mul_add(f64::from(d[0]), f64::from(d[1]) * f64::from(d[1]));
                let kernel_energy = kernel_energy
                    + f64::from(k[0]).mul_add(f64::from(k[0]), f64::from(k[1]) * f64::from(k[1]));
                (delta_energy, kernel_energy)
            });
    // A near-stationary edit does not benefit from a geometric square root.
    // Skip before touching `prev` so the ordinary linear path sees exactly
    // the endpoint coefficients it was given.
    if delta_energy <= 1e-4 * kernel_energy {
        return false;
    }
    m.fill([0.; 2]);
    for ((old, n), d) in prev.iter_mut().zip(new).zip(delta) {
        for e in 0..2 {
            old[e] = n[e] + d[e];
        }
    }
    let a0 = new[0];
    let b0 = prev[0];
    if (0..2).any(|e| a0[e] * b0[e] <= 1e-12) {
        return false;
    }
    m[0] = [0, 1].map(|e| (a0[e] * b0[e]).sqrt().copysign(a0[e]));
    let inv = m[0].map(|v| 0.5 / v);
    let mut budget = [0.; 2];
    let mut energy = m[0].map(|v| v * v);
    for (x, old) in new.iter().zip(prev.iter()) {
        for e in 0..2 {
            let y = old[e];
            budget[e] += x[e] * x[e] + y * y;
        }
    }
    for i in 1..TAPS {
        let a = new[i];
        let b = prev[i];
        let v = [0, 1].map(|e| (m[i][e] + a[e] * b0[e] + b[e] * a0[e]) * inv[e]);
        // Parseval bounds midpoint energy by the mean endpoint energy.
        // Allow 0.2% rounding margin. Revert to a linear ramp if a truncated
        // or interpolated response has no bounded minimum-phase square root.
        for e in 0..2 {
            energy[e] += v[e] * v[e];
            if !energy[e].is_finite() || energy[e] > 0.501 * budget[e] {
                return false;
            }
        }
        m[i] = v;
        let (old, pending) = m.split_at_mut(i);
        let n = (i - 1).min(TAPS - 1 - i);
        let rows = &mut pending[1..=n];
        let past = &old[1..=n];
        for j in 0..n {
            for e in 0..2 {
                rows[j][e] += a[e] * prev[j + 1][e] + b[e] * new[j + 1][e] - 2. * v[e] * past[j][e];
            }
        }
        if 2 * i < TAPS {
            for e in 0..2 {
                m[2 * i][e] += a[e] * b[e] - v[e] * v[e];
            }
        }
    }
    true
}

#[derive(Clone, Copy)]
enum Curve {
    Static,
    Linear,
    Split,
}

#[inline(never)]
fn convolve_moving(
    dispatch: nsp_vector::Dispatch,
    y: &mut [[f32; 2]],
    history: &[[f32; 2]],
    kernel: &[[f32; 2]],
    delta: &[[f32; 2]],
    (remaining, inv): (usize, f32),
    map: [f32; 2],
) {
    if dispatch.wide() {
        dispatch.run(
            #[inline(always)]
            move || convolve_windows::<4>(y, history, kernel, delta, remaining, inv, map),
        );
    } else {
        convolve_windows::<2>(y, history, kernel, delta, remaining, inv, map);
    }
}

#[inline(always)]
fn convolve_windows<const Q: usize>(
    y: &mut [[f32; 2]],
    history: &[[f32; 2]],
    kernel: &[[f32; 2]],
    delta: &[[f32; 2]],
    mut remaining: usize,
    inv: f32,
    [slope, shift]: [f32; 2],
) {
    debug_assert!(remaining >= y.len());
    let mut n = y.len();
    // Two stereo frames fit SSE and four fit AVX2. Adjacent frames
    // share kernel loads. Keep eight independent accumulators and
    // the original reduction order for each output sample.
    let y = if kernel.len() == TAPS && delta.len() == TAPS {
        const {
            assert!(Q == 2 || Q == 4);
        }
        let (groups, tail) = y.as_chunks_mut::<Q>();
        for dst in &mut *groups {
            n -= Q;
            let mix: [f32; Q] =
                std::array::from_fn(|i| ((remaining - Q + i) as i32 as f32 * inv) * slope + shift);
            let mut sums = [[[0.; 2]; LANES]; Q];
            let h = &history[n..][..TAPS + Q - 1];
            for j in 0..TAPS / LANES {
                let x = &h[j * LANES..][..LANES + Q - 1];
                let a = &kernel[j * LANES..][..LANES];
                let d = &delta[j * LANES..][..LANES];
                for k in 0..LANES {
                    for i in 0..Q {
                        for e in 0..2 {
                            let c = a[k][e] + mix[i] * d[k][e];
                            sums[i][k][e] += x[i + k][e] * c;
                        }
                    }
                }
            }
            // The adjacent stereo inputs lie newest-first in memory.
            // Keep that order in the SIMD lanes across all 128 products.
            // The destination may already contain another contribution.
            let previous = *dst;
            for i in 0..Q {
                let mut v = [0., 0.];
                for &[l, r] in &sums[i] {
                    v[0] += l;
                    v[1] += r;
                }
                for e in 0..2 {
                    dst[i][e] = previous[Q - 1 - i][e] + v[e];
                }
            }
            remaining -= Q;
        }
        // Return complete groups to playback order outside the tap loop.
        // A short kernel or partial group uses the one-frame path.
        for group in groups {
            group.reverse();
        }
        tail
    } else {
        y
    };
    for dst in y {
        n -= 1;
        let window = &history[n..][..kernel.len()];
        let mix = ((remaining - 1) as i32 as f32 * inv) * slope + shift;
        let [l, r] = convolve::<true, LANES>(window, kernel, delta, mix);
        dst[0] += l;
        dst[1] += r;
        remaining -= 1;
    }
}

impl Voice {
    fn clear_history(&mut self) {
        self.delay.reset();
        self.history.0.fill([0.; 2]);
        self.remaining = 0;
    }

    pub fn reset(&mut self) {
        self.clear_history();
        self.kernel.0.fill([0.; 2]);
        self.itd = 0.;
        self.taps = 0;
        self.cache_key = None;
        self.last_retimed = false;
        #[cfg(test)]
        {
            self.cache_hits = 0;
        }
    }

    pub(crate) fn has_cached_kernel(&self, key: LookupKey) -> bool {
        self.cache_key == Some(key) && self.taps != 0
    }

    pub(crate) fn cache_if_unretimed(&mut self, key: LookupKey) {
        self.cache_key = (!self.last_retimed && self.taps != 0).then_some(key);
    }

    #[cfg(test)]
    pub(crate) fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    #[inline(never)]
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn render_cached(&mut self, input: &[f32], gain: f32, out: &mut [[f32; 2]]) {
        let mut scratch = Scratch::default();
        self.render_cached_with_scratch(input, gain, out, &mut scratch);
    }

    #[inline(never)]
    pub(crate) fn render_cached_with_scratch(
        &mut self,
        input: &[f32],
        gain: f32,
        out: &mut [[f32; 2]],
        scratch: &mut Scratch,
    ) {
        #[cfg(test)]
        {
            self.cache_hits += 1;
        }
        if out.is_empty() {
            return;
        }
        let silent = gain == 0. || input.iter().all(|&x| x == 0.);
        if silent && self.remaining == 0 {
            return;
        }
        self.add(
            scratch,
            input,
            gain,
            self.itd,
            self.taps,
            Curve::Static,
            out,
        );
        if silent {
            self.remaining = self.remaining.saturating_sub(out.len());
            if self.remaining == 0 {
                self.clear_history();
            }
        } else {
            self.remaining = HISTORY;
        }
    }

    // Keep a distinct, bounded frame in the release render-worker stack audit.
    #[inline(never)]
    #[cfg(test)]
    pub fn render(
        &mut self,
        input: &[f32],
        gain: f32,
        target: &Kernel,
        taps: usize,
        out: &mut [[f32; 2]],
    ) {
        let mut scratch = Scratch::default();
        self.render_with_scratch(input, gain, target, taps, out, &mut scratch);
    }

    #[inline(never)]
    pub(crate) fn render_with_scratch(
        &mut self,
        input: &[f32],
        gain: f32,
        target: &Kernel,
        taps: usize,
        out: &mut [[f32; 2]],
        scratch: &mut Scratch,
    ) {
        self.cache_key = None;
        self.last_retimed = false;
        if out.is_empty() {
            return;
        }
        let silent = gain == 0. || input.iter().all(|&x| x == 0.);
        let taps = taps.min(TAPS);
        // The handoff uses the unmodified, fixed-pose response. Keep a
        // mutable copy only when the moving delay needs a Doppler correction.
        let retimed = self.taps != 0 && taps > 2 && target.itd != self.itd;
        self.last_retimed = retimed;
        let target = if retimed {
            let drift = 0.5 * (target.itd - self.itd) / out.len() as f32;
            scratch.retimed = *target;
            for (ear, v) in scratch.retimed.ears.iter_mut().zip([-drift, drift]) {
                retime(&mut ear[..taps], v);
            }
            &scratch.retimed
        } else {
            target
        };
        let length = taps.max(self.taps);
        let delta = &mut scratch.delta.0;
        let mut moving = false;
        // Store the exact target. Interpolate backwards from it, so that
        // accumulated coefficient drift cannot survive a block boundary.
        for (j, d) in delta[..length.next_multiple_of(LANES)]
            .iter_mut()
            .enumerate()
        {
            let pair = if j < taps {
                [target.ears[0][j], target.ears[1][j]]
            } else {
                [0.; 2]
            };
            let old = std::mem::replace(&mut self.kernel.0[j], pair);
            moving |= old != pair;
            *d = [old[0] - pair[0], old[1] - pair[1]];
        }
        // A present source follows the same motion even at zero gain.
        // Keep the retimed endpoint for the next ramp, but skip midpoint
        // design, delay filtering and convolution once no arrivals remain.
        if silent && self.remaining == 0 {
            self.taps = taps;
            self.itd = target.itd;
            return;
        }
        if self.taps == 0 {
            moving = false;
            self.itd = target.itd;
        }
        let target_itd = target.itd;
        let mut mode = if moving { Curve::Linear } else { Curve::Static };
        if moving && self.taps == TAPS && taps == TAPS && out.len() > 1 {
            let mid = &mut scratch.midpoint.0;
            // The target is now in self.kernel. Its retiming scratch is
            // available as TAPS stereo pairs until the next block.
            let old = scratch
                .retimed
                .ears
                .as_flattened_mut()
                .as_chunks_mut::<2>()
                .0;
            if midpoint(&self.kernel.0, delta, mid, old) {
                // First ramp previous -> midpoint, then midpoint -> target.
                // Reuse delta for the second half so each sample still needs
                // only one stereo FIR, including for odd-length blocks.
                mode = Curve::Split;
                for ((x, c), m) in delta.iter_mut().zip(&self.kernel.0).zip(mid) {
                    for e in 0..2 {
                        x[e] += c[e] - m[e];
                    }
                }
            }
        }
        let old_itd = std::mem::replace(&mut self.itd, target_itd);
        self.add(scratch, input, gain, old_itd, length, mode, out);
        self.taps = taps;
        if silent {
            self.remaining = self.remaining.saturating_sub(out.len());
            if self.remaining == 0 {
                // Expire the samples, not the pose of this live generation.
                self.clear_history();
            }
        } else {
            self.remaining = HISTORY;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        scratch: &mut Scratch,
        input: &[f32],
        gain: f32,
        old_itd: f32,
        length: usize,
        mode: Curve,
        out: &mut [[f32; 2]],
    ) {
        let frames = out.len();
        let inv = 1. / frames as f32;
        let ramp = DelayRamp::<LEN>::new(REFERENCE_DELAY, old_itd, self.itd, frames);
        let taps = length.next_multiple_of(LANES);
        let kernel = &self.kernel.0[..taps];
        for (index, block) in out.chunks_mut(LEN).enumerate() {
            let start = index * LEN;
            let pcm = &mut scratch.mono[..block.len()];
            let left = &mut scratch.left[..block.len()];
            let right = &mut scratch.right[..block.len()];
            let src = input.get(start..).unwrap_or_default();
            for (dst, sample) in pcm.iter_mut().zip(src) {
                *dst = *sample * gain;
            }
            if pcm.len() > src.len() {
                pcm[src.len()..].fill(0.);
            }
            self.delay.process_chunk(pcm, ramp, start, left, right);
            let n = block.len();
            let history = &mut self.history.0;
            // Preserve only the input history the next convolution can read.
            // Newest first gives every output a contiguous causal window
            // without a mirrored store or wrap test per input sample.
            history.copy_within(..TAPS - 1, n);
            for ((x, l), r) in history[..n].iter_mut().rev().zip(left).zip(right) {
                *x = [*l, *r];
            }
            if matches!(mode, Curve::Static) {
                for (i, dst) in block.iter_mut().enumerate() {
                    let z = &history[n - i - 1..][..taps];
                    let [l, r] = convolve_static::<LANES>(self.dispatch, z, kernel);
                    dst[0] += l;
                    dst[1] += r;
                }
                continue;
            }
            let delta = &mut scratch.delta.0[..taps];
            let split = matches!(mode, Curve::Split);
            let mid = &scratch.midpoint.0[..taps];
            // No pair may straddle the midpoint. The first half has
            // floor(frames/2) samples, even when it ends inside a chunk.
            let before = if split {
                (frames / 2).saturating_sub(start).min(n)
            } else {
                0
            };
            let (old, new) = block.split_at_mut(before);
            if !old.is_empty() {
                convolve_moving(
                    self.dispatch,
                    old,
                    &history[n - before..],
                    mid,
                    delta,
                    (frames - start, inv),
                    [2., -1.],
                );
            }
            if !new.is_empty() {
                if split && start + before == frames / 2 {
                    for ((d, a), b) in delta.iter_mut().zip(mid).zip(kernel) {
                        for e in 0..2 {
                            d[e] = a[e] - b[e];
                        }
                    }
                }
                let at = frames - start - before;
                convolve_moving(
                    self.dispatch,
                    new,
                    history,
                    kernel,
                    delta,
                    (at, inv),
                    [if split { 2. } else { 1. }, 0.],
                );
            }
        }
    }

    #[cfg(test)]
    pub fn drain(&mut self, out: &mut [[f32; 2]]) {
        let mut scratch = Scratch::default();
        self.drain_with_scratch(out, &mut scratch);
    }

    pub(crate) fn drain_with_scratch(&mut self, out: &mut [[f32; 2]], scratch: &mut Scratch) {
        let n = self.remaining.min(out.len());
        if n > 0 {
            self.add(
                scratch,
                &[],
                0.,
                self.itd,
                self.taps,
                Curve::Static,
                &mut out[..n],
            );
            self.remaining -= n;
        }
        if self.remaining == 0 && self.taps != 0 {
            // An explicit retirement also forgets the previous direction.
            self.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_blocks_preserve_motion_until_explicit_retirement() {
        // The first audible sample after the gap must use the gain ramp
        // between the last two poses, including a block with zero gain.
        let kernel = |gain| {
            let mut k = Kernel::default();
            k.ears[0][0] = gain;
            k.ears[1][0] = -gain;
            k
        };
        let mut voice = Voice::default();
        let mut first = [0.; HISTORY];
        first[0] = 1.;
        let mut out = [[0.; 2]; HISTORY];
        voice.render(&first, 1., &kernel(1.), 2, &mut out);
        out.fill([0.; 2]);
        voice.render(&[0.; HISTORY], 1., &kernel(0.75), 2, &mut out);
        assert_eq!(voice.remaining, 0);
        assert_eq!(out, [[0.; 2]; HISTORY]);
        assert_eq!(voice.kernel.0[0], [0.75, -0.75]);
        voice.render(&first, 0., &kernel(0.5), 2, &mut out);
        assert_eq!(voice.remaining, 0);
        assert_eq!(out, [[0.; 2]; HISTORY]);
        voice.render(&first, 1., &kernel(0.25), 2, &mut out);
        let t = (REFERENCE_DELAY + 1) as f32 / HISTORY as f32;
        let expected = 0.5 - t * 0.25;
        assert!((out[REFERENCE_DELAY][0] - expected).abs() < 1e-6);
        assert!((out[REFERENCE_DELAY][1] + expected).abs() < 1e-6);

        voice.drain(&mut out);
        assert_eq!(voice.taps, 0);
        voice.render(&[0.; HISTORY], 1., &kernel(1.), 2, &mut out);
        voice.reset();
        out.fill([0.; 2]);
        voice.render(&first, 1., &kernel(0.25), 2, &mut out);
        assert_eq!(out[REFERENCE_DELAY], [0.25, -0.25]);
    }

    #[test]
    fn stereo_thiran_matches_scalar_state_and_silence_at_the_floor() {
        const N: usize = 129;
        let tiny = crate::STATE_FLOOR;
        let x = [
            0.,
            -0.,
            tiny,
            -tiny,
            f32::from_bits(tiny.to_bits() - 1),
            f32::from_bits(tiny.to_bits() + 1),
            f32::MIN_POSITIVE,
            0.,
            0.,
            0.,
            -tiny * 0.5,
            tiny * 1.5,
        ];
        let l: [f32; N + 3] = std::array::from_fn(|i| x[i % x.len()]);
        let r: [f32; N + 3] = std::array::from_fn(|i| x[(i + 3) % x.len()]);
        let mut state = [[0.; 3]; 2];
        let mut reference = state;
        for (a, b) in [
            ([0., 0.], [0., 0.]),
            ([-0.9375, 0.055], [-0.875, 0.0]),
            ([-0.125, -0.0625], [-0.125, -0.0625]),
            ([0., 0.], [0., 0.]),
        ] {
            let mut left = [f32::NAN; N];
            let mut right = left;
            allpass([&l, &r], [&mut left, &mut right], &mut state, a, b);
            for (ear, (input, output)) in [(&l, &left), (&r, &right)].into_iter().enumerate() {
                let mut coeff = thiran(a[ear]);
                let target = thiran(b[ear]);
                let delta: [f32; 3] =
                    std::array::from_fn(|i| (target[i] - coeff[i]) * (1. / (N - 1) as f32));
                let y = &mut reference[ear];
                for (w, actual) in input.windows(4).zip(output) {
                    let [c1, c2, c3] = coeff;
                    let raw =
                        (w[0] + c3 * (w[3] - y[2])) + (c2 * (w[2] - y[1]) + c1 * w[1]) - c1 * y[0];
                    let v = crate::flush_pcm(raw, tiny.to_bits());
                    assert!((v - actual).abs() <= 1e-6 * (1. + v.abs().max(actual.abs())));
                    *y = [v, y[0], y[1]];
                    for j in 0..3 {
                        coeff[j] += delta[j];
                    }
                }
                assert!(
                    y.iter()
                        .zip(state[ear])
                        .all(|(a, b)| { (*a - b).abs() <= 1e-6 * (1. + a.abs().max(b.abs())) })
                );
            }
        }
    }

    #[test]
    fn stationary_delay_after_motion_matches_each_chunk_boundary() {
        const N: usize = 64;
        let mut contiguous = DelayPair::<N>::default();
        let mut chunked = contiguous.clone();
        let mut previous = 0.;
        for target in [0., -17.9375, 0.125, 42.625, -43.875, 0.] {
            for n in [N + 1, 2 * N + 1, 480, 4096] {
                let x: Vec<f32> = (0..n).map(|i| (i as f32 * 0.031).cos()).collect();
                let mut l = vec![f32::NAN; n];
                let mut r = l.clone();
                let mut a = l.clone();
                let mut b = l.clone();
                contiguous.process(&x, 24, previous, target, &mut l, &mut r);
                let ramp = DelayRamp::new(24, previous, target, n);
                for (k, input) in x.chunks(N).enumerate() {
                    let span = k * N..k * N + input.len();
                    chunked.process_chunk(input, ramp, k * N, &mut a[span.clone()], &mut b[span]);
                }
                assert!(
                    l.iter()
                        .chain(&r)
                        .zip(a.iter().chain(&b))
                        .all(|(x, y)| x.to_bits() == y.to_bits())
                );
                assert_eq!(contiguous.samples[0], chunked.samples[0]);
                assert_eq!(contiguous.previous, chunked.previous);
                previous = target;
            }
        }
    }

    #[test]
    fn consecutive_output_groups_match_independent_filter_windows() {
        let pair = |i: usize| [(i as f32 * 0.733).sin(), (i as f32 * 0.257).cos()];
        let history: [[f32; 2]; TAPS + LEN] = std::array::from_fn(pair);
        let kernel: [[f32; 2]; TAPS] = std::array::from_fn(|i| pair(i + 5));
        let delta: [[f32; 2]; TAPS] = std::array::from_fn(|i| pair(2 * i + 17));
        for frames in [2, 3, 31, 95, 96, 97, 191, 192, 193, 479, 480, 481, 4096] {
            let inv = 1. / frames as f32;
            for start in (0..frames).step_by(LEN) {
                let n = (frames - start).min(LEN);
                let split = (frames / 2).saturating_sub(start).min(n);
                for (offset, count, map) in [
                    (0, split, [2., -1.]),
                    (split, n - split, [2., 0.]),
                    (0, n, [1., 0.]),
                ] {
                    for dispatch in [
                        nsp_vector::Dispatch::portable(),
                        nsp_vector::Dispatch::default(),
                    ] {
                        let mut y = vec![[0.125, -0.375]; count];
                        let h = &history[n - offset - count..];
                        convolve_moving(
                            dispatch,
                            &mut y,
                            h,
                            &kernel,
                            &delta,
                            (frames - start - offset, inv),
                            map,
                        );
                        for (i, sample) in y.into_iter().enumerate() {
                            let t = (frames - start - offset - i - 1) as f32 * inv;
                            let [l, r] = convolve::<true, LANES>(
                                &h[count - i - 1..][..TAPS],
                                &kernel,
                                &delta,
                                t * map[0] + map[1],
                            );
                            assert_eq!(
                                sample.map(f32::to_bits),
                                [l + 0.125, r - 0.375].map(f32::to_bits)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn late_impulse_survives_wrap_and_drains_exactly_once() {
        let mut kernel = Kernel {
            itd: 80.,
            ..Kernel::default()
        };
        kernel.ears[0][TAPS - 1] = 0.5;
        kernel.ears[1][TAPS - 1] = -1.;
        let mut voice = Voice::default();
        let mut pcm = [0.; LEN];
        pcm[LEN - 1] = 1.;
        let mut block = [[0.; 2]; LEN];
        voice.render(&pcm, 0.5, &kernel, TAPS, &mut block);
        assert_eq!(block, [[0.; 2]; LEN]);
        assert_eq!(voice.remaining, HISTORY);
        let mut tail = [[0.25; 2]; HISTORY + 13];
        voice.drain(&mut tail[..7]);
        assert_eq!(voice.remaining, HISTORY - 7);
        voice.drain(&mut tail[7..]);
        assert_eq!(voice.taps, 0);
        assert_eq!(voice.remaining, 0);
        let mut expected = [[0.25; 2]; HISTORY + 13];
        expected[REFERENCE_DELAY - 40 + TAPS - 2][0] += 0.25;
        expected[REFERENCE_DELAY + 40 + TAPS - 2][1] -= 0.5;
        assert_eq!(tail, expected);
        voice.drain(&mut tail);
        assert_eq!(tail, expected);
    }

    #[test]
    fn fractional_delay_and_full_fir_are_independent_of_block_boundaries() {
        let mut kernel = Kernel {
            itd: -80.45,
            ..Kernel::default()
        };
        for (j, coeff) in kernel.ears.iter_mut().flatten().enumerate() {
            *coeff = (j as f32 * 0.07).cos() / TAPS as f32;
        }
        // Keep the excitation in the passband as the FIR length increases.
        let pcm: [f32; 411] = std::array::from_fn(|i| (i as f32 * 0.07).sin());
        let mut whole = [[0.; 2]; 411];
        Voice::default().render(&pcm, 1., &kernel, TAPS, &mut whole);
        let mut split = [[0.; 2]; 411];
        let mut voice = Voice::default();
        for (input, block) in pcm.chunks(19).zip(split.chunks_mut(19)) {
            voice.render(input, 1., &kernel, TAPS, block);
        }
        assert!(whole.iter().flatten().any(|x| x.abs() > 0.1));
        assert_eq!(whole, split);
    }

    #[test]
    fn thiran_response_preserves_both_ears_and_leaves_no_audible_tail() {
        use std::f64::consts::TAU;
        const N: usize = HISTORY * 2;
        let mut pcm = [0.; N];
        pcm[0] = 1.;
        for itd in [
            -MAX_ITD, -80.125, -15.5, -0.125, 0., 0.125, 0.875, 15.5, 90.125, MAX_ITD,
        ] {
            let mut left = [0.; N];
            let mut right = [0.; N];
            DelayPair::<LEN>::default().process(
                &pcm,
                REFERENCE_DELAY,
                itd,
                itd,
                &mut left,
                &mut right,
            );
            for (ir, sign) in [(&left, -1.), (&right, 1.)] {
                // Reserve the full FIR after the fractional delay, even at
                // 93+1/16 samples where the slowest pole is most exposed.
                assert!(ir[HISTORY - TAPS..].iter().all(|v| v.abs() < 1e-7));
                let d = REFERENCE_DELAY as f64 + 0.5 * sign * f64::from(itd);
                for hz in [
                    31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500., 2000., 4000., 8000.,
                    16000., 20000., 23999.,
                ] {
                    let w = TAU * hz / 48000.;
                    let mut re = 0.;
                    let mut im = 0.;
                    for (i, &v) in ir.iter().enumerate() {
                        let (s, c) = (w * (d - i as f64)).sin_cos();
                        re += f64::from(v) * c;
                        im += f64::from(v) * s;
                    }
                    let db = 20. * re.hypot(im).log10();
                    assert!(db.abs() < 1e-4, "{itd} at {hz} Hz, {db} dB");
                    if hz <= 1500. {
                        let phase_error = im.atan2(re) / w;
                        assert!(phase_error.abs() < 0.001, "{hz} Hz, {phase_error} samples");
                    }
                }
            }
        }
    }

    #[test]
    fn bilateral_motion_crosses_integer_delays_without_envelope_dropouts() {
        use std::f64::consts::TAU;
        const N: usize = 480;
        for hz in [1500., 8000., 16000.] {
            let w = TAU * hz / 48000.;
            let cosine = std::array::from_fn::<_, N, _>(|i| (i as f64 * w).cos() as f32);
            let sine = std::array::from_fn::<_, N, _>(|i| (i as f64 * w).sin() as f32);
            let mut real = DelayPair::<64>::default();
            let mut imag = real.clone();
            let mut start = 0.;
            for block in 0..=60 {
                let end = (TAU * block as f64 / 60.).sin() as f32 * 38.;
                let (mut cl, mut cr, mut sl, mut sr) = ([0.; N], [0.; N], [0.; N], [0.; N]);
                real.process(&cosine, 24, start, end, &mut cl, &mut cr);
                imag.process(&sine, 24, start, end, &mut sl, &mut sr);
                if block > 0 {
                    for (c, s, sign) in [(&cl, &sl, -1.), (&cr, &sr, 1.)] {
                        for i in 0..N {
                            // Quadrature avoids confusing a carrier zero with a dip.
                            let db = 20. * c[i].hypot(s[i]).log10();
                            assert!(db.abs() < 1.5, "{hz} Hz, {db} dB at {block}:{i}");
                            if hz == 1500. {
                                let t = (i + 1) as f64 / N as f64;
                                let delay = 24.
                                    + 0.5 * sign * (f64::from(start) + t * f64::from(end - start));
                                let residual =
                                    f64::from(s[i]).atan2(f64::from(c[i])) - w * (i as f64 - delay);
                                let error = residual.sin().atan2(residual.cos()) / w;
                                assert!(error.abs() < 0.05, "{error} samples at {block}:{i}");
                            }
                        }
                    }
                }
                start = end;
            }
        }
    }

    #[test]
    fn interleaved_fir_matches_scalar_convolution_through_tap_and_gain_changes() {
        let mut voice = Voice::default();
        let mut history = Vec::new();
        let mut previous = [[0_f64; TAPS]; 2];
        for (block, (frames, taps)) in [(177, TAPS), (19, 13), (1, 2), (97, TAPS), (4096, 119)]
            .into_iter()
            .enumerate()
        {
            let mut target = Kernel::default();
            let mut expected = [[0_f64; TAPS]; 2];
            for (e, ear) in target.ears.iter_mut().enumerate() {
                for (j, coeff) in ear.iter_mut().enumerate() {
                    *coeff = ((j + 3 * block + e) as f32 * 0.29).cos() / 24.;
                    if j < taps {
                        expected[e][j] = f64::from(*coeff);
                    }
                }
            }
            if block == 0 {
                previous = expected;
            }
            let gain = if block % 2 == 0 { 0.75 } else { -0.25 };
            let input: Vec<_> = (0..frames)
                .map(|i| ((i + block) as f32 * 0.28).sin())
                .collect();
            let mut output = vec![[0.25, -0.5]; frames];
            voice.render(&input, gain, &target, taps, &mut output);
            for (i, frame) in output.iter().enumerate() {
                let pos = history.len();
                history.push(f64::from(input[i] * gain));
                let t = (i + 1) as f64 / frames as f64;
                for e in 0..2 {
                    let mut value = [0.25, -0.5][e];
                    for j in 0..TAPS {
                        if let Some(k) = pos.checked_sub(REFERENCE_DELAY + j) {
                            value += history[k] * (previous[e][j] * (1. - t) + expected[e][j] * t);
                        }
                    }
                    let error = f64::from(frame[e]) - value;
                    assert!(error.abs() < 2e-6, "sample {pos} ear {e} error {error}");
                }
            }
            previous = expected;
        }
        voice.reset();
        let mut untouched = [[0.25; 2]; HISTORY];
        voice.drain(&mut untouched);
        assert_eq!(untouched, [[0.25; 2]; HISTORY]);
        let kernel = Kernel::synthetic(-1., 0., 0.0875, None);
        let x = [0.125; HISTORY];
        let mut fresh = [[0.; 2]; HISTORY];
        let mut reused = fresh;
        voice.render(&x, 1., &kernel, 2, &mut reused);
        Voice::default().render(&x, 1., &kernel, 2, &mut fresh);
        assert_eq!(reused, fresh);
    }

    #[test]
    fn retiming_preserves_dc_and_corrects_the_tap_in_source_time() {
        for velocity in [-0.003, 0.0025] {
            let mut h = [0.; TAPS];
            h[0] = 0.5;
            h[39] = 0.2;
            h[77] = -0.1;
            retime(&mut h, velocity);
            assert!((h.iter().sum::<f32>() - 0.6).abs() < 1e-6);
            let moment = h.iter().enumerate().map(|(i, v)| i as f32 * v).sum::<f32>();
            assert!((moment * (1. - velocity) - (39. * 0.2 - 77. * 0.1)).abs() < 2e-6);
            assert!(h[38] != 0. && h[40] != 0. && h[76] != 0. && h[78] != 0.);
        }
    }

    #[test]
    fn geometric_interpolation_uses_the_causal_root_and_rejects_unstable_pairs() {
        // Endpoints (1+a z^-1)^2 and (1+b z^-1)^2 have an exact geometric
        // midpoint (1+a z^-1)(1+b z^-1). Keep opposite ear polarities.
        let (a, b) = (-0.625, 0.75);
        let mut h = [[0.; 2]; TAPS];
        let mut delta = h;
        for (i, (x, y)) in [1., 2. * a, a * a]
            .into_iter()
            .zip([1., 2. * b, b * b])
            .enumerate()
        {
            h[i] = [x, -x];
            delta[i] = [y - x, x - y];
        }
        let mut m = [[1.; 2]; TAPS];
        let mut previous = [[0.; 2]; TAPS];
        assert!(midpoint(&h, &delta, &mut m, &mut previous));
        for (v, expected) in m
            .iter()
            .zip([1., a + b, a * b].into_iter().chain(std::iter::repeat(0.)))
        {
            assert!((v[0] - expected).abs() < 1e-6 && (v[1] + expected).abs() < 1e-6);
        }
        // No common polarity and an unbounded root must both select the
        // linear fallback before any intermediate samples enter audio.
        delta[0][0] = -2.;
        assert!(!midpoint(&h, &delta, &mut m, &mut previous));
        delta[0][0] = 0.;
        delta[1][0] = 32.;
        assert!(!midpoint(&h, &delta, &mut m, &mut previous));
        // Tiny endpoint edits stay on the linear path and leave the previous
        // coefficients untouched for the caller's ordinary ramp.
        delta.fill([0.; 2]);
        delta[0] = [1e-3, -1e-3];
        previous.fill([7.; 2]);
        assert!(!midpoint(&h, &delta, &mut m, &mut previous));
        assert!(previous.iter().all(|x| *x == [7.; 2]));
    }

    #[test]
    fn a_retuned_dtf_follows_the_geometric_midpoint_even_in_odd_blocks() {
        // (1+a z^-1)^2 has DC gain (1+a)^2. The geometric midpoint
        // has DC gain (1+a)(1+b), distinct from a linear half-sum.
        let kernel = |a: f32| {
            let mut k = Kernel::default();
            for ir in &mut k.ears {
                ir[..3].copy_from_slice(&[1., 2. * a, a * a]);
            }
            k
        };
        for n in [2, 127, 480] {
            let mut voice = Voice::default();
            voice.render(&[1.; 128], 1., &kernel(-0.5), TAPS, &mut [[0.; 2]; 128]);
            let mut out = vec![[0.; 2]; n];
            voice.render(&[1.; 480][..n], 1., &kernel(0.5), TAPS, &mut out);
            for (i, frame) in out.iter().enumerate() {
                let t = (i + 1) as f32 / n as f32;
                let expected = if t <= 0.5 {
                    0.25 + t
                } else {
                    0.75 + 3. * (t - 0.5)
                };
                assert!(frame.iter().all(|v| (*v - expected).abs() < 1e-6));
            }
        }
    }

    #[test]
    fn contiguous_delay_tracks_chunked_steering_across_block_and_history_edges() {
        fn check<const N: usize>(center: usize) {
            let mut contiguous = DelayPair::<N>::default();
            let mut chunked = contiguous.clone();
            let mut start = 0.;
            for (j, n) in [N + 1, 1, 17, N - 1, N, 127, 480, 4096, 65, 2, 1003]
                .into_iter()
                .enumerate()
            {
                let end = if j % 2 == 0 { 27.125 } else { -33.0625 };
                let input: Vec<_> = (0..n)
                    .map(|i| (i as f32 * 0.213 + j as f32).cos())
                    .collect();
                let mut l = vec![f32::NAN; n];
                let mut r = l.clone();
                let mut a = l.clone();
                let mut b = l.clone();
                contiguous.process(&input, center, start, end, &mut l, &mut r);
                let ramp = DelayRamp::new(center, start, end, n);
                for (i, x) in input.chunks(N).enumerate() {
                    let range = i * N..i * N + x.len();
                    chunked.process_chunk(x, ramp, i * N, &mut a[range.clone()], &mut b[range]);
                }
                assert_eq!(l, a);
                assert_eq!(r, b);
                assert_eq!(contiguous.samples[0], chunked.samples[0]);
                assert_eq!(contiguous.previous, chunked.previous);
                start = end;
            }
        }
        check::<64>(24);
        check::<96>(48);
    }

    #[test]
    fn silent_delay_input_preserves_pending_arrivals_and_recursive_decay() {
        let mut d = DelayPair::<64>::default();
        let mut l = [0.; 64];
        let mut r = l;
        let itd = 0.125;
        d.process(&[1.], 24, itd, itd, &mut l[..1], &mut r[..1]);
        assert_eq!([l[0], r[0]], [0., 0.]);
        d.process(&[0.; 64], 24, itd, itd, &mut l, &mut r);
        assert!(l[23].abs() > 0.9 && r[23].abs() > 0.9);
        // The mono impulse has left the input queue. The right all-pass
        // is at its slowest pole and still has a measurable response.
        d.process(&[0.; 64], 24, itd, itd, &mut l, &mut r);
        assert!(r[0].abs() > 1e-5);
        d.reset();
        let mut l = [f32::NAN; 480];
        let mut r = l;
        d.process(&[0.; 480], 24, itd, -itd, &mut l, &mut r);
        assert_eq!(l, [0.; 480]);
        assert_eq!(l, r);
    }
}
