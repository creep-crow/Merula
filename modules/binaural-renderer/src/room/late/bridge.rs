//! Causal transition from scattered wall energy to the diffuse field.
//!
//! Weight propagation *lags*. A fade on the stream's wall clock would
//! suppress another source's new reflection or cut a previous tail. Each
//! ray reads both incident SN3D pressure and the live scattering return at
//! the appropriate history offset. The six distinct specular arrivals stay
//! separate and are never gated.
use super::{Ears, HISTORY, Lane, MIXING, Readout, SAMPLE_RATE_HZ};

const CELL: usize = SAMPLE_RATE_HZ as usize / 1500;
const STEPS: usize = 10;
pub(super) const WIDTH: usize = STEPS * CELL;
const MAX_CELLS: usize = MIXING / CELL + 1;
const _: () = assert!(HISTORY > MIXING + WIDTH);

struct Ray {
    // How many frames before the last transition tap this ray arrives.
    advance: usize,
    line: usize,
    jitter: [usize; 2],
    #[cfg_attr(not(test), allow(dead_code))]
    sign: f32,
    signed_scatter: f32,
    diffuse: f32,
}

pub(super) struct Bridge {
    rays: Vec<Ray>,
}

impl Bridge {
    pub(super) fn new() -> Self {
        let mut rng = 0x17aa_e2b3u32;
        let mut draw = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };

        // Reverse a truncated Schroeder allpass so that most of the
        // late energy enters at the end of the mixing interval. A single
        // delayed copy there would switch on abruptly, and equally spaced
        // copies of equal amplitude would comb the diffuse return.
        let a = 0.68_f32;
        let mut energy = 0.;
        let mut rays: Vec<_> = (0..MAX_CELLS)
            .map(|i| {
                let advance = i * CELL;
                let t = 1. - (i as f32 / STEPS as f32).min(1.);
                let (sin, cos) = (t * std::f32::consts::FRAC_PI_2).sin_cos();
                let ap = if i == 0 {
                    a
                } else {
                    (1. - a * a) * (-a).powi(i as i32 - 1)
                };
                let diffuse = ap * sin;
                energy += diffuse * diffuse;
                let centre = draw() as usize % 8;
                let spacing = draw() as usize % 25;
                let mut jitter = [centre, centre + spacing];
                if draw() & 1 == 0 {
                    jitter.swap(0, 1);
                }
                debug_assert!(jitter[0] <= 31 && jitter[1] <= 31);
                let sign = if draw() & 1 == 0 { 1. } else { -1. };
                let scatter = cos.max(0.);
                Ray {
                    advance,
                    line: i * 5 % 8,
                    jitter,
                    sign,
                    signed_scatter: scatter * sign,
                    diffuse,
                }
            })
            .collect();
        let gain = energy.sqrt().recip();
        for ray in &mut rays {
            ray.diffuse *= gain;
        }
        Self { rays }
    }

    #[inline]
    pub(super) fn sample(
        &self,
        time: usize,
        history_ears: &[Ears],
        history_silence: &[u32],
        incident: &[f32],
        read: &Readout,
    ) -> [f32; 2] {
        let ears: &[Ears; HISTORY] = history_ears.try_into().unwrap();
        let silences: &[u32; HISTORY] = history_silence.try_into().unwrap();
        let (lines, _) = incident.as_chunks::<HISTORY>();
        let lines: &[[f32; HISTORY]; 8] = lines.try_into().unwrap();

        let mut out = [0.; 2];
        // The final ray is purely diffuse. It fixes the exact support of
        // the response for draining; the other taps all arrive earlier.
        let head = time.wrapping_sub(1);
        let count = (read.onset - read.wall) / CELL;
        let mut scatter_acc = [0.; 2];
        if time > read.onset + 31 && count >= STEPS {
            let base_idx = (head - read.onset) % HISTORY;
            let mut idx = base_idx;
            for ray in &self.rays[..STEPS] {
                let silence = silences[idx] as usize;
                if silence <= read.duration {
                    let b = diffuse_pressure(ears[idx], silence, read);
                    out[0] += ray.diffuse * b[0];
                    out[1] += ray.diffuse * b[1];
                }
                idx += CELL;
                if idx >= HISTORY {
                    idx -= HISTORY;
                }
            }
            let mut idx = base_idx + CELL;
            if idx >= HISTORY {
                idx -= HISTORY;
            }
            for ray in &self.rays[1..=count] {
                let ring = &lines[ray.line & 7];
                let d0 = ray.jitter[0] & 31;
                let d1 = ray.jitter[1] & 31;
                let j0 = if idx >= d0 {
                    idx - d0
                } else {
                    idx + HISTORY - d0
                };
                let j1 = if idx >= d1 {
                    idx - d1
                } else {
                    idx + HISTORY - d1
                };
                let w = ray.signed_scatter;
                scatter_acc[0] += ring[j0] * w;
                scatter_acc[1] += ring[j1] * w;
                idx += CELL;
                if idx >= HISTORY {
                    idx -= HISTORY;
                }
            }
        } else {
            for (i, ray) in self.rays[..=count].iter().enumerate() {
                let lag = read.onset - ray.advance;
                if time <= lag {
                    continue;
                }
                let at = head - lag;
                if i != 0 {
                    let ring = &lines[ray.line & 7];
                    let w = ray.signed_scatter;
                    for (ear, jitter) in scatter_acc.iter_mut().zip(ray.jitter) {
                        if at >= jitter {
                            *ear += ring[(at - jitter) % HISTORY] * w;
                        }
                    }
                }
                if i < STEPS {
                    let idx = at % HISTORY;
                    let silence = silences[idx] as usize;
                    if silence <= read.duration {
                        let b = diffuse_pressure(ears[idx], silence, read);
                        out[0] += ray.diffuse * b[0];
                        out[1] += ray.diffuse * b[1];
                    }
                }
            }
        }
        out[0] += scatter_acc[0] * read.scatter;
        out[1] += scatter_acc[1] * read.scatter;
        out
    }
}

#[inline]
fn diffuse_pressure(ears: Ears, silence: usize, read: &Readout) -> [f32; 2] {
    // Bound an otherwise infinite IIR tail. Start the release only during
    // silence, at the very end of the requested decay.
    let fade = if silence + super::RELEASE > read.duration {
        let u = (read.duration + 1 - silence) as f32 / super::RELEASE as f32;
        u * u * (3. - 2. * u)
    } else {
        1.
    };
    ears.0.map(|ear: Lane| {
        let x = (ear[read.lane] * read.gains[0] + ear[read.lane + 1] * read.gains[1]) * fade;
        if x.abs() >= 1e-24 { x } else { 0. }
    })
}

#[cfg(test)]
mod tests;
