//! Eight-line scattering network. Four real orthogonal butterflies are
//! interleaved with unequal delay banks. The final short delays are nested
//! in allpasses. Each stage is paraunitary before the explicit wall loss.
use super::{FS, LANES, Lane, length};

const LINES: usize = 8;
pub(super) type Field = [Lane; LINES];

// In microseconds. A traversal of the four banks averages about 3.3 ms.
// Nonuniform lengths break up coincidences on successive round trips.
const FLIGHT: [usize; LINES] = [1271, 1521, 1854, 2104, 2354, 2729, 3146, 3479];
const CROSS: [usize; LINES] = [896, 354, 771, 229, 479, 604, 979, 271];
const FINE: [usize; LINES] = [146, 396, 62, 479, 354, 104, 229, 271];
const DIFFUSE: [usize; LINES] = [104, 62, 167, 42, 146, 229, 83, 188];
const INJECT: [f32; LINES] = [1., -1., 1., 1., -1., -1., 1., -1.];
const ALLPASS: [f32; LINES] = [0.37, -0.31, 0.41, 0.29, -0.33, 0.39, -0.28, -0.43];

// ISO 9613-1 air absorption expressed as a bounded amplitude coefficient.
// The renderer uses one pole per line, so the high-frequency shelf and air
// loss are applied once in the same energy ledger rather than as two stacked
// shelves. The low-frequency reference remains unity.
fn iso9613_air_absorption_db_per_m(freq_hz: f32) -> f32 {
    // ISO 9613-1, 20 °C and 50% relative humidity.  Frequencies are in Hz
    // and the result is dB/m.  Keeping the relaxation terms in the standard
    // form avoids the several-orders-of-magnitude error that collapses the
    // scattering pole at the upper bands.
    let f = freq_hz.clamp(500., 8_000.);
    let t = 293.15_f32;
    let h = 1.154_f32;
    let fr_o = 24.0 + 4.04e4 * h * (0.02 + h) / (0.391 + h);
    let fr_n = (t / 293.15).powf(-0.5)
        * (9.0 + 280.0 * h * (-4.17 * ((t / 293.15).powf(-1.0 / 3.0) - 1.0)).exp());
    let oxygen = 0.01275 * (-2239.1 / t).exp() / (fr_o + f * f / fr_o);
    let nitrogen = 0.1068 * (-3352.0 / t).exp() / (fr_n + f * f / fr_n);
    8.686 * f * f * (1.84e-11 + oxygen + nitrogen)
}

fn unified_hf_air_pole(rt60: f32, delay_frames: usize, line: usize) -> f32 {
    let line_hz = 500. + 750. * line as f32;
    let dist_m = (delay_frames as f32 / FS) * 343.;
    let air_db = iso9613_air_absorption_db_per_m(line_hz) * dist_m;
    let excess_db = 60. * 0.08 * delay_frames as f32 / (rt60 * FS) + air_db;
    (0.5 * (1. - 10f32.powf(-excess_db / 20.))).clamp(0., 0.5)
}

// Keep dying recurrences out of the subnormal range, including the inner
// allpass feedback. The output is gated separately at the room floor.
#[inline]
fn state(x: f32) -> f32 {
    if x.abs() >= 1e-24 { x } else { 0. }
}

struct Bank<const CAP: usize> {
    ring: Vec<Lane>,
    delay: [usize; LINES],
    loss: Field,
}

impl<const CAP: usize> Bank<CAP> {
    fn new(microseconds: [usize; LINES]) -> Self {
        let delay = microseconds.map(length);
        assert!(CAP.is_power_of_two() && delay.iter().all(|&x| x > 0 && x < CAP));
        Self {
            ring: vec![[0.; LANES]; LINES * CAP],
            delay,
            loss: delay.map(|d| super::DECAYS.map(|t| 10f32.powf(-3. * d as f32 / (t * FS)))),
        }
    }

    #[inline]
    fn propagate<const DIFFUSER: bool>(&mut self, time: usize, x: &mut Field) {
        for (i, line) in x.iter_mut().enumerate() {
            let delay = self.delay[i];
            let base = i * CAP;
            let previous = if time >= delay {
                self.ring[base + ((time - delay) & (CAP - 1))]
            } else {
                [0.; LANES]
            };
            let mut write = *line;
            for j in 0..LANES {
                let arrival = self.loss[i][j] * previous[j];
                if DIFFUSER {
                    // y = (a + z^-d) / (1 + a z^-d) x, with loss inside
                    // the delay. For a lossless delay this is allpass.
                    let y = arrival + ALLPASS[i] * line[j];
                    write[j] = state(write[j] - ALLPASS[i] * y);
                    line[j] = y;
                } else {
                    line[j] = arrival;
                }
            }
            self.ring[base + (time & (CAP - 1))] = write;
        }
    }
}

