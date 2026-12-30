//! K-weighting at 48 kHz. The LFE bypass is added after measurement.
const FLOOR: f64 = 1e-24;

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
/// The search is deliberately scalar and allocation-free so callers can use it
/// from a low-rate analysis worker without changing the audio render path.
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

/// Maximum lag used by the default IACC diagnostic window (80 ms at 48 kHz).
pub const DEFAULT_IACC_MAX_LAG_FRAMES: usize = 3_840;

/// Compute signed interaural cross-correlation at the best lag.
///
/// This is intentionally separate from [`correlation`], whose result is the
/// zero-lag coefficient used by the existing output metrics. The overlap is
/// bounded to the supplied input and lags with less than one quarter of the
/// input are ignored. That guard prevents a single-sample edge overlap from
/// producing a spurious unit correlation when a caller requests a very large
/// search range.
pub fn true_lag_iacc(frames: &[[f32; 2]], max_lag_frames: usize) -> Iacc {
    let length = frames.len();
    if length < 2 {
        return Iacc::default();
    }
    let max_lag = max_lag_frames.min(length.saturating_sub(1));
    let min_overlap = (length / 4).max(2);
    let mut best = Iacc::default();
    let mut best_abs = -1.0_f64;
    for lag in -(max_lag as isize)..=(max_lag as isize) {
        let (start, end) = if lag >= 0 {
            (0usize, length - lag as usize)
        } else {
            ((-lag) as usize, length)
        };
        if end.saturating_sub(start) < min_overlap {
            continue;
        }
        let mut cross = 0.0_f64;
        let mut power_left = 0.0_f64;
        let mut power_right = 0.0_f64;
        for index in start..end {
            let l = clean(f64::from(frames[index][0]));
            let r = clean(f64::from(frames[(index as isize + lag) as usize][1]));
            power_left += l * l;
            power_right += r * r;
            cross += l * r;
        }
        let denominator = (power_left * power_right).sqrt();
        if !denominator.is_finite() || denominator < FLOOR {
            continue;
        }
        let value = (cross / denominator).clamp(-1.0, 1.0);
        let magnitude = value.abs();
        let replace = magnitude > best_abs + 1e-12
            || ((magnitude - best_abs).abs() <= 1e-12
                && (lag.unsigned_abs() < best.lag_frames.unsigned_abs() as usize));
        if replace {
            best_abs = magnitude;
            best.value = value as f32;
            best.lag_frames = lag as i32;
        }
    }
    best
}

/// Allocation-free channel-slice form of [`true_lag_iacc`].
pub fn true_lag_iacc_channels(left: &[f32], right: &[f32], max_lag_frames: usize) -> Iacc {
    let length = left.len().min(right.len());
    if length < 2 {
        return Iacc::default();
    }
    let max_lag = max_lag_frames.min(length.saturating_sub(1));
    let min_overlap = (length / 4).max(2);
    let mut best = Iacc::default();
    let mut best_abs = -1.0_f64;
    for lag in -(max_lag as isize)..=(max_lag as isize) {
        let (start, end) = if lag >= 0 {
            (0usize, length - lag as usize)
        } else {
            ((-lag) as usize, length)
        };
        if end.saturating_sub(start) < min_overlap {
            continue;
        }
        let mut cross = 0.0_f64;
        let mut power_left = 0.0_f64;
        let mut power_right = 0.0_f64;
        for index in start..end {
            let l = clean(f64::from(left[index]));
            let r = clean(f64::from(right[(index as isize + lag) as usize]));
            power_left += l * l;
            power_right += r * r;
            cross += l * r;
        }
        let denominator = (power_left * power_right).sqrt();
        if !denominator.is_finite() || denominator < FLOOR {
            continue;
        }
        let value = (cross / denominator).clamp(-1.0, 1.0);
        let magnitude = value.abs();
        // On equal magnitudes prefer the smallest absolute lag. This makes a
        // stationary stereo pair report zero instead of an arbitrary edge lag.
        let replace = magnitude > best_abs + 1e-12
            || ((magnitude - best_abs).abs() <= 1e-12
                && (lag.unsigned_abs() < best.lag_frames.unsigned_abs() as usize));
        if replace {
            best_abs = magnitude;
            best.value = value as f32;
            best.lag_frames = lag as i32;
        }
    }
    best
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
}
