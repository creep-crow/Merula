//! Streaming ACN-to-ear matrix FIR. Each input advances one spectrum per hop.
//! The first hop of coefficients is applied immediately, so the first tail
//! partition is due exactly when a complete input hop becomes available.

use crate::BinauralError;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::sync::Arc;

const HOP: usize = 32;
const FFT: usize = 2 * HOP;
const BINS: usize = HOP + 1;

type Block = [f32; HOP];
type Interleaved = [Complex32; BINS];

// Keep the first 32 bins in contiguous, aligned real and imaginary lanes.
// The real FFT's extra Nyquist bin stays complex so every bin uses the
// same product and summation order as the interleaved reference.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Spectrum {
    re: Block,
    im: Block,
    nyquist: Complex32,
}

const ZERO: Spectrum = Spectrum {
    re: [0.; HOP],
    im: [0.; HOP],
    nyquist: Complex32::new(0., 0.),
};

impl Spectrum {
    // Write directly to the plan or history slot. Returning a whole
    // spectrum here can materialize both planes on the render stack.
    #[inline(never)]
    fn load(&mut self, input: &Interleaved) {
        for (k, z) in input[..HOP].iter().enumerate() {
            self.re[k] = z.re;
            self.im[k] = z.im;
        }
        self.nyquist = input[HOP];
    }

    fn interleave(&self, out: &mut Interleaved) {
        for (k, z) in out[..HOP].iter_mut().enumerate() {
            *z = Complex32::new(self.re[k], self.im[k]);
        }
        out[HOP] = self.nyquist;
    }

    #[cfg(test)]
    fn add_product(&mut self, x: &Self, h: &Self) {
        self.add_product_dispatch(x, h, nsp_vector::Dispatch::default());
    }

    #[inline(always)]
    fn add_product_dispatch(&mut self, x: &Self, h: &Self, dispatch: nsp_vector::Dispatch) {
        dispatch.run(
            #[inline(always)]
            || self.add_product_scalar(x, h),
        );
    }

    #[inline(always)]
    fn add_product_scalar(&mut self, x: &Self, h: &Self) {
        self.nyquist += x.nyquist * h.nyquist;
        for k in 0..HOP {
            self.re[k] += x.re[k] * h.re[k] - x.im[k] * h.im[k];
            self.im[k] += x.re[k] * h.im[k] + x.im[k] * h.re[k];
        }
    }
}

/// ACN = n(n+1)+m. Only negative m (the sine terms) flip under left/right reflection.
fn side(acn: usize) -> bool {
    let n = acn.isqrt();
    acn < n * (n + 1)
}

#[derive(Clone)]
struct Layout {
    // First the inputs requiring two kernels, then inputs requiring one.
    paired: usize,
    lanes: Vec<usize>,
    mid_side: bool,
}

impl Layout {
    fn stereo(paired: usize) -> Self {
        Self {
            paired,
            lanes: Vec::new(),
            mid_side: false,
        }
    }

    fn new(filters: &[Vec<[f32; 2]>], extra: &[Vec<[f32; 2]>], bilateral: bool) -> Self {
        let channels = filters.len() + extra.len();
        if bilateral {
            return Self {
                paired: 0,
                lanes: (0..2 * channels).map(|i| i / channels).collect(),
                mid_side: false,
            };
        }
        // Verify all taps before dropping an ear. A measured ACN bank can
        // retain both kernels while its shared M/S supplements use one each.
        let symmetric = filters.iter().enumerate().all(|(i, h)| {
            let sign = if side(i) { -1. } else { 1. };
            h.iter().all(|[l, r]| *r == sign * l)
        });
        let mut lanes = Vec::with_capacity(channels);
        if symmetric {
            lanes.extend((0..filters.len()).map(|i| usize::from(side(i))));
        }
        // Supplements have no ACN index. Check their parity independently.
        for h in extra {
            if h.iter().all(|[l, r]| l == r) {
                lanes.push(0);
            } else if h.iter().all(|[l, r]| *l == -*r) {
                lanes.push(1);
            } else {
                return Self::stereo(channels);
            }
        }
        Self {
            paired: if symmetric { 0 } else { filters.len() },
            mid_side: !lanes.is_empty(),
            lanes,
        }
    }
}

/// Immutable coefficients and plans are prepared before entering the callback.
#[derive(Clone)]
pub(crate) struct StereoFir {
    dispatch: nsp_vector::Dispatch,
    layout: Layout,
    taps: usize,
    head: Vec<Block>,
    // [partition][kernel][bin] and [history position][input][bin].
    kernels: Vec<Spectrum>,
    live_kernels: Vec<bool>,
    history: Vec<Spectrum>,
    acns: usize,
    // A bank can stop receiving supplements in the middle of a hop.
    // Each older hop keeps its own input count until its last tap drains.
    widths: Vec<usize>,
    hop_width: usize,
    newest: usize,
    inputs: Vec<Block>,
    filled: usize,
    pending: [[f32; FFT]; 2],
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    time: [f32; FFT],
    sums: [Spectrum; 2],
    // One conversion per transform, outside the partition loop.
    interleaved: Interleaved,
    scratch: Vec<Complex32>,
}

