//! Independent, rectangular one-ERB power measurements for moving sources.
//! Integrate each frozen pose and each output sample before comparing levels.
//! No per-tone minimum, dB average, or Doppler correction enters this check.
use super::*;

const WINDOW: usize = 48;
const STEP: usize = 25;
const SIZE: usize = FS as usize / STEP;
const LIMIT: f64 = 1.5;

struct Band {
    centre: f64,
    width: f64,
    first: usize,
    weights: Vec<f64>,
}

impl Band {
    fn new(centre: f64) -> Self {
        let width = erb_width(centre);
        let step = STEP as f64;
        let lo = (centre - 0.5 * width) / step;
        let hi = (centre + 0.5 * width) / step;
        // Bin k represents the full cell k +/- 1/2, including the partial
        // cells at either edge. Keep the wings beyond 2 and 16 kHz.
        let first = (lo + 0.5).floor() as usize;
        let end = (hi + 0.5).ceil() as usize;
        assert!(first < end && end <= SIZE / 2);
        let weights: Vec<_> = (first..end)
            .map(|k| {
                let c = k as f64;
                ((c + 0.5).min(hi) - (c - 0.5).max(lo)) / (hi - lo)
            })
            .collect();
        assert!((weights.iter().sum::<f64>() - 1.).abs() < 1e-12);
        Self {
            centre,
            width,
            first,
            weights,
        }
    }

    fn power(&self, bins: &[C]) -> f64 {
        let power = self
            .weights
            .iter()
            .zip(&bins[self.first..])
            .map(|(w, z)| w * z.norm_sqr())
            .sum::<f64>();
        assert!(
            power.is_finite() && power > 0.,
            "invalid frozen ERB power at {} Hz",
            self.centre
        );
        power
    }
}

fn bands(dense: bool) -> Vec<Band> {
    erb_centres()
        .into_iter()
        .enumerate()
        .filter(|(i, _)| dense || [0, 10, 19, 37].contains(i))
        .map(|(_, hz)| Band::new(hz))
        .collect()
}

#[derive(Clone, Copy)]
struct Minimum {
    power: f64,
    at: usize,
}
type Windows = Vec<[Minimum; 2]>;

// Even slots contain windows entirely within one block. Odd slots straddle
// that block and the next. All windows in a slot have the same reference,
// so retaining the lowest power preserves the maximum loss exactly.
fn minima(samples: &[Stereo], n: usize) -> Windows {
    assert!(n >= WINDOW && samples.len() >= n && samples.len().is_multiple_of(n));
    let empty = Minimum {
        power: f64::INFINITY,
        at: 0,
    };
    let mut result = vec![[empty; 2]; 2 * (samples.len() / n) - 1];
    let mut sum = [0.; 2];
    for (i, x) in samples.iter().enumerate() {
        for e in 0..2 {
            sum[e] += x[e];
            if i >= WINDOW {
                sum[e] -= samples[i - WINDOW][e];
            }
        }
        if i + 1 < WINDOW {
            continue;
        }
        let at = i + 1 - WINDOW;
        let slot = at / n + i / n;
        for (m, total) in result[slot].iter_mut().zip(sum) {
            assert!(
                total.is_finite() && total > 0.,
                "invalid moving ERB power at frame {at}"
            );
            if total < m.power {
                *m = Minimum { power: total, at };
            }
        }
    }
    for ear in result.iter_mut().flatten() {
        ear.power /= WINDOW as f64;
    }
    result
}

fn render(
    p: &mut Probe,
    direct: bool,
    path: &[Direction],
    switch: bool,
    bands: &[Band],
) -> Vec<Windows> {
    let n = p.cfg.block_frames;
    let warm = 3840usize.next_multiple_of(n);
    let frames = (path.len() - 1) * n;
    let mut live = vec![Vec::new(); bands.len()];
    let mut result = vec![Vec::new(); bands.len()];
    let first = bands.first().unwrap().first;
    let last = bands.last().unwrap();
    for k in first..last.first + last.weights.len() {
        let mut output = None;
        for (index, band) in bands.iter().enumerate() {
            if k < band.first || k >= band.first + band.weights.len() {
                continue;
            }
            // Adjacent bands share a tone render. Keep only accumulators
            // whose frequency support has not yet ended.
            let y = output
                .get_or_insert_with(|| sweep_signal(p, direct, path, switch, (k * STEP) as f64));
            let acc = &mut live[index];
            if acc.is_empty() {
                acc.resize(frames, [0.; 2]);
            }
            assert_eq!(y.len(), warm + frames);
            let weight = band.weights[k - band.first];
            for (a, pair) in acc.iter_mut().zip(&y[warm..]) {
                for (v, z) in a.iter_mut().zip(pair) {
                    *v += weight * z.norm_sqr();
                }
            }
            if k + 1 == band.first + band.weights.len() {
                result[index] = minima(acc, n);
                *acc = Vec::new();
            }
        }
    }
    result
}

