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
const CHUNK: usize = 512;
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

    fn accumulate(
        &self,
        history: &[f32; HISTORY],
        pos: usize,
        valid: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let len = out_l.len();
        debug_assert_eq!(out_r.len(), len);
        out_l.fill(0.);
        out_r.fill(0.);
        if valid >= self.tail {
            for &(l, r, g) in &self.taps {
                accumulate_slice(history, out_l, pos, l, g);
                accumulate_slice(history, out_r, pos, r, g);
            }
        } else {
            // History before the last reset is invalid, even after wrapping.
            for &(l, r, g) in &self.taps {
                let start_l = l.saturating_sub(valid);
                if start_l < len {
                    accumulate_slice(
                        history,
                        &mut out_l[start_l..],
                        pos.wrapping_add(start_l),
                        l,
                        g,
                    );
                }
                let start_r = r.saturating_sub(valid);
                if start_r < len {
                    accumulate_slice(
                        history,
                        &mut out_r[start_r..],
                        pos.wrapping_add(start_r),
                        r,
                        g,
                    );
                }
            }
        }
    }
}

#[inline]
fn accumulate_slice(
    history: &[f32; HISTORY],
    dst: &mut [f32],
    pos: usize,
    delay: usize,
    gain: f32,
) {
    let count = dst.len();
    let start = pos.wrapping_sub(delay) & (HISTORY - 1);
    let first = count.min(HISTORY - start);
    for (acc, &s) in dst[..first].iter_mut().zip(&history[start..start + first]) {
        *acc += s * gain;
    }
    if first < count {
        for (acc, &s) in dst[first..].iter_mut().zip(&history[..count - first]) {
            *acc += s * gain;
        }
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
    wet_l: Vec<f32>,
    wet_r: Vec<f32>,
    next_l: Vec<f32>,
    next_r: Vec<f32>,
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
            wet_l: vec![0.; CHUNK],
            wet_r: vec![0.; CHUNK],
            next_l: vec![0.; CHUNK],
            next_r: vec![0.; CHUNK],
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
        let total = send.len().min(frames.len());
        let mut offset = 0;
        while offset < total {
            let mut len = (total - offset).min(CHUNK);
            if self.fade != 0 {
                len = len.min(self.fade);
            }
            let send_chunk = &send[offset..offset + len];
            let first = len.min(HISTORY - self.pos);
            for (dst, &x) in self.history[self.pos..self.pos + first]
                .iter_mut()
                .zip(&send_chunk[..first])
            {
                *dst = clean(x);
            }
            if first < len {
                for (dst, &x) in self.history[..len - first]
                    .iter_mut()
                    .zip(&send_chunk[first..])
                {
                    *dst = clean(x);
                }
            }
            if self.gain_left != 0 || self.gain > 0. {
                let history: &[f32; HISTORY] = self
                    .history
                    .as_slice()
                    .try_into()
                    .expect("room history has fixed length");
                let wet_l = &mut self.wet_l[..len];
                let wet_r = &mut self.wet_r[..len];
                self.banks[0].accumulate(history, self.pos, self.valid, wet_l, wet_r);
                if self.fade != 0 {
                    let next_l = &mut self.next_l[..len];
                    let next_r = &mut self.next_r[..len];
                    self.banks[1].accumulate(history, self.pos, self.valid, next_l, next_r);
                }
                let out_chunk = &mut frames[offset..offset + len];
                if self.gain_left == 0 && self.fade == 0 {
                    let gain = self.gain;
                    for ((y, &wl), &wr) in out_chunk.iter_mut().zip(wet_l.iter()).zip(wet_r.iter())
                    {
                        y[0] += wl * gain;
                        y[1] += wr * gain;
                    }
                } else {
                    let fade_start = self.fade;
                    let next_l = &self.next_l[..len];
                    let next_r = &self.next_r[..len];
                    for i in 0..len {
                        if self.gain_left != 0 {
                            self.gain += (self.target - self.gain) / self.gain_left as f32;
                            self.gain_left -= 1;
                        }
                        if self.gain > 0. {
                            let (mut wl, mut wr) = (wet_l[i], wet_r[i]);
                            if fade_start != 0 {
                                // Complementary weights keep unchanged, correlated taps at unity.
                                let t = (FADE + 1 - (fade_start - i)) as f32 / FADE as f32;
                                let weight = t * t * (3. - 2. * t);
                                wl += (next_l[i] - wl) * weight;
                                wr += (next_r[i] - wr) * weight;
                            }
                            out_chunk[i][0] += wl * self.gain;
                            out_chunk[i][1] += wr * self.gain;
                        }
                    }
                }
            }
            if self.fade != 0 {
                self.fade -= len;
                if self.fade == 0 {
                    self.banks.swap(0, 1);
                    if self.queued {
                        self.banks.swap(1, 2);
                        self.queued = false;
                        self.fade = FADE;
                    }
                }
            }
            self.pos = (self.pos + len) & (HISTORY - 1);
            self.valid = (self.valid + len).min(HISTORY - 1);
            offset += len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BinauralConfig;

    const MINUS_110_DB: f32 = 3.162_277_7e-6;

    struct ReferenceRoom {
        history: Vec<f32>,
        pos: usize,
        valid: usize,
        banks: [Bank; 3],
        fade: usize,
        queued: bool,
        gain: f32,
        target: f32,
        gain_left: usize,
    }

    impl ReferenceRoom {
        fn new(c: &HybridSpatialConfig) -> Self {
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

        fn configure(&mut self, c: &HybridSpatialConfig) {
            let target = clean(c.externalization);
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
                self.queued = !self.banks[1].matches(c);
                if self.queued && !self.banks[2].matches(c) {
                    self.banks[2].configure(c);
                }
            }
        }

        fn reset(&mut self) {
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

        fn sample_bank(bank: &Bank, history: &[f32], pos: usize, valid: usize) -> [f32; 2] {
            let at = |d: usize| history[pos.wrapping_sub(d) & (HISTORY - 1)];
            let mut a = 0.;
            let mut b = 0.;
            if valid >= bank.tail {
                for &(l, r, g) in &bank.taps {
                    a += at(l) * g;
                    b += at(r) * g;
                }
            } else {
                for &(l, r, g) in &bank.taps {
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

        fn add(&mut self, send: &[f32], frames: &mut [[f32; 2]]) {
            for (&x, y) in send.iter().zip(frames) {
                self.history[self.pos] = clean(x);
                if self.gain_left != 0 {
                    self.gain += (self.target - self.gain) / self.gain_left as f32;
                    self.gain_left -= 1;
                }
                if self.gain > 0. {
                    let mut wet =
                        Self::sample_bank(&self.banks[0], &self.history, self.pos, self.valid);
                    if self.fade != 0 {
                        let next =
                            Self::sample_bank(&self.banks[1], &self.history, self.pos, self.valid);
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

    fn signal(seed: &mut u32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| {
                *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if i % 997 == 0 {
                    f32::NAN
                } else if i % 991 == 0 {
                    1e-30
                } else {
                    ((*seed >> 8) as f32 / (1u32 << 24) as f32) * 2. - 1.
                }
            })
            .collect()
    }

    fn assert_close(actual: &[[f32; 2]], expected: &[[f32; 2]], ctx: &str) {
        assert_eq!(actual.len(), expected.len());
        for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
            for ch in 0..2 {
                assert!(
                    a[ch].is_finite() && e[ch].is_finite(),
                    "{ctx} sample {i} ch {ch} non-finite"
                );
                let diff = (a[ch] - e[ch]).abs();
                assert!(
                    diff < MINUS_110_DB,
                    "{ctx} sample {i} ch {ch}: actual={} expected={} diff={diff}",
                    a[ch],
                    e[ch],
                );
            }
        }
    }

    #[test]
    fn tap_outer_matches_reference_across_warmup_wrap_ramps_and_queued_crossfades() {
        let mut seed = 0x1234_5678u32;
        for block_frames in [1, 137, 480, 512, 1025, 4096] {
            let mut cfg = BinauralConfig::default().hybrid;
            let mut fast = Room::new(&cfg);
            let mut slow = ReferenceRoom::new(&cfg);

            // Process enough samples to cross HISTORY = 65536 wrap-around and exercise
            // reset warmup, muted skip, gain ramps, and queued bank crossfades.
            let total_blocks = (HISTORY + 12_000).div_ceil(block_frames);
            for block in 0..total_blocks {
                let processed = block * block_frames;
                if block == 2 {
                    // Start a crossfade + gain ramp during warmup.
                    cfg.room_dims_m = [8.5, 11.2, 4.1];
                    cfg.rt60_mid_s = 0.55;
                    cfg.externalization = 0.9;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                } else if block == 3 {
                    // Queue a second edit while the first fade is still active.
                    cfg.room_dims_m = [18.0, 22.5, 9.0];
                    cfg.rt60_mid_s = 0.78;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                } else if processed > 20_000 && processed <= 20_000 + block_frames {
                    // Ramp down to muted.
                    cfg.externalization = 0.0;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                } else if processed > 26_000 && processed <= 26_000 + block_frames {
                    // Trigger a room edit while muted (gain == 0, gain_left == 0).
                    cfg.room_dims_m = [3.1, 4.0, 2.4];
                    cfg.rt60_mid_s = 0.22;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                } else if processed > 30_000 && processed <= 30_000 + block_frames {
                    // Ramp back up from muted.
                    cfg.externalization = 0.65;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                } else if processed > HISTORY + 2_000 && processed <= HISTORY + 2_000 + block_frames
                {
                    // Reset after wrap-around and immediately edit with max room bounds.
                    fast.reset();
                    slow.reset();
                    cfg.room_dims_m = [30.0, 30.0, 30.0];
                    cfg.rt60_mid_s = 0.8;
                    cfg.externalization = 1.0;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                } else if processed > HISTORY + 4_000 && processed <= HISTORY + 4_000 + block_frames
                {
                    // Mid-block crossfade + queued crossfade after wrap-around.
                    cfg.room_dims_m = [5.0, 6.0, 3.0];
                    cfg.rt60_mid_s = 0.35;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                    cfg.room_dims_m = [12.0, 14.0, 5.5];
                    cfg.rt60_mid_s = 0.65;
                    fast.configure(&cfg);
                    slow.configure(&cfg);
                }

                let send = signal(&mut seed, block_frames);
                let mut out_fast = vec![[0.125, -0.25]; block_frames];
                let mut out_slow = out_fast.clone();
                fast.add(&send, &mut out_fast);
                slow.add(&send, &mut out_slow);
                assert_close(
                    &out_fast,
                    &out_slow,
                    &format!("block_frames={block_frames} block={block}"),
                );
            }
        }
    }

    #[test]
    fn fade_completing_mid_block_with_queued_bank_matches_reference() {
        let mut cfg = BinauralConfig::default().hybrid;
        let mut fast = Room::new(&cfg);
        let mut slow = ReferenceRoom::new(&cfg);
        let mut seed = 42u32;

        // Warm up past tail so all taps are active.
        let warmup = signal(&mut seed, 4096);
        for _ in 0..8 {
            let mut a = vec![[0.; 2]; 4096];
            let mut b = vec![[0.; 2]; 4096];
            fast.add(&warmup, &mut a);
            slow.add(&warmup, &mut b);
            assert_close(&a, &b, "warmup");
        }

        // Start a 960-sample fade and queue another 960-sample fade, then process a
        // single 4096-sample block that spans both fade completions and steady state.
        cfg.room_dims_m = [9.0, 10.0, 4.0];
        cfg.rt60_mid_s = 0.5;
        fast.configure(&cfg);
        slow.configure(&cfg);
        cfg.room_dims_m = [15.0, 16.0, 6.0];
        cfg.rt60_mid_s = 0.7;
        cfg.externalization = 0.3;
        fast.configure(&cfg);
        slow.configure(&cfg);

        let send = signal(&mut seed, 4096);
        let mut out_fast = vec![[0.; 2]; 4096];
        let mut out_slow = vec![[0.; 2]; 4096];
        fast.add(&send, &mut out_fast);
        slow.add(&send, &mut out_slow);
        assert_close(&out_fast, &out_slow, "mid-block queued fade");
    }
}