impl StereoFir {
    pub(crate) fn new(filters: &[Vec<[f32; 2]>], bilateral: bool) -> Result<Self, BinauralError> {
        if bilateral {
            Self::with_residual(filters, &[])
        } else {
            Self::with_shared_residual(filters, &[])
        }
    }

    /// Bilateral only. Each ear's ACNs are followed immediately by its LF
    /// residual planes. All contributions share the same two inverse FFTs.
    pub(crate) fn with_residual(
        filters: &[Vec<[f32; 2]>],
        residual: &[Vec<[f32; 2]>],
    ) -> Result<Self, BinauralError> {
        Self::checked(filters, residual, true)
    }

    /// One ACN bus followed by shared correction planes, each feeding two
    /// ear kernels. These inputs use the same spectral history and IFFTs.
    pub(crate) fn with_shared_residual(
        filters: &[Vec<[f32; 2]>],
        residual: &[Vec<[f32; 2]>],
    ) -> Result<Self, BinauralError> {
        Self::checked(filters, residual, false)
    }

    fn checked(
        filters: &[Vec<[f32; 2]>],
        residual: &[Vec<[f32; 2]>],
        bilateral: bool,
    ) -> Result<Self, BinauralError> {
        let channels = filters.len();
        let taps = filters.first().map_or(0, Vec::len);
        if !matches!(channels, 16 | 25)
            || residual.len() > if bilateral { 16 } else { 32 }
            || taps == 0
            || filters
                .iter()
                .chain(residual)
                .any(|h| h.len() != taps || h.iter().flatten().any(|x| !x.is_finite()))
        {
            return Err(BinauralError::InvalidConfig(
                "Invalid HOA filter count, residual count, tap length or coefficient".into(),
            ));
        }
        Self::prepare(filters, residual, Layout::new(filters, residual, bilateral))
    }

    fn prepare(
        filters: &[Vec<[f32; 2]>],
        residual: &[Vec<[f32; 2]>],
        layout: Layout,
    ) -> Result<Self, BinauralError> {
        let channels = filters.len() + residual.len();
        let taps = filters[0].len();
        let inputs = layout.paired + layout.lanes.len();
        let rows = inputs + layout.paired;
        let parts = taps.div_ceil(HOP) - 1;
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(FFT);
        let inverse = planner.plan_fft_inverse(FFT);
        let mut scratch =
            vec![Complex32::default(); forward.get_scratch_len().max(inverse.get_scratch_len())];
        let mut head = vec![[0.; HOP]; rows];
        let mut live_kernels = vec![false; parts * rows];
        let mut kernels = vec![ZERO; parts * rows];
        for (row, direct) in head.iter_mut().enumerate() {
            let paired = row < 2 * layout.paired;
            let input = if paired { row / 2 } else { row - layout.paired };
            let acn = input % channels;
            let ear = if paired { row % 2 } else { input / channels };
            let coefficient = |tap: &[f32; 2]| {
                if paired && layout.mid_side {
                    // Retain both independent ACN responses in M/S form.
                    0.5 * tap[0] + (if ear == 0 { 0.5 } else { -0.5 }) * tap[1]
                } else {
                    tap[ear]
                }
            };
            let filter = if acn < filters.len() {
                &filters[acn]
            } else {
                &residual[acn - filters.len()]
            };
            for (dst, tap) in direct.iter_mut().zip(filter) {
                *dst = coefficient(tap);
            }
            for (p, chunk) in filter.chunks(HOP).skip(1).enumerate() {
                // The measured LF correction uses padded FIRs. A partition
                // containing only zeros can skip its FFT and bilateral MAC.
                if chunk.iter().all(|v| coefficient(v) == 0.) {
                    continue;
                }
                live_kernels[p * rows + row] = true;
                let mut time = [0.; FFT];
                for (dst, tap) in time.iter_mut().zip(chunk) {
                    *dst = coefficient(tap) / FFT as f32;
                }
                let mut spectrum = [Complex32::default(); BINS];
                forward
                    .process_with_scratch(&mut time, &mut spectrum, &mut scratch)
                    .map_err(|e| BinauralError::InvalidConfig(e.to_string()))?;
                kernels[p * rows + row].load(&spectrum);
            }
        }
        Ok(Self {
            dispatch: nsp_vector::Dispatch::default(),
            layout,
            taps,
            head,
            kernels,
            live_kernels,
            history: vec![ZERO; parts * inputs],
            acns: filters.len(),
            widths: vec![0; parts],
            hop_width: 0,
            newest: 0,
            inputs: vec![[0.; HOP]; inputs],
            filled: 0,
            pending: [[0.; FFT]; 2],
            forward,
            inverse,
            time: [0.; FFT],
            sums: [ZERO; 2],
            interleaved: [Complex32::default(); BINS],
            scratch,
        })
    }