fn between(a: Direction, b: Direction, i: usize) -> Direction {
    let u = i as f64 / 256.;
    Direction {
        az: a.az + u * (b.az - a.az),
        el: a.el + u * (b.el - a.el),
        yaw: a.yaw + u * (b.yaw - a.yaw),
    }
}

fn references(
    p: &mut Probe,
    direct: bool,
    path: &[Direction],
    switch: bool,
    bands: &[Band],
    moving: &[Windows],
) -> Vec<Vec<Stereo>> {
    let fft = FftPlanner::new().plan_fft_forward(SIZE);
    let mut buffer = vec![C::default(); SIZE];
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut sample = |d, route| {
        let ir = frozen_response(p, d, route);
        assert!(ir.len() <= SIZE);
        let mut levels = vec![[0.; 2]; bands.len()];
        for ear in 0..2 {
            buffer.fill(C::default());
            for (z, v) in buffer.iter_mut().zip(&ir) {
                z.re = v[ear];
            }
            fft.process_with_scratch(&mut buffer, &mut scratch);
            for (v, band) in levels.iter_mut().zip(bands) {
                v[ear] = band.power(&buffer);
            }
        }
        levels
    };
    let mut left = sample(path[0], direct);
    if switch {
        let right = sample(path[0], !direct);
        for (a, b) in left.iter_mut().flatten().zip(right.into_iter().flatten()) {
            *a = a.min(b);
        }
        return vec![left; path.len() - 1];
    }
    let mut out = Vec::with_capacity(path.len() - 1);
    for (step, pair) in path.windows(2).enumerate() {
        let right = sample(pair[1], direct);
        let mut best = left;
        let mut index = vec![[0usize; 2]; bands.len()];
        let update =
            |at: usize, value: &[Stereo], best: &mut [Stereo], index: &mut [[usize; 2]]| {
                for ((v, pos), powers) in best.iter_mut().zip(index).zip(value) {
                    for e in 0..2 {
                        if powers[e] < v[e] {
                            v[e] = powers[e];
                            pos[e] = at;
                        }
                    }
                }
            };
        let pose = |i| between(pair[0], pair[1], i);
        update(128, &sample(pose(128), direct), &mut best, &mut index);
        update(256, &right, &mut best, &mut index);
        // A coarse minimum is an upper bound on the true minimum. Include
        // both bordering windows when deciding whether this pose needs
        // additional samples. Refine once for all ears and bands together.
        let start = (2 * step).saturating_sub(1);
        let end = (2 * step + 2).min(moving[0].len());
        let at_risk = |b: usize, e: usize, power: f64| {
            moving[b][start..end]
                .iter()
                .any(|v| power >= 10_f64.powf(0.05) * v[e].power)
        };
        if best
            .iter()
            .enumerate()
            .any(|(b, levels)| (0..2).any(|e| at_risk(b, e, levels[e])))
        {
            for i in (8..256).step_by(8).filter(|i| *i != 128) {
                update(i, &sample(pose(i), direct), &mut best, &mut index);
            }
            let mut extra = [false; 257];
            for (b, pos) in index.iter().enumerate() {
                for (e, &c) in pos.iter().enumerate() {
                    if at_risk(b, e, best[b][e]) {
                        extra[c.saturating_sub(7)..=(c + 7).min(256)].fill(true);
                    }
                }
            }
            for (i, yes) in extra.into_iter().enumerate() {
                if yes && !i.is_multiple_of(8) {
                    update(i, &sample(pose(i), direct), &mut best, &mut index);
                }
            }
        }
        out.push(best);
        left = right;
    }
    out
}

