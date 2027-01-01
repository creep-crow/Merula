//! K-weighting at 48 kHz. The LFE bypass is added after measurement.
use rustfft::{Fft, FftPlanner, num_complex::Complex64};
use std::sync::Arc;

const FLOOR: f64 = 1e-24;
const SCALAR_MAX_LAG: usize = 8;

fn clean(x: f64) -> f64 {
    if x.is_finite() && x.abs() >= FLOOR {
        x
    } else {
        0.
    }
}

#[derive(Default, Clone, Copy)]
struct Filter([f64; 2]);
impl Filter {
    fn step(&mut self, x: f64, b: [f64; 3], a: [f64; 2]) -> f64 {
        let y = b[0] * x + self.0[0];
        let z1 = b[1] * x - a[0] * y + self.0[1];
        let z2 = b[2] * x - a[1] * y;
        // Flush the coupled state as a pair. Clipping just one delay first
        // breaks pole cancellation and can sustain a silent-input limit cycle.
        self.0 = if z1.is_finite() && z2.is_finite() && z1.abs().max(z2.abs()) >= FLOOR {
            [z1, z2]
        } else {
            [0.; 2]
        };
        y
    }
}
#[derive(Default, Clone, Copy)]
struct Weight([[Filter; 2]; 2]);
impl Weight {
    fn energy(&mut self, x: [f32; 2]) -> f64 {
        let mut sum = 0.;
        for ([s, h], x) in self.0.iter_mut().zip(x) {
            let y = s.step(
                clean(x.into()),
                [1.53512485958697, -2.69169618940638, 1.19839281085285],
                [-1.69065929318241, 0.73248077421585],
            );
            let v = h.step(y, [1., -2., 1.], [-1.99004745483398, 0.99007225036621]);
            sum += v * v;
        }
        sum
    }
}
/// 400 ms K-weighted windows, 75% overlap, absolute and relative gates.
/// Returns negative infinity if no complete window passes the absolute gate.
pub fn integrated_lufs(stereo: &[[f32; 2]]) -> f64 {
    const HOP: usize = 4800;
    // Replay the meter for the relative gate, keeping four 100 ms sums
    // instead of allocating per-sample and per-window histories.
    let mean = |threshold: f64| {
        let mut f = Weight::default();
        let mut hops = [0.; 4];
        let mut n = 0usize;
        let mut sum = 0.;
        for (i, hop) in stereo.chunks_exact(HOP).enumerate() {
            hops[i % 4] = hop.iter().map(|&x| f.energy(x)).sum::<f64>();
            if i < 3 {
                continue;
            }
            let p = hops.iter().sum::<f64>() / (4 * HOP) as f64;
            if p >= threshold {
                n += 1;
                sum += p;
            }
        }
        sum / n.max(1) as f64
    };
    let absolute = 10f64.powf((-70. + 0.691) / 10.);
    let relative = mean(absolute) / 10.;
    -0.691 + 10. * mean(absolute.max(relative)).log10()
}

/// Stereo programme statistics for one transport block, excluding LFE.
/// Accumulate linear powers and cross-products across all render slices.
/// Per-slice dB values and normalized correlations cannot be averaged.
#[derive(Clone, Copy, Debug, Default)]
pub struct Correlation {
    left: f64,
    right: f64,
    cross: f64,
}

impl Correlation {
    #[inline]
    pub fn push(&mut self, [a, b]: [f32; 2]) {
        let (a, b) = (clean(a.into()), clean(b.into()));
        self.left += a * a;
        self.right += b * b;
        self.cross += a * b;
    }

    pub fn extend(&mut self, frames: &[[f32; 2]]) {
        for &frame in frames {
            self.push(frame);
        }
    }

    /// Return left-minus-right level in dB and signed interaural correlation.
    pub fn finish(self) -> (f32, f32) {
        // Apply the squared amplitude floor only after merging all slices.
        let l = self.left.max(FLOOR * FLOOR);
        let r = self.right.max(FLOOR * FLOOR);
        (
            (10. * (l / r).log10()) as f32,
            (self.cross / (l * r).sqrt()).clamp(-1., 1.) as f32,
        )
    }
}