    pub(crate) fn tail_frames(&self) -> usize {
        self.taps - 1
    }

    pub(crate) fn reset(&mut self) {
        self.filled = 0;
        self.newest = 0;
        self.pending.fill([0.; FFT]);
        self.widths.fill(0);
        self.hop_width = 0;
        // Every input, transform and scratch slot is overwritten before reuse.
    }

    /// A sibling radius bank carries this order's shared residual signals.
    /// Omit new excitation here while preserving the tail of earlier hops.
    pub(crate) fn process_acn_add(&mut self, acns: &[f32], out: &mut [[f32; 2]]) {
        if acns.len() == self.acns * out.len() {
            self.process_add(acns, out);
        }
    }

    /// Planar shared [ACN then optional residuals][frame] or bilateral
    /// [ear][ACN then residuals][frame]. Only shared inputs may omit LF rows.
    pub(crate) fn process_add(&mut self, planar: &[f32], out: &mut [[f32; 2]]) {
        let frames = out.len();
        if frames == 0 {
            return;
        }
        let count = if planar.len() == self.inputs.len() * frames {
            self.inputs.len()
        } else if planar.len() == self.acns * frames
            && (self.layout.paired != 0 || self.layout.mid_side)
        {
            self.acns
        } else {
            return;
        };
        let mut start = 0;
        while start < frames {
            let n = (frames - start).min(HOP - self.filled);
            let end = self.filled + n;
            for (dst, src) in self.inputs.iter_mut().zip(planar.chunks_exact(frames)) {
                dst[self.filled..end].copy_from_slice(&src[start..start + n]);
            }
            for row in &mut self.inputs[count..] {
                row[self.filled..end].fill(0.);
            }
            self.hop_width = self.hop_width.max(count);
            self.add_head(end, count);
            let folded = self.layout.mid_side;
            for (y, i) in out[start..start + n].iter_mut().zip(self.filled..end) {
                let a = self.pending[0][i];
                let b = self.pending[1][i];
                let [l, r] = if folded { [a + b, a - b] } else { [a, b] };
                y[0] += l;
                y[1] += r;
            }
            start += n;
            self.filled = end;
            if end == HOP {
                self.finish_hop();
                self.filled = 0;
                self.hop_width = 0;
            }
        }
    }

    // Transposed direct FIR. Sample-major summation keeps the arithmetic
    // order identical even across one-frame callbacks.
    fn add_head(&mut self, end: usize, count: usize) {
        if self.layout.paired == 0 && !self.layout.mid_side {
            // Bilateral rows are contiguous per ear. Keep the current
            // accumulation window local while walking rows in input order.
            let channels = count / 2;
            for ear in 0..2 {
                let offset = ear * channels;
                let src = &self.inputs[offset..offset + channels];
                let h = &self.head[offset..offset + channels];
                for i in self.filled..end {
                    add_bilateral(self.dispatch, &mut self.pending[ear][i..i + HOP], src, h, i);
                }
            }
            return;
        }
        let (pairs, singles) = self.inputs[..count].split_at(self.layout.paired.min(count));
        for lane in 0..2 {
            for i in self.filled..end {
                add_shared(
                    self.dispatch,
                    &mut self.pending[lane][i..i + HOP],
                    &self.head,
                    &self.layout.lanes,
                    lane,
                    pairs,
                    singles,
                    i,
                );
            }
        }
    }

