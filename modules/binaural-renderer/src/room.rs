//! Phase 0 room preview. Discrete image taps and a short diffuse tail.
//! A measured room can instead be supplied by the host's partitioned convolver.
use crate::{HybridSpatialConfig, SAMPLE_RATE_HZ, direct_path::REFERENCE_DELAY, mixer::FADE};

pub trait MeasuredRoom: Send {
    fn reset(&mut self);
    fn tail_frames(&self) -> usize;
    fn process(&mut self, stereo: &mut [[f32; 2]]);

    /// Number of directional input channels supported by this room (default: 2 for stereo).
    fn channels(&self) -> usize {
        2
    }

    /// True when the room accepts multichannel directional inputs and `HeadPose` directly.
    fn supports_multichannel(&self) -> bool {
        false
    }

    /// Multichannel processing with head pose. Default implementation downmixes the first two
    /// channels to stereo and delegates to `process`.
    fn process_multichannel(
        &mut self,
        inputs: &[&[f32]],
        _pose: &crate::HeadPose,
        out: &mut [[f32; 2]],
    ) {
        let frames = out.len();
        for (i, dst) in out.iter_mut().enumerate().take(frames) {
            dst[0] = inputs.first().and_then(|c| c.get(i)).copied().unwrap_or(0.);
            dst[1] = inputs.get(1).and_then(|c| c.get(i)).copied().unwrap_or(0.);
        }
        self.process(out);
    }
}

const HISTORY: usize = 65536;
const AXES: usize = 3;
// Two wall returns per axis, each split over adjacent samples.
const EARLY: usize = AXES * 2 * 2;
const LATE: usize = 256;
const MAX_LAG: usize = 24;
const FIRST_GAIN: f32 = 0.075;
const SECOND_GAIN: f32 = -0.06;
const LATE_GAIN: f32 = 0.026;

/// Expected stereo return energy for uncorrelated reflections at unity send.
pub(crate) fn reference_power() -> f32 {
    let early = AXES as f32 * (FIRST_GAIN.powi(2) + SECOND_GAIN.powi(2));
    let late = LATE_GAIN.powi(2) * (1. - 1e-6) / (1. - 10f32.powf(-6. / LATE as f32));
    2. * (early + late)
}

fn clean(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1e-24 {
        x
    } else {
        0.
    }
}

struct Bank {
    dims: [f32; 3],
    rt60: f32,
    taps: Vec<(usize, usize, f32)>,
    tail: usize,
}

impl Bank {
    fn new(c: &HybridSpatialConfig) -> Self {
        let mut bank = Self {
            dims: [0.; 3],
            rt60: 0.,
            taps: vec![(0, 0, 0.); EARLY + LATE],
            tail: 0,
        };
        // Gains depend only on the fraction of the decay, so no exponentials
        // are needed when retuning the room on the audio thread.
        for (i, tap) in bank.taps[EARLY..].iter_mut().enumerate() {
            tap.2 = LATE_GAIN * 10f32.powf(-3. * i as f32 / LATE as f32);
        }
        bank.configure(c);
        bank
    }

    fn matches(&self, c: &HybridSpatialConfig) -> bool {
        self.dims == c.room_dims_m && self.rt60 == c.rt60_mid_s
    }

    fn configure(&mut self, c: &HybridSpatialConfig) {
        self.dims = c.room_dims_m;
        self.rt60 = c.rt60_mid_s;
        // Each image path starts at the same head-centre time as the dry
        // sound. Move the diffuse onset later in large rooms instead of
        // shortening the physical wall paths to fit a fixed 50 ms window.
        let mut onset = REFERENCE_DELAY + SAMPLE_RATE_HZ as usize / 20;
        for (i, &dim) in self.dims.iter().enumerate() {
            let flight = f64::from(dim) * f64::from(SAMPLE_RATE_HZ) / 343.;
            let d = REFERENCE_DELAY + flight as usize;
            let fraction = flight.fract() as f32;
            for (j, weight) in [1. - fraction, fraction].into_iter().enumerate() {
                let first = d + j;
                let second = first + 78 + i;
                self.taps[4 * i + j] = (first, first + 13 + i, FIRST_GAIN * weight);
                self.taps[4 * i + j + 2] = (second, first + 55, SECOND_GAIN * weight);
                onset = onset.max(second);
            }
        }
        // Use the same deterministic pattern in every bank.
        let mut rng = 17u32;
        self.tail = 0;
        for (i, tap) in self.taps[EARLY..].iter_mut().enumerate() {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let t = i as f32 / LATE as f32 * self.rt60;
            let d =
                onset + MAX_LAG + 2 + (SAMPLE_RATE_HZ as f32 * t) as usize + (rng % 43) as usize;
            let lag = ((rng >> 8) as usize) % (2 * MAX_LAG + 1);
            let gain = if rng >> 31 == 0 {
                tap.2.abs()
            } else {
                -tap.2.abs()
            };
            *tap = (d, d + lag - MAX_LAG, gain);
            self.tail = self.tail.max(tap.0).max(tap.1);
        }
    }