#[derive(Default)]
pub(super) struct Auditory {
    bands: usize,
    windows: usize,
    worst: Worst,
}

impl Auditory {
    pub(super) fn measure(
        &mut self,
        p: &mut Probe,
        reference: &mut Probe,
        direct: bool,
        sweep: Sweep,
        dense: bool,
    ) {
        let n = p.cfg.block_frames;
        let path = sweep.positions(n);
        let switch = matches!(sweep, Sweep::Handoff(_));
        let bands = bands(dense);
        let moving = render(p, direct, &path, switch, &bands);
        let stationary = references(reference, direct, &path, switch, &bands, &moving);
        self.observe(n, sweep, &bands, &moving, &stationary);
    }

    fn observe(
        &mut self,
        n: usize,
        sweep: Sweep,
        bands: &[Band],
        moving: &[Windows],
        stationary: &[Vec<Stereo>],
    ) {
        assert_eq!(moving.len(), bands.len());
        assert!(self.bands == 0 || self.bands == bands.len());
        self.bands = bands.len();
        self.windows += stationary.len() * n + 1 - WINDOW;
        for (b, (band, windows)) in bands.iter().zip(moving).enumerate() {
            assert_eq!(windows.len(), 2 * stationary.len() - 1);
            for (slot, pair) in windows.iter().enumerate() {
                let first = slot / 2;
                let last = slot.div_ceil(2);
                for (ear, &Minimum { power, at }) in pair.iter().enumerate() {
                    let base = stationary[first][b][ear].min(stationary[last][b][ear]);
                    let loss = 10. * (base / power).log10();
                    self.worst.record(loss, || format!(
                        "centre_Hz={:.6} width_Hz={:.6} ear={ear} start={at} {sweep:?} block_frames={n} steps={first}..{last} reference_power={base:.9e} moving_power={power:.9e}",
                        band.centre, band.width,
                    ));
                }
            }
        }
    }

    pub(super) fn report(&self, name: &str) -> bool {
        assert!(self.worst.n > 0);
        let count = self.bands * self.windows * 2;
        let pass = self.worst.value < LIMIT;
        println!(
            "G4 {name} ERB bands={} window_frames={WINDOW} windows_per_band_ear={} step_Hz={STEP}",
            self.bands, self.windows
        );
        println!(
            "{} G4 {name} ERB_loss_dB max={:.7} limit={LIMIT} n={count} {}",
            if pass { "PASS" } else { "FAIL" },
            self.worst.value,
            self.worst.input
        );
        pass
    }
}