pub fn correlation(frames: &[[f32; 2]]) -> (f32, f32) {
    let mut stats = Correlation::default();
    stats.extend(frames);
    stats.finish()
}

/// The result of a bounded interaural cross-correlation search.
///
/// `value` keeps the sign of the winning correlation. `lag_frames` is the
/// offset to apply to the right channel when it is compared with the left
/// channel. A positive value therefore means that the right channel is late.
/// Callers in a low-rate analysis worker can reuse [`IaccWorkspace`] to avoid
/// per-hop heap allocations without changing the audio render path.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Iacc {
    pub value: f32,
    pub lag_frames: i32,
}

impl Iacc {
    pub fn lag_us(self, sample_rate_hz: u32) -> i32 {
        if sample_rate_hz == 0 {
            return 0;
        }
        ((i64::from(self.lag_frames) * 1_000_000) / i64::from(sample_rate_hz)) as i32
    }
}

fn effective_lag_bounds(length: usize, max_lag_frames: usize) -> Option<(usize, usize)> {
    if length < 2 {
        return None;
    }
    let min_overlap = (length / 4).max(2);
    let effective_max_lag = max_lag_frames.min(length.saturating_sub(min_overlap));
    Some((min_overlap, effective_max_lag))
}

fn update_best_iacc(
    best: &mut Iacc,
    best_abs: &mut f64,
    lag: isize,
    cross: f64,
    power_left: f64,
    power_right: f64,
) {
    let denominator = (power_left * power_right).sqrt();
    if !denominator.is_finite() || denominator < FLOOR {
        return;
    }
    let value = (cross / denominator).clamp(-1.0, 1.0);
    let magnitude = value.abs();
    // On equal magnitudes prefer the smallest absolute lag. This makes a
    // stationary stereo pair report zero instead of an arbitrary edge lag.
    let replace = magnitude > *best_abs + 1e-12
        || ((magnitude - *best_abs).abs() <= 1e-12
            && (lag.unsigned_abs() < best.lag_frames.unsigned_abs() as usize));
    if replace {
        *best_abs = magnitude;
        best.value = value as f32;
        best.lag_frames = lag as i32;
    }
}

trait StereoSamples {
    fn len(&self) -> usize;
    fn left(&self, index: usize) -> f32;
    fn right(&self, index: usize) -> f32;
}

impl StereoSamples for &[[f32; 2]] {
    #[inline(always)]
    fn len(&self) -> usize {
        (*self).len()
    }

    #[inline(always)]
    fn left(&self, index: usize) -> f32 {
        self[index][0]
    }

    #[inline(always)]
    fn right(&self, index: usize) -> f32 {
        self[index][1]
    }
}

struct PlanarChannels<'a> {
    left: &'a [f32],
    right: &'a [f32],
}

impl<'a> PlanarChannels<'a> {
    #[inline(always)]
    fn new(left: &'a [f32], right: &'a [f32]) -> Self {
        let length = left.len().min(right.len());
        Self {
            left: &left[..length],
            right: &right[..length],
        }
    }
}

impl StereoSamples for PlanarChannels<'_> {
    #[inline(always)]
    fn len(&self) -> usize {
        self.left.len()
    }

    #[inline(always)]
    fn left(&self, index: usize) -> f32 {
        self.left[index]
    }

    #[inline(always)]
    fn right(&self, index: usize) -> f32 {
        self.right[index]
    }
}

fn true_lag_iacc_scalar<S: StereoSamples>(samples: S, effective_max_lag: usize) -> Iacc {
    let length = samples.len();
    let mut best = Iacc::default();
    let mut best_abs = -1.0_f64;
    for lag in -(effective_max_lag as isize)..=(effective_max_lag as isize) {
        let (start, end) = if lag >= 0 {
            (0usize, length - lag as usize)
        } else {
            ((-lag) as usize, length)
        };
        let mut cross = 0.0_f64;
        let mut power_left = 0.0_f64;
        let mut power_right = 0.0_f64;
        for index in start..end {
            let l = clean(f64::from(samples.left(index)));
            let r = clean(f64::from(samples.right((index as isize + lag) as usize)));
            power_left += l * l;
            power_right += r * r;
            cross += l * r;
        }
        update_best_iacc(
            &mut best,
            &mut best_abs,
            lag,
            cross,
            power_left,
            power_right,
        );
    }
    best
}

