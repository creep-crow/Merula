//! Complementary stereo crossfeed. Mid is untouched. For feed ratio f <= 1,
//! each first-order side shelf is (k + sT)/(1 + sT), k = (1-f)/(1+f).
//! Their average stays in the right half of the unit disc at every frequency.
//! No delayed copy of the dry channel is subtracted.
use crate::{CrossfeedConfig, SAMPLE_RATE_HZ, mixer::FADE};

const FLOOR: f64 = 1e-24;

#[derive(Clone, Copy, Default)]
struct Coefficients {
    lowpass: [f64; 2],
    amount: f64,
}

impl Coefficients {
    fn from_config(c: &CrossfeedConfig) -> Self {
        let fs = f64::from(SAMPLE_RATE_HZ);
        let feed = (10f64.powf(f64::from(c.feed_db) / 20.)
            * f64::from(c.angle_deg).to_radians().cos()
            / 30f64.to_radians().cos())
        .min(1.);
        let t = 1. / (std::f64::consts::PI * f64::from(c.lowpass_hz) / fs).tan();
        // The low-frequency group delay of the cross/direct ratio is
        // (1+f) times the mean time constant. Add the requested ITD there,
        // retaining a prewarped pole at the chosen crossover.
        let extra = 4. * fs * f64::from(c.itd_us) * 1e-6 / (1. + feed);
        Self {
            lowpass: [1. / (1. + t), 1. / (1. + t + extra)],
            amount: feed / (1. + feed),
        }
    }

    fn approach(&mut self, target: Self, frames_left: usize) {
        let n = frames_left as f64;
        self.amount += (target.amount - self.amount) / n;
        for (v, end) in self.lowpass.iter_mut().zip(target.lowpass) {
            *v += (end - *v) / n;
        }
    }
}

#[derive(Default)]
pub(crate) struct Crossfeed {
    config: Option<CrossfeedConfig>,
    current: Coefficients,
    target: Coefficients,
    remaining: usize,
    low: [f64; 2],
}

impl Crossfeed {
    /// Silent input multiplies each state by 1 - 2g. The slowest pole
    /// between the current and requested settings bounds the whole ramp,
    /// even when an edit was submitted immediately before end of stream.
    pub fn tail(&self, cfg: &CrossfeedConfig) -> usize {
        if self.low == [0.; 2] {
            return 0;
        }
        let target = if self.config.as_ref() == Some(cfg) {
            self.target
        } else {
            Coefficients::from_config(cfg)
        };
        let mut frames = 0;
        for (i, state) in self.low.iter().enumerate() {
            if *state != 0. {
                let g = self.current.lowpass[i].min(target.lowpass[i]);
                let n = (FLOOR / state.abs()).ln() / (-2. * g).ln_1p();
                // Require a strict crossing of the floor, allowing for roundoff.
                frames = frames.max(n.ceil() as usize + 1);
            }
        }
        frames
    }

    pub fn process(&mut self, stereo: &mut [[f32; 2]], cfg: &CrossfeedConfig) {
        if self.config.as_ref() != Some(cfg) {
            self.target = Coefficients::from_config(cfg);
            if self.config.is_some() {
                self.remaining = FADE;
            } else {
                self.current = self.target;
            }
            self.config = Some(cfg.clone());
        }
        for [l, r] in stereo {
            if self.remaining != 0 {
                self.current.approach(self.target, self.remaining);
                self.remaining -= 1;
            }
            if *l == *r && self.low == [0.; 2] {
                continue;
            }
            let side = (f64::from(*l) - f64::from(*r)) * 0.5;
            let mut sum = 0.;
            for (state, g) in self.low.iter_mut().zip(self.current.lowpass) {
                // Trapezoidal one-pole. Its state stays continuous on retuning.
                let v = (side - *state) * g;
                let low = *state + v;
                let next = low + v;
                *state = if next.abs() >= FLOOR && next.is_finite() {
                    next
                } else {
                    0.
                };
                sum += low;
            }
            let bleed = sum * self.current.amount;
            *l = (f64::from(*l) - bleed) as f32;
            *r = (f64::from(*r) + bleed) as f32;
        }
    }
}