    fn sample(&self, history: &[f32], pos: usize, valid: usize) -> [f32; 2] {
        let at = |d| history[pos.wrapping_sub(d) & (HISTORY - 1)];
        let mut a = 0.;
        let mut b = 0.;
        if valid >= self.tail {
            for &(l, r, g) in &self.taps {
                a += at(l) * g;
                b += at(r) * g;
            }
        } else {
            // History before the last reset is invalid, even after wrapping.
            for &(l, r, g) in &self.taps {
                if l <= valid {
                    a += at(l) * g;
                }
                if r <= valid {
                    b += at(r) * g;
                }
            }
        }
        [a, b]
    }
}

pub(crate) struct Room {
    history: Vec<f32>,
    pos: usize,
    valid: usize,
    // Current, fading in, and latest pending settings share the input line.
    banks: [Bank; 3],
    fade: usize,
    queued: bool,
    gain: f32,
    target: f32,
    gain_left: usize,
}
impl Room {
    pub fn new(c: &HybridSpatialConfig) -> Self {
        let gain = clean(c.externalization);
        Self {
            history: vec![0.; HISTORY],
            pos: 0,
            valid: 0,
            banks: std::array::from_fn(|_| Bank::new(c)),
            fade: 0,
            queued: false,
            gain,
            target: gain,
            gain_left: 0,
        }
    }
    pub fn configure(&mut self, c: &HybridSpatialConfig) {
        let target = clean(c.externalization);
        // An inactive room has no history to crossfade. Take the latest
        // settings immediately instead of replaying edits on activation.
        if self.valid == 0 {
            if !self.banks[0].matches(c) {
                self.banks[0].configure(c);
            }
            self.gain = target;
            self.target = target;
            return;
        }
        if self.target != target {
            self.target = target;
            self.gain_left = FADE;
        }
        if self.fade == 0 {
            if !self.banks[0].matches(c) {
                self.banks[1].configure(c);
                self.fade = FADE;
            }
        } else {
            // Coalesce rapid edits without interrupting the current blend.
            self.queued = !self.banks[1].matches(c);
            if self.queued && !self.banks[2].matches(c) {
                self.banks[2].configure(c);
            }
        }
    }
    pub fn reset(&mut self) {
        if self.queued {
            self.banks.swap(0, 2);
        } else if self.fade != 0 {
            self.banks.swap(0, 1);
        }
        self.fade = 0;
        self.queued = false;
        self.gain = self.target;
        self.gain_left = 0;
        self.pos = 0;
        self.valid = 0;
    }
    pub fn tail(&self) -> usize {
        if self.target == 0. {
            return self.gain_left;
        }
        let count = 1 + usize::from(self.fade != 0) + usize::from(self.queued);
        self.banks[..count].iter().fold(0, |len, b| len.max(b.tail))
    }
    pub fn add(&mut self, send: &[f32], frames: &mut [[f32; 2]]) {
        for (&x, y) in send.iter().zip(frames) {
            self.history[self.pos] = clean(x);
            if self.gain_left != 0 {
                self.gain += (self.target - self.gain) / self.gain_left as f32;
                self.gain_left -= 1;
            }
            if self.gain > 0. {
                let mut wet = self.banks[0].sample(&self.history, self.pos, self.valid);
                if self.fade != 0 {
                    let next = self.banks[1].sample(&self.history, self.pos, self.valid);
                    // Complementary weights keep unchanged, correlated taps at unity.
                    let t = (FADE + 1 - self.fade) as f32 / FADE as f32;
                    let weight = t * t * (3. - 2. * t);
                    for (a, b) in wet.iter_mut().zip(next) {
                        *a += (b - *a) * weight;
                    }
                }
                for (out, value) in y.iter_mut().zip(wet) {
                    *out += value * self.gain;
                }
            }
            if self.fade != 0 {
                self.fade -= 1;
                if self.fade == 0 {
                    self.banks.swap(0, 1);
                    if self.queued {
                        self.banks.swap(1, 2);
                        self.queued = false;
                        self.fade = FADE;
                    }
                }
            }
            self.pos = (self.pos + 1) & (HISTORY - 1);
            self.valid = (self.valid + 1).min(HISTORY - 1);
        }
    }
}