/// Reusable workspace for O(N log N) FFT-based true-lag IACC computation.
///
/// Caches `rustfft` `f64` forward/inverse plans and scratch buffers so repeated
/// calls with the same or smaller window sizes perform zero heap allocations.
pub struct IaccWorkspace {
    planner: FftPlanner<f64>,
    fft_len: usize,
    forward: Option<Arc<dyn Fft<f64>>>,
    inverse: Option<Arc<dyn Fft<f64>>>,
    buf_left: Vec<Complex64>,
    buf_right: Vec<Complex64>,
    scratch: Vec<Complex64>,
    prefix_left: Vec<f64>,
    prefix_right: Vec<f64>,
}

impl Default for IaccWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl IaccWorkspace {
    pub fn new() -> Self {
        Self {
            planner: FftPlanner::new(),
            fft_len: 0,
            forward: None,
            inverse: None,
            buf_left: Vec::new(),
            buf_right: Vec::new(),
            scratch: Vec::new(),
            prefix_left: Vec::new(),
            prefix_right: Vec::new(),
        }
    }

    /// Pre-plan FFTs and pre-allocate scratch buffers for the given window and
    /// lag search range so subsequent calls perform zero heap allocations.
    pub fn with_capacity(length: usize, max_lag_frames: usize) -> Self {
        let mut workspace = Self::new();
        if let Some((_, effective_max_lag)) = effective_lag_bounds(length, max_lag_frames)
            && effective_max_lag > SCALAR_MAX_LAG
        {
            workspace.prepare(length, effective_max_lag);
        }
        workspace
    }

    fn prepare(&mut self, length: usize, effective_max_lag: usize) {
        let fft_len = (length + effective_max_lag).next_power_of_two().max(2);
        if self.fft_len != fft_len || self.forward.is_none() || self.inverse.is_none() {
            let forward = self.planner.plan_fft_forward(fft_len);
            let inverse = self.planner.plan_fft_inverse(fft_len);
            let scratch_len = forward
                .get_inplace_scratch_len()
                .max(inverse.get_inplace_scratch_len());
            if self.scratch.len() < scratch_len {
                self.scratch.resize(scratch_len, Complex64::new(0.0, 0.0));
            }
            self.forward = Some(forward);
            self.inverse = Some(inverse);
            self.fft_len = fft_len;
        }
        if self.buf_left.len() < fft_len {
            self.buf_left.resize(fft_len, Complex64::new(0.0, 0.0));
        }
        if self.buf_right.len() < fft_len {
            self.buf_right.resize(fft_len, Complex64::new(0.0, 0.0));
        }
        let prefix_len = length + 1;
        if self.prefix_left.len() < prefix_len {
            self.prefix_left.resize(prefix_len, 0.0);
        }
        if self.prefix_right.len() < prefix_len {
            self.prefix_right.resize(prefix_len, 0.0);
        }
    }