#[inline]
fn scatter<const STRIDE: usize>(x: &mut Field, cos: f32, sin: f32) {
    for i in 0..LINES {
        if i & STRIDE == 0 {
            let a = x[i];
            let b = x[i + STRIDE];
            for j in 0..LANES {
                x[i][j] = cos * a[j] + sin * b[j];
                x[i + STRIDE][j] = sin * a[j] - cos * b[j];
            }
        }
    }
}

pub(super) struct Network {
    flight: Bank<256>,
    cross: Bank<64>,
    fine: Bank<32>,
    diffuser: Bank<16>,
    feedback: Field,
    previous: Field,
    absorption: Lane,
}

impl Network {
    pub(super) fn new() -> Self {
        Self {
            flight: Bank::new(FLIGHT),
            cross: Bank::new(CROSS),
            fine: Bank::new(FINE),
            diffuser: Bank::new(DIFFUSE),
            feedback: [[0.; LANES]; LINES],
            previous: [[0.; LANES]; LINES],
            // One unified physical pole per line. This replaces the former
            // two-tap shelf and includes ISO 9613-1 air attenuation once.
            absorption: super::DECAYS.map(|t| unified_hf_air_pole(t, length(FLIGHT[0]), 0)),
        }
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.flight.ring.capacity() * std::mem::size_of::<Lane>()
            + self.cross.ring.capacity() * std::mem::size_of::<Lane>()
            + self.fine.ring.capacity() * std::mem::size_of::<Lane>()
            + self.diffuser.ring.capacity() * std::mem::size_of::<Lane>()
    }

    pub(super) fn reset(&mut self) {
        self.feedback = [[0.; LANES]; LINES];
        self.previous = [[0.; LANES]; LINES];
    }

    #[inline]
    pub(super) fn step(&mut self, time: usize, input: [f32; LINES]) -> Field {
        use std::f32::consts::FRAC_1_SQRT_2 as Q;
        let mut x = self.feedback;
        for ((line, sign), incident) in x.iter_mut().zip(INJECT).zip(input) {
            for v in line {
                *v += sign * incident * (Q * 0.5);
            }
        }
        self.flight.propagate::<false>(time, &mut x);
        scatter::<1>(&mut x, Q, Q);
        self.cross.propagate::<false>(time, &mut x);
        scatter::<2>(&mut x, Q, Q);
        self.fine.propagate::<false>(time, &mut x);
        scatter::<4>(&mut x, Q, Q);
        self.diffuser.propagate::<true>(time, &mut x);
        // A final pi/8 rotation avoids cancelling the first butterfly.
        scatter::<1>(&mut x, 0.923_879_5, 0.382_683_43);
        for (i, line) in x.iter().enumerate() {
            for (j, &current) in line.iter().enumerate() {
                let hp = current - self.previous[i][j];
                self.feedback[i][j] = state(current - hp * self.absorption[j]);
                self.previous[i][j] = state(current);
            }
        }
        x
    }
}

#[cfg(test)]
mod damping_tests {
    use super::{iso9613_air_absorption_db_per_m, unified_hf_air_pole};

    #[test]
    fn iso9613_reference_bands_are_physical() {
        let bands = [
            iso9613_air_absorption_db_per_m(500.),
            iso9613_air_absorption_db_per_m(1_000.),
            iso9613_air_absorption_db_per_m(2_000.),
            iso9613_air_absorption_db_per_m(4_000.),
            iso9613_air_absorption_db_per_m(8_000.),
        ];
        assert!(bands.windows(2).all(|w| w[1] > w[0]));
        assert!((0.001..0.01).contains(&bands[0]));
        assert!((0.002..0.02).contains(&bands[1]));
        assert!((0.01..0.06).contains(&bands[3]));
        assert!((0.04..0.2).contains(&bands[4]));
    }

    #[test]
    fn air_absorption_and_pole_are_bounded_and_monotonic() {
        assert!(iso9613_air_absorption_db_per_m(8_000.) > iso9613_air_absorption_db_per_m(500.));
        for rt in [0.1, 0.28, 0.8] {
            let pole = unified_hf_air_pole(rt, 256, 0);
            assert!((0. ..=0.5).contains(&pole));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossless_scattering_preserves_the_energy_of_every_independent_input() {
        let mut network = Network::new();
        for b in [
            &mut network.flight.loss,
            &mut network.cross.loss,
            &mut network.fine.loss,
            &mut network.diffuser.loss,
        ] {
            *b = [[1.; LANES]; LINES];
        }
        network.absorption = [0.; LANES];
        // Inspect one trip only. Remove the external recirculation after
        // each tick, leaving the allpass feedback intact.
        for source in 0..LINES {
            network.reset();
            network.feedback[source] = [1.; LANES];
            let mut power = [0_f64; LANES];
            for t in 0..1024 {
                for line in network.step(t, [0.; LINES]) {
                    for (e, v) in power.iter_mut().zip(line) {
                        *e += f64::from(v).powi(2);
                    }
                }
                network.feedback = [[0.; LANES]; LINES];
            }
            for p in power {
                assert!((p - 1.).abs() < 1e-6, "source={source} power={p}");
            }
        }
    }
}
