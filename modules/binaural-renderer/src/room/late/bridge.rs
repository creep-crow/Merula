//! Causal transition from scattered wall energy to the diffuse field.
//!
//! Weight propagation *lags*. A fade on the stream's wall clock would
//! suppress another source's new reflection or cut a previous tail. Each
//! ray reads both incident SN3D pressure and the live scattering return at
//! the appropriate history offset. The six distinct specular arrivals stay
//! separate and are never gated.
use super::{HISTORY, Lane, MIXING, Readout, Return, SAMPLE_RATE_HZ};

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
    sign: f32,
    scatter: f32,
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
                Ray {
                    advance,
                    line: i * 5 % 8,
                    jitter,
                    sign: if draw() & 1 == 0 { 1. } else { -1. },
                    scatter: cos.max(0.),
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
        history: &[Return],
        incident: &[[f32; 8]],
        read: &Readout,
    ) -> [f32; 2] {
        let mut out = [0.; 2];
        // The final ray is purely diffuse. It fixes the exact support of
        // the response for draining; the other taps all arrive earlier.
        let head = time.wrapping_sub(1);
        let count = (read.onset - read.wall) / CELL;
        for (i, ray) in self.rays[..=count].iter().enumerate() {
            let lag = read.onset - ray.advance;
            if time <= lag {
                continue;
            }
            let at = head - lag;
            // Bridge taps follow the same exponential T60 ledger as the
            // diffuse return. This prevents the short-room plateau inversion
            // where a 100 ms bridge could become louder than its source.
            let decay = 10f32.powf(-3. * lag as f32 / read.duration.max(1) as f32);
            let mut a = [0.; 2];
            if i != 0 {
                for (ear, jitter) in a.iter_mut().zip(ray.jitter) {
                    if at >= jitter {
                        *ear = incident[(at - jitter) & (HISTORY - 1)][ray.line]
                            * ray.sign
                            * read.scatter
                            * decay;
                    }
                }
            }
            let b = if i < STEPS {
                let value = &history[at & (HISTORY - 1)];
                // Match the continuous incident-tap envelope through the
                // bridge crossfade. The bridge contributes the same RT60
                // decay as the discrete incident path.
                diffuse_pressure(value, read).map(|x| x * decay)
            } else {
                [0.; 2]
            };
            for ear in 0..2 {
                out[ear] += ray.scatter * a[ear] + ray.diffuse * b[ear];
            }
        }
        out
    }
}

#[inline]
fn diffuse_pressure(value: &Return, read: &Readout) -> [f32; 2] {
    if value.silence > read.duration {
        return [0.; 2];
    }
    // Bound an otherwise infinite IIR tail. Start the release only during
    // silence, at the very end of the requested decay.
    let fade = if value.silence + super::RELEASE > read.duration {
        let u = (read.duration + 1 - value.silence) as f32 / super::RELEASE as f32;
        u * u * (3. - 2. * u)
    } else {
        1.
    };
    value.ears.map(|ear: Lane| {
        let x = (ear[read.lane] * read.gains[0] + ear[read.lane + 1] * read.gains[1]) * fade;
        if x.abs() >= 1e-24 { x } else { 0. }
    })
}

#[cfg(test)]
mod tests;