    fn finish_fft(&mut self, length: usize, effective_max_lag: usize) -> Iacc {
        let fft_len = self.fft_len;
        self.buf_left[length..fft_len].fill(Complex64::new(0.0, 0.0));
        self.buf_right[length..fft_len].fill(Complex64::new(0.0, 0.0));

        let forward = self
            .forward
            .as_ref()
            .expect("forward FFT plan must be prepared");
        let inverse = self
            .inverse
            .as_ref()
            .expect("inverse FFT plan must be prepared");
        let scratch_len = forward
            .get_inplace_scratch_len()
            .max(inverse.get_inplace_scratch_len());
        let scratch = &mut self.scratch[..scratch_len];

        forward.process_with_scratch(&mut self.buf_left[..fft_len], scratch);
        forward.process_with_scratch(&mut self.buf_right[..fft_len], scratch);
        for (l, r) in self.buf_left[..fft_len]
            .iter_mut()
            .zip(&self.buf_right[..fft_len])
        {
            *l = l.conj() * *r;
        }
        inverse.process_with_scratch(&mut self.buf_left[..fft_len], scratch);

        let inv_fft_len = 1.0 / fft_len as f64;
        let total_left = self.prefix_left[length];
        let total_right = self.prefix_right[length];
        let mut best = Iacc::default();
        let mut best_abs = -1.0_f64;
        for lag in -(effective_max_lag as isize)..=(effective_max_lag as isize) {
            let (cross, power_left, power_right) = if lag >= 0 {
                let u = lag as usize;
                (
                    self.buf_left[u].re * inv_fft_len,
                    self.prefix_left[length - u].max(0.0),
                    (total_right - self.prefix_right[u]).max(0.0),
                )
            } else {
                let u = (-lag) as usize;
                (
                    self.buf_left[fft_len - u].re * inv_fft_len,
                    (total_left - self.prefix_left[u]).max(0.0),
                    self.prefix_right[length - u].max(0.0),
                )
            };
            update_best_iacc(
                &mut best,
                &mut best_abs,
                lag,
                cross,
                power_left,
                power_right,
            );
        }
        best
    }

    fn compute_samples<S: StereoSamples>(&mut self, samples: S, max_lag_frames: usize) -> Iacc {
        let length = samples.len();
        let Some((_, effective_max_lag)) = effective_lag_bounds(length, max_lag_frames) else {
            return Iacc::default();
        };
        if effective_max_lag <= SCALAR_MAX_LAG {
            return true_lag_iacc_scalar(samples, effective_max_lag);
        }
        self.prepare(length, effective_max_lag);
        self.prefix_left[0] = 0.0;
        self.prefix_right[0] = 0.0;
        let mut acc_l = 0.0_f64;
        let mut acc_r = 0.0_f64;
        for i in 0..length {
            let l = clean(f64::from(samples.left(i)));
            let r = clean(f64::from(samples.right(i)));
            acc_l += l * l;
            acc_r += r * r;
            self.prefix_left[i + 1] = acc_l;
            self.prefix_right[i + 1] = acc_r;
            self.buf_left[i] = Complex64::new(l, 0.0);
            self.buf_right[i] = Complex64::new(r, 0.0);
        }
        self.finish_fft(length, effective_max_lag)
    }

    /// Compute signed true-lag IACC from separate left and right channel slices.
    pub fn compute_channels(&mut self, left: &[f32], right: &[f32], max_lag_frames: usize) -> Iacc {
        self.compute_samples(PlanarChannels::new(left, right), max_lag_frames)
    }

    /// Compute signed true-lag IACC from interleaved stereo frames.
    pub fn compute(&mut self, frames: &[[f32; 2]], max_lag_frames: usize) -> Iacc {
        self.compute_samples(frames, max_lag_frames)
    }
}

fn true_lag_iacc_samples<S: StereoSamples>(samples: S, max_lag_frames: usize) -> Iacc {
    let Some((_, effective_max_lag)) = effective_lag_bounds(samples.len(), max_lag_frames) else {
        return Iacc::default();
    };
    if effective_max_lag <= SCALAR_MAX_LAG {
        return true_lag_iacc_scalar(samples, effective_max_lag);
    }
    IaccWorkspace::new().compute_samples(samples, max_lag_frames)
}

/// Compute signed interaural cross-correlation at the best lag.
///
/// This is intentionally separate from [`correlation`], whose result is the
/// zero-lag coefficient used by the existing output metrics. The overlap is
/// bounded to the supplied input and lags with less than one quarter of the
/// input are ignored. That guard prevents a single-sample edge overlap from
/// producing a spurious unit correlation when a caller requests a very large
/// search range.
pub fn true_lag_iacc(frames: &[[f32; 2]], max_lag_frames: usize) -> Iacc {
    true_lag_iacc_samples(frames, max_lag_frames)
}