    #[inline(always)]
    fn finish_hop(&mut self) {
        for y in &mut self.pending {
            y.copy_within(HOP.., 0);
            y[HOP..].fill(0.);
        }
        if self.history.is_empty() {
            return;
        }
        let width = self.inputs.len();
        self.newest = if self.newest == 0 {
            self.widths.len()
        } else {
            self.newest
        } - 1;
        self.widths[self.newest] = self.hop_width;
        let (old_widths, new_widths) = self.widths.split_at(self.newest);
        let (older, recent) = self.history.split_at_mut(self.newest * width);
        for (src, spectrum) in self.inputs[..self.hop_width].iter().zip(recent.iter_mut()) {
            self.time[..HOP].copy_from_slice(src);
            self.time[HOP..].fill(0.);
            if self
                .forward
                .process_with_scratch(&mut self.time, &mut self.interleaved, &mut self.scratch)
                .is_err()
            {
                *spectrum = ZERO;
            } else {
                spectrum.load(&self.interleaved);
            }
        }

        // Walk the ring in two contiguous spans, newest to oldest.
        // Y_e[t] = sum_p sum_c X_c[t-p] * H_{c,e}[p+1].
        self.sums.fill(ZERO);
        let history = recent.chunks_exact(width).chain(older.chunks_exact(width));
        let rows = self.head.len();
        let counts = new_widths.iter().chain(old_widths);
        let paired = self.layout.paired;
        for (((x, &count), h), active) in history
            .zip(counts)
            .zip(self.kernels.chunks_exact(rows))
            .zip(self.live_kernels.chunks_exact(rows))
        {
            let (pairs, singles) = x[..count].split_at(paired.min(count));
            let (stereo, mono) = h.split_at(2 * paired);
            // Hold one output spectrum at a time. Each lane still visits
            // the same input rows in order, before any single-lane rows.
            for (lane, sum) in self.sums.iter_mut().enumerate() {
                for (input, pair) in pairs.iter().zip(stereo.as_chunks::<2>().0) {
                    sum.add_product_dispatch(input, &pair[lane], self.dispatch);
                }
            }
            for (((input, kernel), &lane), &live) in singles
                .iter()
                .zip(mono)
                .zip(&self.layout.lanes)
                .zip(&active[2 * paired..])
            {
                if live {
                    self.sums[lane].add_product_dispatch(input, kernel, self.dispatch);
                }
            }
        }
        // Keep both inverse transforms visible to the Win64 stack audit
        // without relying on the compiler to unroll the packing loop.
        self.inverse_lane(0);
        self.inverse_lane(1);
    }

    #[inline(always)]
    fn inverse_lane(&mut self, lane: usize) {
        self.sums[lane].interleave(&mut self.interleaved);
        if self
            .inverse
            .process_with_scratch(&mut self.interleaved, &mut self.time, &mut self.scratch)
            .is_ok()
        {
            for (dst, src) in self.pending[lane].iter_mut().zip(&self.time) {
                *dst += *src;
            }
        }
    }
}

#[inline(never)]
fn add_bilateral(
    dispatch: nsp_vector::Dispatch,
    out: &mut [f32],
    src: &[Block],
    kernels: &[Block],
    i: usize,
) {
    dispatch.run(
        #[inline(always)]
        || {
            for chunk in out.as_chunks_mut::<HOP>().0 {
                // Sum this emission before adding it to already scheduled arrivals.
                // A strong tail otherwise rounds away small channel contributions
                // once per row, on every sample of the hop.
                let mut sum = [0.; HOP];
                for (x, h) in src.iter().zip(kernels) {
                    let v = x[i];
                    for k in 0..HOP {
                        sum[k] += v * h[k];
                    }
                }
                for k in 0..HOP {
                    chunk[k] += sum[k];
                }
            }
        },
    );
}

