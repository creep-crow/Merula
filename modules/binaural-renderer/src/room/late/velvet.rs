//! Stereo dark-velvet pickup. Use a fixed, stratified realization of the
//! uniform interaural flight-time distribution. Each pair shares sign and
//! pulse width but taps independent times on the same scattering line.
use super::{DECAYS, FS, Field, LANES, Lane, SAMPLE_RATE_HZ};

const HZ: usize = 1500;
const CELL: usize = SAMPLE_RATE_HZ as usize / HZ;
const COUNT: usize = 24;
const LINES: usize = 8;
const HISTORY: usize = 1024;
const TRANSIT: usize = 5;

// Left / right time, polarity, box width, line. The left times occupy
// consecutive 1/1500 s cells, starting at 12 frames. One draw per stratum
// of [-0.175/343, +0.175/343] s, quantized to the nearest sample. Selected
// offline for smooth decay, channel balance and signed band coherence.
const PULSES: [(usize, usize, i8, usize, usize); COUNT] = [
    (19, 0, -1, 2, 1),
    (72, 61, 1, 2, 7),
    (99, 89, -1, 1, 2),
    (122, 146, 1, 1, 0),
    (158, 172, -1, 3, 6),
    (197, 202, -1, 1, 5),
    (218, 216, -1, 2, 4),
    (262, 256, 1, 2, 3),
    (279, 298, 1, 1, 0),
    (300, 315, -1, 1, 1),
    (338, 348, 1, 2, 7),
    (367, 384, -1, 1, 5),
    (421, 422, -1, 2, 3),
    (436, 415, -1, 3, 4),
    (469, 475, -1, 1, 6),
    (493, 496, 1, 3, 2),
    (532, 515, 1, 3, 1),
    (580, 602, 1, 3, 3),
    (597, 583, -1, 3, 0),
    (648, 641, 1, 3, 4),
    (667, 644, 1, 3, 5),
    (691, 690, 1, 2, 7),
    (717, 701, -1, 2, 2),
    (766, 777, 1, 2, 6),
];

// The early diffuse pulses and the recirculating line outputs both carry
// live state. The transition is a function of *lag*, never of time since
// playback started. FDN energy accumulates over the taps, so each coupling
// uses a difference of powers. The feedforward envelope compensates for
// the mean 160-frame trip to the first network return.
fn handoff(cell: f32) -> (f32, f32) {
    let u = (cell / (COUNT - TRANSIT) as f32).clamp(0., 1.);
    let (s, c) = (u * std::f32::consts::FRAC_PI_2).sin_cos();
    (c.max(0.), s * s)
}

struct LineTap {
    delays: [usize; 2],
    early: Lane,
    late: Lane,
}

pub(super) struct Velvet {
    early_history: Vec<f32>,
    late_history: Vec<Lane>,
    taps: Vec<LineTap>,
    line_ranges: [usize; LINES + 1],
    max_delay: usize,
}

impl Velvet {
    pub(super) fn new() -> Self {
        let mut per_line: [Vec<LineTap>; LINES] = std::array::from_fn(|_| Vec::new());
        let mut max_delay = 0;
        for (i, (left, right, sign, width, line)) in PULSES.into_iter().enumerate() {
            let k = i as f32;
            let early = handoff(k - TRANSIT as f32 + 0.5).0;
            let increment = handoff(k + 1.).1 - handoff(k).1;
            let late = (increment * 8. * TRANSIT as f32).sqrt();
            let amplitude = f32::from(sign) / (width as f32).sqrt();
            let envelope = DECAYS.map(|t| amplitude * 10f32.powf(-3. * left as f32 / (FS * t)));
            assert!(left.max(right) + width <= HISTORY && (left - 12) / CELL == i);
            max_delay = max_delay.max(left.max(right) + width - 1);
            for j in 0..width {
                per_line[line].push(LineTap {
                    delays: [left + j, right + j],
                    early: envelope.map(|x| x * early),
                    late: envelope.map(|x| x * late),
                });
            }
        }
        let mut taps = Vec::new();
        let mut line_ranges = [0; LINES + 1];
        for (line, mut group) in per_line.into_iter().enumerate() {
            taps.append(&mut group);
            line_ranges[line + 1] = taps.len();
        }
        Self {
            early_history: vec![0.; LINES * HISTORY],
            late_history: vec![[0.; LANES]; LINES * HISTORY],
            taps,
            line_ranges,
            max_delay,
        }
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.early_history.capacity() * std::mem::size_of::<f32>()
            + self.late_history.capacity() * std::mem::size_of::<Lane>()
            + self.taps.capacity() * std::mem::size_of::<LineTap>()
    }