/// Channel-slice form of [`true_lag_iacc`].
///
/// Callers invoking this repeatedly on a hot analysis loop should prefer
/// [`IaccWorkspace::compute_channels`] to reuse FFT plans and scratch buffers.
pub fn true_lag_iacc_channels(left: &[f32], right: &[f32], max_lag_frames: usize) -> Iacc {
    true_lag_iacc_samples(PlanarChannels::new(left, right), max_lag_frames)
}

#[cfg(test)]
#[test]
fn weighting_reaches_exact_silence_without_a_limit_cycle() {
    let mut meter = Weight::default();
    assert!(meter.energy([1., -1.]) > 0.);
    for _ in 0..24000 {
        meter.energy([0.; 2]);
    }
    for _ in 0..480 {
        assert_eq!(meter.energy([0.; 2]), 0.);
    }
}

#[test]
fn segmented_correlation_preserves_the_complete_transport_block() {
    // The first and last intervals have opposite signs and very different
    // energy. Looking at the last slice alone would report a reversed image.
    let mut frames = [[0.; 2]; 480];
    frames[..120].fill([0.75, 0.25]);
    frames[120..240].fill([0.125, -0.25]);
    frames[360..].fill([-0.0625, 0.125]);
    let whole = correlation(&frames);
    let power_l = 0.75_f64.powi(2) + 0.125_f64.powi(2) + 0.0625_f64.powi(2);
    let power_r = 2. * 0.25_f64.powi(2) + 0.125_f64.powi(2);
    let cross = 0.75 * 0.25 - 0.125 * 0.25 - 0.0625 * 0.125;
    assert_eq!(whole.0, (10. * (power_l / power_r).log10()) as f32);
    assert_eq!(whole.1, (cross / (power_l * power_r).sqrt()) as f32);
    assert_ne!(whole, correlation(&frames[360..]));
    for size in [1, 120, 127, 480] {
        let mut stats = Correlation::default();
        for (i, segment) in frames.chunks(size).enumerate() {
            if i.is_multiple_of(2) {
                stats.extend(segment);
            } else {
                for &sample in segment {
                    stats.push(sample);
                }
            }
        }
        assert_eq!(stats.finish(), whole);
    }
    assert_eq!(Correlation::default().finish(), (0., 0.));
}

#[test]
fn true_lag_iacc_does_not_alias_zero_lag_correlation() {
    let lag = 19usize;
    let mut frames = vec![[0.; 2]; 512];
    for index in 0..frames.len() {
        let source = ((index as f64 * 0.37).sin() + (index as f64 * 0.11).cos()) as f32;
        frames[index][0] = source;
        if index >= lag {
            frames[index][1] = frames[index - lag][0];
        }
    }
    let zero = correlation(&frames);
    let iacc = true_lag_iacc(&frames, 64);
    assert!(
        zero.1.abs() < 0.95,
        "zero-lag correlation unexpectedly aligned: {zero:?}"
    );
    assert!(
        iacc.value > 0.98,
        "true lag IACC did not recover the delayed pair: {iacc:?}"
    );
    assert_eq!(iacc.lag_frames, lag as i32);
    assert_eq!(iacc.lag_us(48_000), 395);
}

#[test]
fn true_lag_iacc_rejects_silent_or_too_short_input() {
    assert_eq!(true_lag_iacc(&[], 80), Iacc::default());
    assert_eq!(true_lag_iacc(&[[0.; 2]], 80), Iacc::default());
    assert_eq!(true_lag_iacc(&[[0.; 2]; 16], 80), Iacc::default());
    let mut ws = IaccWorkspace::new();
    assert_eq!(ws.compute(&[], 80), Iacc::default());
    assert_eq!(ws.compute(&[[0.; 2]], 80), Iacc::default());
    assert_eq!(
        ws.compute_channels(&[0.; 16], &[0.; 16], 80),
        Iacc::default()
    );
}

