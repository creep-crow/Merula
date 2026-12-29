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