// A focused replay can explain a grid witness without re-running thousands
// of directions. Durations count window starts, including disjoint events.
// The sum is synchronous binaural power, not loudness or a substitute for
// either individual ear.
#[cfg(not(test))]
pub(super) fn probe(cfg: &BinauralConfig, d: Direction, hz: f64) {
    let mut p = Probe::new(cfg, N, true);
    let path = Sweep::Handoff(d).positions(N);
    let ir = [true, false].map(|direct| p.impulse(d, direct, None));
    let band = Band::new(hz);
    let cells = band
        .weights
        .iter()
        .enumerate()
        .map(|(i, &w)| (((band.first + i) * STEP) as f64, w))
        .collect();
    println!(
        "DIAG {d:?} centre_Hz={hz} width_Hz={} step_Hz={STEP}",
        band.width
    );
    for (stimulus, tones) in [("tone", vec![(hz, 1.)]), ("ERB", cells)] {
        for (direct, route) in [(true, "A->B"), (false, "B->A")] {
            let mut endpoints = [[0.; 2]; 2];
            let mut moving = vec![[0.; 2]; (path.len() - 1) * N];
            let add = |v: &mut Stereo, z: Phasor, weight: f64| {
                for (power, pressure) in v.iter_mut().zip(z) {
                    *power += weight * pressure.norm_sqr();
                }
            };
            for &(f, weight) in &tones {
                for (v, h) in endpoints.iter_mut().zip(&ir) {
                    add(v, response(h, f), weight);
                }
                let signal = sweep_signal(&mut p, direct, &path, true, f);
                assert_eq!(signal.len(), 3840 + moving.len());
                for (v, &z) in moving.iter_mut().zip(&signal[3840..]) {
                    add(v, z, weight);
                }
            }
            for (index, ear) in ["L", "R", "sum"].into_iter().enumerate() {
                let power = |v: Stereo| if index == 2 { v[0] + v[1] } else { v[index] };
                let [a, b] = endpoints.map(power);
                let db = |x: f64| {
                    assert!(x.is_finite() && x > 0.);
                    10. * x.log10()
                };
                let low = db(a.min(b));
                let high = db(a.max(b));
                for ms in [1, 10, 20] {
                    let n = ms * WINDOW;
                    let (mut loss, mut rise) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
                    let (mut below, mut above) = (0, 0);
                    // Use a fresh sum so the loud endpoint cannot erase
                    // a very quiet final window through cancellation.
                    for window in moving.windows(n) {
                        let y = db(window.iter().copied().map(power).sum::<f64>() / n as f64);
                        let down = low - y;
                        let up = y - high;
                        loss = loss.max(down);
                        rise = rise.max(up);
                        below += usize::from(down >= LIMIT);
                        above += usize::from(up >= LIMIT);
                    }
                    println!(
                        "DIAG {route} {stimulus} {ear} window_ms={ms} A_dB={:.7} B_dB={:.7} loss_dB={loss:.7} rise_dB={rise:.7} loss_ge_1.5_ms={:.6} rise_ge_1.5_ms={:.6}",
                        db(a),
                        db(b),
                        below as f64 / WINDOW as f64,
                        above as f64 / WINDOW as f64
                    );
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn replay_band(p: &mut Probe, d: Direction, hz: f64) -> f64 {
    let sweep = Sweep::Handoff(d);
    let n = p.cfg.block_frames;
    let path = sweep.positions(n);
    let bands = [Band::new(hz)];
    let mut replay = Auditory::default();
    for direct in [true, false] {
        let moving = render(p, direct, &path, true, &bands);
        let stationary = references(p, direct, &path, true, &bands, &moving);
        replay.observe(n, sweep, &bands, &moving, &stationary);
    }
    assert!(replay.worst.n > 0);
    replay.worst.value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_cells_include_both_outer_wings_and_use_linear_power() {
        let grid = bands(true);
        assert_eq!(grid.len(), 38);
        assert_eq!(grid[0].first * STEP, 1875);
        let last = grid.last().unwrap();
        assert_eq!((last.first + last.weights.len() - 1) * STEP, 16875);
        // A single tone in the interior of each band covers exactly 25 Hz.
        // The remaining cells, including fractional edges, carry unit power.
        for band in grid {
            let mut bins = vec![C::new(1., 0.); SIZE];
            bins[(band.centre / STEP as f64).round() as usize] = C::new(0., 2.);
            let expected = 1. + 3. * STEP as f64 / band.width;
            assert!((band.power(&bins) - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn both_ears_keep_the_first_last_and_all_crossing_windows() {
        for n in [127, 480] {
            for start in [0, n - 47, n - 24, n - 1, n, 2 * n - WINDOW] {
                let mut samples = vec![[1.; 2]; 2 * n];
                for x in &mut samples[start..start + WINDOW] {
                    x[1] = 0.25;
                }
                let spans = minima(&samples, n);
                assert_eq!(spans.len(), 3);
                let slot = if start >= n {
                    2
                } else if start + WINDOW > n {
                    1
                } else {
                    0
                };
                assert_eq!(spans[slot][1].at, start);
                assert_eq!(spans[slot][1].power, 0.25);
                assert!(spans.iter().all(|ear| ear[0].power == 1.));
            }
        }
    }

    #[test]
    fn a_crossing_uses_the_weaker_of_both_neighbouring_pose_ranges() {
        let n = 127;
        let mut samples = vec![[1.; 2]; 2 * n];
        samples[n - 24..n + 24].fill([0.25, 1.]);
        let mut audit = Auditory::default();
        audit.observe(
            n,
            Sweep::Horizontal,
            &[Band::new(3000.)],
            &[minima(&samples, n)],
            &[vec![[1.; 2]], vec![[0.5, 1.]]],
        );
        assert_eq!(audit.windows, 207);
        assert!((audit.worst.value - 10. * 2_f64.log10()).abs() < 1e-12);
        assert!(audit.worst.input.contains("ear=0 start=103 "));
    }
}