#[cfg(test)]
fn scalar_reference_channels(left: &[f32], right: &[f32], max_lag_frames: usize) -> Iacc {
    let channels = PlanarChannels::new(left, right);
    let Some((_, effective_max_lag)) = effective_lag_bounds(channels.len(), max_lag_frames) else {
        return Iacc::default();
    };
    true_lag_iacc_scalar(channels, effective_max_lag)
}

#[cfg(test)]
fn assert_iacc_close(actual: Iacc, expected: Iacc, context: &str) {
    assert_eq!(
        actual.lag_frames, expected.lag_frames,
        "lag mismatch for {context}: actual={actual:?} expected={expected:?}"
    );
    assert!(
        (actual.value - expected.value).abs() <= 1e-6,
        "value mismatch for {context}: actual={actual:?} expected={expected:?}"
    );
}

#[test]
fn fft_iacc_matches_scalar_reference_across_lags_ties_and_sanitization() {
    let mut ws = IaccWorkspace::new();

    // Positive lag, negative lag, inverted polarity, and tiny scalar-path lag.
    for &(length, max_lag, delay, sign) in &[
        (256usize, 64usize, 23isize, 1.0_f32),
        (256, 64, -37, 1.0),
        (256, 64, -19, -1.0),
        (64, 8, 5, 1.0),
        (64, 8, -4, -1.0),
        (512, 384, 100, 1.0),
    ] {
        let mut left = vec![0.0_f32; length];
        let mut right = vec![0.0_f32; length];
        for (i, sample) in left.iter_mut().enumerate() {
            let s = ((i as f64 * 0.29).sin()
                + 0.5 * (i as f64 * 0.71).cos()
                + 0.25 * (i as f64 * 1.13).sin()) as f32;
            *sample = s;
        }
        for (i, sample) in right.iter_mut().enumerate() {
            let src = i as isize - delay;
            if src >= 0 && (src as usize) < length {
                *sample = sign * left[src as usize];
            }
        }
        let frames: Vec<[f32; 2]> = left.iter().zip(&right).map(|(&l, &r)| [l, r]).collect();
        let expected = scalar_reference_channels(&left, &right, max_lag);
        let label = format!("len={length}, max_lag={max_lag}, delay={delay}, sign={sign}");
        assert_iacc_close(true_lag_iacc(&frames, max_lag), expected, &label);
        assert_iacc_close(
            true_lag_iacc_channels(&left, &right, max_lag),
            expected,
            &label,
        );
        assert_iacc_close(ws.compute(&frames, max_lag), expected, &label);
        assert_iacc_close(
            ws.compute_channels(&left, &right, max_lag),
            expected,
            &label,
        );
    }

    // Stationary signal tie-breaking must prefer lag 0.
    let stationary_l = vec![0.5_f32; 256];
    let stationary_r = vec![0.5_f32; 256];
    let stationary_frames: Vec<[f32; 2]> = stationary_l
        .iter()
        .zip(&stationary_r)
        .map(|(&l, &r)| [l, r])
        .collect();
    let expected_tie = scalar_reference_channels(&stationary_l, &stationary_r, 64);
    assert_eq!(expected_tie.lag_frames, 0);
    assert_iacc_close(
        ws.compute_channels(&stationary_l, &stationary_r, 64),
        expected_tie,
        "stationary tie",
    );
    assert_iacc_close(
        ws.compute(&stationary_frames, 64),
        expected_tie,
        "stationary tie frames",
    );

    // Equal-magnitude opposite lags (+k and -k) must resolve identically to scalar.
    let mut sym_l = vec![0.0_f32; 256];
    let mut sym_r = vec![0.0_f32; 256];
    sym_l[128] = 1.0;
    sym_r[128 - 20] = 1.0;
    sym_r[128 + 20] = 1.0;
    let expected_sym = scalar_reference_channels(&sym_l, &sym_r, 64);
    assert_eq!(expected_sym.lag_frames, -20);
    assert_iacc_close(
        ws.compute_channels(&sym_l, &sym_r, 64),
        expected_sym,
        "symmetric opposite lags",
    );

    // NaN, Inf, and subnormal values below FLOOR must be sanitized identically.
    let mut dirty_l = vec![0.0_f32; 256];
    let mut dirty_r = vec![0.0_f32; 256];
    for i in 0..256 {
        dirty_l[i] = ((i as f64 * 0.31).sin()) as f32;
        if i >= 17 {
            dirty_r[i] = dirty_l[i - 17];
        }
    }
    dirty_l[5] = f32::NAN;
    dirty_l[10] = f32::INFINITY;
    dirty_l[15] = f32::NEG_INFINITY;
    dirty_r[20] = f32::NAN;
    dirty_r[25] = 1e-30_f32;
    let expected_dirty = scalar_reference_channels(&dirty_l, &dirty_r, 64);
    assert_iacc_close(
        ws.compute_channels(&dirty_l, &dirty_r, 64),
        expected_dirty,
        "sanitized nan/inf/subnormal",
    );

    // All-NaN / subnormal-only signals must return Iacc::default().
    let all_bad = vec![f32::NAN; 128];
    let all_subnormal = vec![1e-30_f32; 128];
    assert_eq!(ws.compute_channels(&all_bad, &all_bad, 32), Iacc::default());
    assert_eq!(
        ws.compute_channels(&all_subnormal, &all_subnormal, 32),
        Iacc::default()
    );
}