    #[inline]
    pub(super) fn pickup(&mut self, time: usize, early: [f32; 8], late: Field) -> [Lane; 2] {
        let write_idx = time & (HISTORY - 1);
        for line in 0..LINES {
            let slot = line * HISTORY + write_idx;
            self.early_history[slot] = early[line];
            self.late_history[slot] = late[line];
        }
        let mut ears = [[0.; LANES]; 2];
        if time >= self.max_delay {
            for line in 0..LINES {
                let base = line * HISTORY;
                let early_ring = &self.early_history[base..base + HISTORY];
                let late_ring = &self.late_history[base..base + HISTORY];
                for tap in &self.taps[self.line_ranges[line]..self.line_ranges[line + 1]] {
                    let idx_l = (time - tap.delays[0]) & (HISTORY - 1);
                    let idx_r = (time - tap.delays[1]) & (HISTORY - 1);
                    let el = early_ring[idx_l];
                    let ll = late_ring[idx_l];
                    let er = early_ring[idx_r];
                    let lr = late_ring[idx_r];
                    for j in 0..LANES {
                        ears[0][j] += el * tap.early[j] + ll[j] * tap.late[j];
                        ears[1][j] += er * tap.early[j] + lr[j] * tap.late[j];
                    }
                }
            }
        } else {
            for line in 0..LINES {
                let base = line * HISTORY;
                let early_ring = &self.early_history[base..base + HISTORY];
                let late_ring = &self.late_history[base..base + HISTORY];
                for tap in &self.taps[self.line_ranges[line]..self.line_ranges[line + 1]] {
                    for (out, delay) in ears.iter_mut().zip(tap.delays) {
                        if time >= delay {
                            let idx = (time - delay) & (HISTORY - 1);
                            let e = early_ring[idx];
                            let l = late_ring[idx];
                            for j in 0..LANES {
                                out[j] += e * tap.early[j] + l[j] * tap.late[j];
                            }
                        }
                    }
                }
            }
        }
        ears
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn one_pulse_per_cell_with_both_interaural_jitter_signs() {
        assert_eq!(CELL * HZ, SAMPLE_RATE_HZ as usize);
        let mut jitter = PULSES.map(|(left, right, _, _, _)| right as f64 - left as f64);
        jitter.sort_by(f64::total_cmp);
        let span = 0.175 * FS as f64 / 343.;
        assert!(jitter[0] < 0. && jitter[COUNT - 1] > 0.);
        for (i, lag) in jitter.into_iter().enumerate() {
            let lo = span * (2. * i as f64 / COUNT as f64 - 1.);
            let hi = span * (2. * (i + 1) as f64 / COUNT as f64 - 1.);
            assert!(
                (lo - 0.5..=hi + 0.5).contains(&lag),
                "stratum {i} lag {lag}"
            );
        }
        for (i, (left, _, sign, width, _)) in PULSES.into_iter().enumerate() {
            assert_eq!((left - 12) / CELL, i);
            assert_eq!(sign.abs(), 1);
            assert!((1..=3).contains(&width));
        }
    }

    // Probe the two paths at the running pickup. The first impulse excites
    // the unscattered input, the second the FDN outputs. De-embed the
    // per-tap box, sign and decay. This measures the transition on a smooth
    // reference without treating discrete wall arrivals as a power error.
    fn probe(ear: usize, lane: usize) -> [[f64; 2]; COUNT] {
        let responses = [true, false].map(|direct| {
            let mut v = Velvet::new();
            (0..HISTORY)
                .map(|time| {
                    let single = if time == 0 { 1. } else { 0. };
                    let (a, b) = if direct { (single, 0.) } else { (0., single) };
                    f64::from(v.pickup(time, [a; 8], [[b; LANES]; 8])[ear][lane])
                })
                .collect::<Vec<_>>()
        });
        let levels = PULSES.map(|(left, right, sign, width, _)| {
            let h = [left, right][ear];
            let unit = f64::from(sign)
                * 10_f64.powf(-3. * left as f64 / (FS as f64 * f64::from(DECAYS[lane])))
                / (width as f64).sqrt();
            responses
                .each_ref()
                .map(|response| response[h..h + width].iter().sum::<f64>() / (width as f64 * unit))
        });
        let mut total = 0.;
        let cumulative = levels.map(|[_, g]| {
            // At the centre of a cell, half of the current increment has
            // arrived. There are eight lines and five cells per round trip.
            let next = total + g * g / 40.;
            let avg = (total + next) * 0.5;
            total = next;
            avg.sqrt()
        });
        std::array::from_fn(|i| [levels[i][0], if i < 5 { 0. } else { cumulative[i - 5] }])
    }

    const WINDOW: usize = 480;

    fn deviation(signal: &[f64], reference: &[f64]) -> f64 {
        let power = |x: &[f64]| x.iter().map(|v| v * v).sum::<f64>();
        signal
            .windows(WINDOW)
            .zip(reference.windows(WINDOW))
            .map(|(y, r)| {
                let delta = 10. * (power(y) / power(r)).log10();
                assert!(!delta.is_nan());
                delta.abs()
            })
            .fold(0., f64::max)
    }

    #[test]
    fn g6_live_handoff_keeps_short_time_band_energy_and_detects_missing_or_repeated_audio() {
        // Two smooth quadrature returns with the same decay have equal
        // energy. Sweep each band separately and evaluate every 10 ms
        // sliding window, including both sides of the transition.
        let mut worst = 0_f64;
        for ear in 0..2 {
            for (lane, decay) in DECAYS.into_iter().enumerate() {
                let measured = probe(ear, lane);
                for center in [500., 1000., 2000., 4000., 8000.] {
                    let (rendered, reference): (Vec<_>, Vec<_>) = (0..4 * WINDOW)
                        .map(|frame| {
                            let pos = ((frame as f64 - WINDOW as f64) / CELL as f64)
                                .clamp(0., (COUNT - 1) as f64);
                            let i = pos.floor() as usize;
                            let j = (i + 1).min(COUNT - 1);
                            let [early, late] = [0, 1].map(|idx| {
                                measured[i][idx]
                                    + (measured[j][idx] - measured[i][idx]) * pos.fract()
                            });
                            let t = frame as f64 / FS as f64;
                            let env = 10_f64.powf(-3. * t / f64::from(decay));
                            let (sin, cos) = (TAU * center * t).sin_cos();
                            (env * (cos * early + sin * late), env * cos)
                        })
                        .unzip();
                    let delta = deviation(&rendered, &reference);
                    worst = worst.max(delta);
                    assert!(
                        delta < 0.5,
                        "ear={ear} decay={decay} band={center} delta={delta} dB"
                    );
                    let mut dropped = rendered.clone();
                    dropped[WINDOW..2 * WINDOW].fill(0.);
                    assert!(deviation(&dropped, &reference) > 0.5);
                    let mut repeated = rendered;
                    repeated.copy_within(WINDOW..2 * WINDOW, 2 * WINDOW);
                    assert!(deviation(&repeated, &reference) > 0.5);
                }
            }
        }
        eprintln!("G6 10 ms handoff, worst band error={worst:.6} dB");
    }
}