// Each output lane is independent. Hold its pending window in registers
// while advancing the paired ACNs and remaining rows in source order.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn add_shared(
    dispatch: nsp_vector::Dispatch,
    out: &mut [f32],
    head: &[Block],
    lanes: &[usize],
    lane: usize,
    pairs: &[Block],
    singles: &[Block],
    i: usize,
) {
    dispatch.run(
        #[inline(always)]
        || {
            let (stereo, mono) = head.split_at(pairs.len() * 2);
            for target in out.as_chunks_mut::<HOP>().0 {
                let mut sum = *target;
                for (src, h) in pairs.iter().zip(stereo.as_chunks::<2>().0) {
                    let v = src[i];
                    for k in 0..HOP {
                        sum[k] += v * h[lane][k];
                    }
                }
                for ((src, h), &id) in singles.iter().zip(mono).zip(lanes) {
                    if id == lane {
                        let v = src[i];
                        for k in 0..HOP {
                            sum[k] += v * h[k];
                        }
                    }
                }
                *target = sum;
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise() -> impl FnMut() -> f32 {
        let mut seed = 7_u32;
        move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as i32 as f32 / 2147483648.
        }
    }

    #[test]
    fn split_bins_match_interleaved_complex_sums_bit_for_bit() {
        let mut noise = noise();
        let mut sum = ZERO;
        let mut expected = [Complex32::default(); BINS];
        let mut actual = [Complex32::default(); BINS];
        // Exercise both components even at DC and Nyquist. Check after
        // every row so a later contribution cannot mask a rounding change.
        for row in 0..257 {
            let x = std::array::from_fn(|_| Complex32::new(noise(), noise()));
            let h = std::array::from_fn(|_| Complex32::new(noise(), noise()));
            for k in 0..BINS {
                expected[k] += x[k] * h[k];
            }
            let (mut a, mut b) = (ZERO, ZERO);
            a.load(&x);
            b.load(&h);
            sum.add_product(&a, &b);
            sum.interleave(&mut actual);
            for (k, (a, b)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    (a.re - b.re).abs() <= 1e-6 * (1. + a.re.abs().max(b.re.abs()))
                        && (a.im - b.im).abs() <= 1e-6 * (1. + a.im.abs().max(b.im.abs())),
                    "row {row}, bin {k}"
                );
            }
        }
    }

    fn matrix(channels: usize, taps: usize, symmetric: bool) -> Vec<Vec<[f32; 2]>> {
        let mut rand = noise();
        (0..channels)
            .map(|acn| {
                // Explicit list from the real SN3D sine harmonics through fourth order.
                let odd = [1, 4, 5, 9, 10, 11, 16, 17, 18, 19].contains(&acn);
                (0..taps)
                    .map(|_| {
                        let l = rand() * 0.025;
                        let r = if symmetric {
                            if odd { -l } else { l }
                        } else {
                            rand() * 0.025
                        };
                        [l, r]
                    })
                    .collect()
            })
            .collect()
    }

    // Direct, unpartitioned, double-precision reference using the original
    // filters. No FFT, symmetry assumption or shared implementation helpers.
    fn scalar(h: &[Vec<[f32; 2]>], x: &[Vec<f32>], initial: [f32; 2]) -> Vec<[f64; 2]> {
        let mut y = vec![initial.map(f64::from); x[0].len()];
        for ear in 0..2 {
            let base = if x.len() == h.len() { 0 } else { ear * h.len() };
            for (acn, filter) in h.iter().enumerate() {
                for (t, &sample) in x[base + acn].iter().enumerate() {
                    if sample != 0. {
                        for (out, coef) in y[t..].iter_mut().zip(filter) {
                            out[ear] += f64::from(sample) * f64::from(coef[ear]);
                        }
                    }
                }
            }
        }
        y
    }

    fn render(
        fir: &mut StereoFir,
        inputs: &[Vec<f32>],
        splits: &[usize],
        initial: [f32; 2],
    ) -> Vec<[f32; 2]> {
        let mut output = vec![initial; inputs[0].len()];
        let mut x = Vec::new();
        let mut pos = 0;
        for &len in splits.iter().cycle() {
            let end = (pos + len).min(output.len());
            x.clear();
            for input in inputs {
                x.extend_from_slice(&input[pos..end]);
            }
            fir.process_add(&x, &mut output[pos..end]);
            pos = end;
            if pos == output.len() {
                break;
            }
        }
        output
    }

    fn compare(actual: &[[f32; 2]], expected: &[[f64; 2]]) -> f64 {
        assert_eq!(actual.len(), expected.len());
        let mut worst = f64::NEG_INFINITY;
        for ear in 0..2 {
            let mut signal = 0.;
            let mut error = 0.;
            for (a, b) in actual.iter().zip(expected) {
                signal += b[ear].powi(2);
                error += (f64::from(a[ear]) - b[ear]).powi(2);
            }
            assert!(signal > 0. && error.is_finite());
            let db = 10. * (error / signal).log10();
            assert!(db < -110., "ear {ear}: {db:.3} dB relative residual");
            worst = worst.max(db);
        }
        worst
    }

    #[test]
    fn staggered_signed_impulses_cover_every_acn_and_bilateral_input() {
        for channels in [16, 25] {
            for bilateral in [false, true] {
                let h = matrix(channels, 256, false);
                let mut fir = StereoFir::new(&h, bilateral).unwrap();
                let count = channels * if bilateral { 2 } else { 1 };
                let mut x = vec![vec![0.; 479 + count * 297]; count];
                for (index, row) in x.iter_mut().enumerate() {
                    row[479 + index * 297] = if index % 2 == 0 { 0.5 } else { -0.5 };
                }
                let expected = scalar(&h, &x, [0.; 2]);
                let actual = render(&mut fir, &x, &[480, 127, 1, 4096, 31, 2], [0.; 2]);
                let db = compare(&actual, &expected);
                eprintln!("HOA impulses: {channels} ACNs bilateral={bilateral}, worst {db:.3} dB");
                assert_eq!(fir.tail_frames(), 255);
                // Each input excites both ears on a shared bus, just its own ear
                // on a bilateral bus. Verify the whole response, including tap 0.
                for i in 0..count {
                    let start = 479 + i * 297;
                    for (a, b) in actual[start..start + 256]
                        .iter()
                        .zip(&expected[start..start + 256])
                    {
                        for ear in 0..2 {
                            assert!((f64::from(a[ear]) - b[ear]).abs() < 2e-8);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn broadband_splits_and_drained_tail_match_scalar_for_both_orders() {
        for channels in [16, 25] {
            for (bilateral, symmetric) in [(false, false), (false, true), (true, false)] {
                let h = matrix(channels, 256, symmetric);
                let mut fir = StereoFir::new(&h, bilateral).unwrap();
                let mut rand = noise();
                let count = channels * if bilateral { 2 } else { 1 };
                let mut x = vec![vec![0.; 4096]; count];
                for row in &mut x {
                    row[..1777].fill_with(&mut rand);
                }
                let expected = scalar(&h, &x, [0.; 2]);
                let whole = render(&mut fir, &x, &[4096], [0.; 2]);
                let db = compare(&whole, &expected);
                eprintln!(
                    "HOA noise: {channels} ACNs bilateral={bilateral} symmetric={symmetric}, worst {db:.3} dB"
                );
                assert!(
                    whole[1777 + fir.tail_frames()..]
                        .iter()
                        .flatten()
                        .all(|v| v.abs() < 1e-6)
                );
                for splits in [&[1][..], &[7, 65, 480, 31, 63, 97, 500]] {
                    fir.reset();
                    let split = render(&mut fir, &x, splits, [0.; 2]);
                    assert_eq!(whole, split);
                }
            }
        }
    }

    #[test]
    fn measured_h7_decoder_columns_and_dense_bus_match_direct_convolution() {
        // Test the actual solved coefficients as a matrix FIR, independently
        // of the acoustic quality of the solver or the source encoder.
        let h7 = crate::sofa::Profile::from_bytes(include_bytes!("../data/sadie-h7.sofa").to_vec())
            .unwrap();
        for order in [3, 4] {
            for bilateral in [false, true] {
                let mut h = crate::solver::prepare(order, 0.0875, Some(&h7), bilateral).unwrap();
                let mut fir = if bilateral {
                    let extra = crate::correction::prepare(&h7, &h).unwrap().filters;
                    let fir = StereoFir::with_residual(&h, &extra).unwrap();
                    h.extend(extra);
                    fir
                } else {
                    let fir = StereoFir::new(&h, false).unwrap();
                    assert_eq!(fir.layout.paired, h.len());
                    fir
                };
                let count = h.len() * if bilateral { 2 } else { 1 };
                let stride = h[0].len() + 37;
                let dense_start = 479 + count * stride;
                let mut rand = noise();
                let mut x = vec![vec![0.; dense_start + 719 + h[0].len()]; count];
                for (i, row) in x.iter_mut().enumerate() {
                    row[479 + i * stride] = if i % 2 == 0 { 0.5 } else { -0.5 };
                    for sample in &mut row[dense_start..dense_start + 719] {
                        *sample = 0.125 * rand();
                    }
                }
                let actual = render(&mut fir, &x, &[480, 1, 121, 4096, 37], [0.; 2]);
                let expected = scalar(&h, &x, [0.; 2]);
                let impulse_db = compare(&actual[..dense_start], &expected[..dense_start]);
                let dense_db = compare(&actual[dense_start..], &expected[dense_start..]);
                let peak = actual
                    .iter()
                    .flatten()
                    .zip(expected.iter().flatten())
                    .map(|(&a, &b)| (f64::from(a) - b).abs())
                    .fold(0., f64::max);
                assert!(peak < 10_f64.powf(-110. / 20.));
                eprintln!(
                    "H7 {order}OA bilateral={bilateral}: impulses {impulse_db:.3} dB, dense {dense_db:.3} dB, peak {peak:e}"
                );
            }
        }
    }

    #[test]
    fn folding_requires_exact_parity_and_shared_inputs() {
        let mut h = matrix(25, 261, true);
        let mut folded = StereoFir::new(&h, false).unwrap();
        let mut stereo = StereoFir::prepare(&h, &[], Layout::stereo(h.len())).unwrap();
        assert_eq!(folded.kernels.len() * 2, stereo.kernels.len());
        assert_eq!(folded.head.len() * 2, stereo.head.len());
        let mut rand = noise();
        let mut x = vec![vec![0.; 977]; 25];
        for row in &mut x {
            row.fill_with(&mut rand);
        }
        let expected = scalar(&h, &x, [0.; 2]);
        for fir in [&mut stereo, &mut folded] {
            let y = render(fir, &x, &[53, 1, 480], [0.; 2]);
            compare(&y, &expected);
        }
        let mut separate = StereoFir::new(&h, true).unwrap();
        assert_eq!(separate.kernels.len(), stereo.kernels.len());
        x.extend((0..25).map(|_| vec![0.; 977]));
        let y = render(&mut separate, &x, &[480], [0.; 2]);
        assert!(y.iter().any(|v| v[0].abs() > 0.1));
        assert!(y.iter().all(|v| v[1] == 0.));
        h[24][260][1] = h[24][260][1].next_up();
        let asymmetric = StereoFir::new(&h, false).unwrap();
        assert_eq!(asymmetric.layout.paired, h.len());
    }

    #[test]
    fn variable_filter_lengths_accumulate_and_reset_mid_partition() {
        let initial = [0.125, -0.25];
        for taps in [1, 17, 31, 32, 33, 64, 65, 129, 257] {
            let h = matrix(16, taps, false);
            let mut fir = StereoFir::new(&h, false).unwrap();
            fir.process_add(&vec![1.; 16 * 385], &mut [[0.; 2]; 385]);
            fir.reset();
            fir.process_add(&[], &mut []);
            let mut x = vec![vec![0.; 1000]; 16];
            x[15][0] = -1.;
            x[0][479] = 0.5;
            x[8][500] = -0.75;
            let actual = render(&mut fir, &x, &[1, 477, 2, 77], initial);
            let expected = scalar(&h, &x, initial);
            compare(&actual, &expected);
            assert_eq!(fir.tail_frames(), taps - 1);
            assert_eq!(
                actual[0],
                [initial[0] - h[15][0][0], initial[1] - h[15][0][1]]
            );
        }
    }

    #[test]
    fn bilateral_supplements_share_the_convolution_and_preserve_ear_order() {
        for channels in [16, 25] {
            let h = matrix(channels, 256, false);
            for count in [0, 1, 12, 13, 16] {
                let mut extra = matrix(count, 256, false);
                for (i, filter) in extra.iter_mut().enumerate() {
                    // Production LF basis functions are identical for both
                    // ears, but each receives its own signal. Also exercise
                    // unequal ears and a partially padded final partition.
                    for tap in &mut filter[..192] {
                        tap[1] = tap[0];
                    }
                    filter[192..].fill([0.; 2]);
                    if i % 3 == 1 {
                        filter[190..].fill([0.; 2]);
                        filter[189] = [0.75, -0.25];
                    }
                }
                let mut fir = StereoFir::with_residual(&h, &extra).unwrap();
                let all: Vec<_> = h.iter().chain(&extra).cloned().collect();
                let mut x = vec![vec![0.; 1681]; 2 * all.len()];
                let mut rand = noise();
                for (i, row) in x.iter_mut().enumerate() {
                    row[479 + i] = 0.5;
                    row[800..1392].fill_with(&mut rand);
                }
                let expected = scalar(&all, &x, [0.; 2]);
                let actual = render(&mut fir, &x, &[480, 1, 127, 251], [0.; 2]);
                let db = compare(&actual, &expected);
                eprintln!("HOA {channels} ACNs + {count} LF rows: {db:.3} dB");
                fir.reset();
                assert_eq!(actual, render(&mut fir, &x, &[1], [0.; 2]));
                assert_eq!(fir.tail_frames(), 255);
            }
        }
    }

    #[test]
    fn zero_and_padded_supplements_do_not_leak_or_extend_the_tail() {
        let h = matrix(25, 256, false);
        let mut extra = vec![vec![[0.; 2]; 256]; 13];
        let width = h.len() + extra.len();
        let last = extra.len() - 1;
        extra[0][191][0] = 1.;
        extra[last][33][1] = -0.5;
        let mut fir = StereoFir::with_residual(&h, &extra).unwrap();
        // Only two supplemental inputs have nonzero tail partitions.
        let useful = fir
            .live_kernels
            .chunks_exact(width)
            .flat_map(|ear| &ear[h.len()..])
            .filter(|&&live| live)
            .count();
        assert_eq!(useful, 2);
        let mut x = vec![vec![0.; 913]; 2 * width];
        // Excite only zero filters and the silent ear of each active row.
        for i in 0..extra.len() {
            if i != 0 {
                x[h.len() + i].fill(-0.5);
            }
            if i != last {
                x[width + h.len() + i].fill(0.5);
            }
        }
        let dry = [-0.125, 0.25];
        let y = render(&mut fir, &x, &[9, 1, 113], dry);
        assert!(y.iter().all(|&v| v == dry));
        x[h.len()][479] = 1.;
        x[2 * width - 1][479] = -1.;
        let y = render(&mut fir, &x, &[480, 1, 192], [0.; 2]);
        for (t, [l, r]) in y.into_iter().enumerate() {
            let left = if t == 479 + 191 { 1. } else { 0. };
            let right = if t == 479 + 33 { 0.5 } else { 0. };
            assert!((l - left).abs() < 1e-6 && (r - right).abs() < 1e-6);
        }
        assert_eq!(fir.tail_frames(), 255);
        assert!(StereoFir::with_residual(&h, &matrix(17, 256, false)).is_err());
        assert!(StereoFir::with_residual(&h, &matrix(extra.len(), 192, false)).is_err());
        assert!(StereoFir::with_residual(&h[..17], &extra).is_err());
        extra[last][255][1] = f32::NAN;
        assert!(StereoFir::with_residual(&h, &extra).is_err());
    }

    #[test]
    fn shared_residuals_keep_full_stereo_acns_and_drain_after_handoff() {
        for channels in [16, 25] {
            for symmetric in [true, false] {
                let h = matrix(channels, 256, symmetric);
                let mut extra = matrix(32, 256, false);
                for (i, row) in extra.iter_mut().enumerate() {
                    for sample in &mut row[..224] {
                        sample[1] = if i < 16 { sample[0] } else { -sample[0] };
                    }
                    row[224..].fill([0.; 2]);
                }
                let mut fir = StereoFir::with_shared_residual(&h, &extra).unwrap();
                let paired = if symmetric { 0 } else { channels };
                assert_eq!(fir.layout.paired, paired);
                assert_eq!(fir.head.len(), channels + paired + 32);
                let mut all = h.clone();
                all.extend_from_slice(&extra);
                let mut rand = noise();
                let mut x = vec![vec![0.; 3000]; all.len()];
                let mut actual = vec![[0.; 2]; 3000];
                let mut t = 0;
                for (i, n) in [5, 91, 480, 1, 32, 13, 7, 720, 17, 480, 1, 1153]
                    .into_iter()
                    .enumerate()
                {
                    let end = (t + n).min(actual.len());
                    let acn_only = i % 2 == 1;
                    let width = if acn_only { channels } else { x.len() };
                    let mut planar = Vec::new();
                    for row in &mut x[..width] {
                        if i < 11 {
                            row[t..end].fill_with(&mut rand);
                        }
                        planar.extend_from_slice(&row[t..end]);
                    }
                    if acn_only {
                        fir.process_acn_add(&planar, &mut actual[t..end]);
                    } else {
                        fir.process_add(&planar, &mut actual[t..end]);
                    }
                    t = end;
                }
                assert_eq!(t, actual.len());
                let expected = scalar(&all, &x, [0.; 2]);
                compare(&actual, &expected);
                fir.reset();
                assert_eq!(actual, render(&mut fir, &x, &[1, 4096], [0.; 2]));
                // One asymmetric tap must disable folding even if all
                // preceding samples have exact M/S parity.
                extra[31][255][0] = 0.125;
                let mut full = StereoFir::with_shared_residual(&h, &extra).unwrap();
                assert_eq!(full.layout.paired, channels + 32);
                let y = render(&mut full, &x, &[113], [0.; 2]);
                all[channels + 31][255][0] = 0.125;
                compare(&y, &scalar(&all, &x, [0.; 2]));
                extra.push(vec![[0.; 2]; 256]);
                assert!(StereoFir::with_shared_residual(&h, &extra).is_err());
            }
        }
    }

    #[test]
    fn rejects_incomplete_and_nonfinite_filters_before_rendering() {
        for n in [0, 15, 17, 26] {
            assert!(StereoFir::new(&matrix(n, 65, false), false).is_err());
        }
        assert!(StereoFir::new(&matrix(16, 0, false), true).is_err());
        let mut h = matrix(25, 256, false);
        h[24].pop();
        assert!(StereoFir::new(&h, false).is_err());
        h[24].push([0., f32::NAN]);
        assert!(StereoFir::new(&h, true).is_err());
        h[24][255] = [f32::INFINITY, 0.];
        assert!(StereoFir::new(&h, false).is_err());
    }

    #[test]
    fn bilateral_head_keeps_small_arrivals_on_a_loud_pending_sample() {
        // At sample 31 the first ACN contributes a unit impulse. Each of
        // the other 24 ACNs adds a quarter ulp per frame. Their per-frame
        // sum is exactly representable, as is the final pressure.
        let mut filters = vec![vec![[f32::EPSILON / 4.; 2]; 32]; 25];
        filters[0].fill([0.; 2]);
        filters[0][31] = [1.; 2];
        let mut x = vec![vec![0.; 32]; 50];
        for (ear, channels) in x.chunks_exact_mut(25).enumerate() {
            let sign = if ear == 0 { 1. } else { -1. };
            channels[0][0] = sign;
            for channel in &mut channels[1..] {
                channel[1..].fill(sign);
            }
        }
        let expected = 1. + 31. * 6. * f32::EPSILON;
        let mut fir = StereoFir::new(&filters, true).unwrap();
        for blocks in [&[32][..], &[31, 1], &[1]] {
            fir.reset();
            let y = render(&mut fir, &x, blocks, [0.; 2]);
            assert_eq!(y[31], [expected, -expected]);
        }
    }
}