#[test]
fn fft_iacc_matches_scalar_reference_at_binaspect_analysis_size() {
    const ANALYSIS_SIZE: usize = 4096;
    const MAX_LAG: usize = ANALYSIS_SIZE / 4;
    let delay = 217usize;
    let mut left = vec![0.0_f32; ANALYSIS_SIZE];
    let mut right = vec![0.0_f32; ANALYSIS_SIZE];
    for i in 0..ANALYSIS_SIZE {
        let mut x = (i as u64)
            .wrapping_add(0x1234_5678)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        left[i] = ((x >> 40) as f32 / ((1u32 << 23) as f32)) - 1.0;
        if i >= delay {
            right[i] = 0.8 * left[i - delay];
        }
    }
    let expected = scalar_reference_channels(&left, &right, MAX_LAG);
    let mut ws = IaccWorkspace::with_capacity(ANALYSIS_SIZE, MAX_LAG);
    let actual_ws = ws.compute_channels(&left, &right, MAX_LAG);
    let actual_fn = true_lag_iacc_channels(&left, &right, MAX_LAG);
    assert_eq!(expected.lag_frames, delay as i32);
    assert_iacc_close(actual_ws, expected, "binaspect 4096/1024 workspace");
    assert_iacc_close(actual_fn, expected, "binaspect 4096/1024 fn");
}

#[test]
fn true_lag_iacc_channels_truncates_unequal_lengths() {
    let mut left = vec![0.0_f32; 256];
    let mut right = vec![0.0_f32; 256];
    for (i, sample) in left.iter_mut().enumerate() {
        *sample = ((i as f64 * 0.29).sin() + 0.5 * (i as f64 * 0.71).cos()) as f32;
    }
    for (i, sample) in right.iter_mut().enumerate() {
        if i >= 5 {
            *sample = left[i - 5];
        }
    }
    let mut long_left = left.clone();
    long_left.extend_from_slice(&[9.0_f32; 64]);
    let mut long_right = right.clone();
    long_right.extend_from_slice(&[-9.0_f32; 48]);

    let frames: Vec<[f32; 2]> = left.iter().zip(&right).map(|(&l, &r)| [l, r]).collect();
    let mut ws = IaccWorkspace::new();
    for max_lag in [SCALAR_MAX_LAG, 64] {
        let expected = true_lag_iacc(&frames, max_lag);
        assert_eq!(
            true_lag_iacc_channels(&long_left, &right, max_lag),
            expected
        );
        assert_eq!(
            true_lag_iacc_channels(&left, &long_right, max_lag),
            expected
        );
        assert_eq!(ws.compute_channels(&long_left, &right, max_lag), expected);
        assert_eq!(ws.compute_channels(&left, &long_right, max_lag), expected);
    }
}
