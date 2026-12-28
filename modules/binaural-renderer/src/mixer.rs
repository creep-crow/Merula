//! Programme-independent calibration and sample-accurate mode switching.
use crate::direct_path::REFERENCE_DELAY;
use crate::{BinauralConfig, BinauralMode, SAMPLE_RATE_HZ};

pub(crate) const FADE: usize = SAMPLE_RATE_HZ as usize / 50;
// The host can disable gain matching. Reserve room for the +6 dB ceiling
// and the other inputs during a mode transition even in that case.
pub(crate) const ROOM_OUTPUT_LIMIT: f32 = f32::MAX / 8.;

#[derive(Clone, Copy)]
pub(crate) struct Ramp {
    from: f32,
    to: f32,
    progress: usize,
}
impl Ramp {
    pub fn new(to: f32) -> Self {
        Self {
            from: to,
            to,
            progress: FADE,
        }
    }
    pub fn set(&mut self, to: f32) {
        if self.to != to {
            self.from = self.value(0);
            self.to = to;
            self.progress = 0;
        }
    }
    pub fn value(&self, offset: usize) -> f32 {
        let i = self.progress + offset;
        if i >= FADE {
            self.to
        } else {
            self.from + (self.to - self.from) * (i as f32 / FADE as f32)
        }
    }
    pub fn advance(&mut self, frames: usize) {
        self.progress = FADE.min(self.progress + frames);
    }
}

/// Control thread only. Probe all room inputs separately so cross terms cannot
/// cancel. Include the direct sample even for a zero-tail matrix. A quiet profile
/// never receives >6 dB boost.
pub(crate) fn calibrate(
    room: &mut dyn crate::room::MeasuredRoom,
    block: usize,
) -> Option<(f32, usize)> {
    let duration = room.tail_frames().min(192_000) + 1;
    let mut scratch = vec![[0.; 2]; block];
    let mut energy = 0f64;
    let mut absolute = [0_f64; 2];
    let mut earliest_onset: Option<usize> = None;

    if room.supports_multichannel() {
        let channels = room.channels().clamp(1, crate::brir::ROOM_CHANNELS);
        let zeros = vec![0.0_f32; block];
        let mut impulse = vec![0.0_f32; block];
        let pose = crate::HeadPose::default();
        let mut ch_l = vec![0.0_f32; duration];
        let mut ch_r = vec![0.0_f32; duration];
        for ch in 0..channels {
            room.reset();
            ch_l.fill(0.0);
            ch_r.fill(0.0);
            for offset in (0..duration).step_by(block) {
                impulse.fill(0.0);
                if offset == 0 {
                    impulse[0] = 1.0;
                }
                let mut inputs: [&[f32]; crate::brir::ROOM_CHANNELS] =
                    [&[]; crate::brir::ROOM_CHANNELS];
                for (i, slot) in inputs.iter_mut().take(channels).enumerate() {
                    *slot = if i == ch { &impulse } else { &zeros };
                }
                scratch.fill([0.0; 2]);
                room.process_multichannel(&inputs[..channels], &pose, &mut scratch);
                let end = (offset + block).min(duration);
                for (k, pair) in scratch[..end - offset].iter().enumerate() {
                    ch_l[offset + k] = pair[0];
                    ch_r[offset + k] = pair[1];
                    for (x, sum) in pair.iter().zip(&mut absolute) {
                        *sum += f64::from(*x).abs();
                        energy += f64::from(*x).powi(2);
                    }
                }
            }
            for ear_ir in [&ch_l, &ch_r] {
                if let Some(o) = crate::brir::detect_channel_onset(ear_ir) {
                    earliest_onset = Some(earliest_onset.map_or(o, |cur| cur.min(o)));
                }
            }
        }
        room.reset();
        let input_bound = f64::from(crate::MAX_PCM)
            * (crate::MAX_SCENE_OBJECTS as f64 * f64::from(crate::MAX_GAIN)
                + crate::MAX_BED_CHANNELS as f64);
        if !energy.is_finite()
            || energy <= 1e-20
            || absolute
                .iter()
                .any(|x| x * input_bound > f64::from(ROOM_OUTPUT_LIMIT))
        {
            return None;
        }
        let gain = (channels as f64 / energy).sqrt().min(10_f64.powf(6. / 20.)) as f32;
        Some((gain, earliest_onset?))
    } else {
        let mut ch_l = vec![0.0_f32; duration];
        let mut ch_r = vec![0.0_f32; duration];
        for ear in 0..2 {
            room.reset();
            ch_l.fill(0.0);
            ch_r.fill(0.0);
            for offset in (0..duration).step_by(block) {
                scratch.fill([0.; 2]);
                if offset == 0 {
                    scratch[0][ear] = 1.;
                }
                room.process(&mut scratch);
                let end = (offset + block).min(duration);
                for (k, pair) in scratch[..end - offset].iter().enumerate() {
                    ch_l[offset + k] = pair[0];
                    ch_r[offset + k] = pair[1];
                    for (x, sum) in pair.iter().zip(&mut absolute) {
                        *sum += f64::from(*x).abs();
                        energy += f64::from(*x).powi(2);
                    }
                }
            }
            for ear_ir in [&ch_l, &ch_r] {
                if let Some(o) = crate::brir::detect_channel_onset(ear_ir) {
                    earliest_onset = Some(earliest_onset.map_or(o, |cur| cur.min(o)));
                }
            }
        }
        room.reset();
        let input_bound = f64::from(crate::MAX_PCM)
            * (crate::MAX_SCENE_OBJECTS as f64 * f64::from(crate::MAX_GAIN)
                + crate::MAX_BED_CHANNELS as f64);
        if !energy.is_finite()
            || energy <= 1e-20
            || absolute
                .iter()
                .any(|x| x * input_bound > f64::from(ROOM_OUTPUT_LIMIT))
        {
            return None;
        }
        let gain = (2. / energy).sqrt().min(10_f64.powf(6. / 20.)) as f32;
        Some((gain, earliest_onset?))
    }
}

/// Align the two stereo paths to the direct/HOA centre before mixing.
/// The isolated LFE is never sent through this delay or the room matrix.
pub(crate) struct Alignment {
    line: Vec<[f32; 2]>,
    cursor: usize,
    pending: usize,
}
impl Alignment {
    pub fn empty() -> Self {
        Self {
            line: Vec::new(),
            cursor: 0,
            pending: 0,
        }
    }
    pub fn new(onset: usize) -> Self {
        Self {
            line: vec![[0.; 2]; REFERENCE_DELAY.saturating_sub(onset)],
            cursor: 0,
            pending: 0,
        }
    }
    pub fn reset(&mut self) {
        self.line.fill([0.; 2]);
        self.cursor = 0;
        self.pending = 0;
    }
    pub fn tail(&self, upstream: usize) -> usize {
        if upstream > 0 {
            upstream.saturating_add(self.line.len())
        } else {
            self.pending
        }
    }
    pub fn process(&mut self, frames: &mut [[f32; 2]]) {
        if self.line.is_empty() {
            return;
        }
        for x in frames {
            self.pending = if *x == [0.; 2] {
                self.pending.saturating_sub(1)
            } else {
                self.line.len()
            };
            std::mem::swap(&mut self.line[self.cursor], x);
            self.cursor += 1;
            if self.cursor == self.line.len() {
                self.cursor = 0;
            }
        }
    }
}

fn gains(c: &BinauralConfig, measured_gain: f32, spatial: [f32; 2]) -> [f32; 3] {
    if !c.equal_loudness_match {
        return [1.; 3];
    }
    // Dry gains are measured against a fixed pink-power reference using
    // the actual prepared filters. Account separately for the room return.
    let room_power = crate::room::reference_power();
    [
        1.,
        spatial[usize::from(c.hybrid.hoa_order - 3)]
            / (1. + room_power * c.hybrid.externalization.powi(2)).sqrt(),
        measured_gain,
    ]
}
fn bass(c: &BinauralConfig) -> [f32; 3] {
    [
        1.,
        10f32.powf(c.hybrid.lfe_gain_db / 20.),
        10f32.powf(c.brir.lfe_gain_db / 20.),
    ]
}
fn unit(mode: BinauralMode) -> [f32; 3] {
    let mut w = [0.; 3];
    w[mode as usize] = 1.;
    w
}

pub(crate) struct Mixer {
    measured_gain: f32,
    spatial: [f32; 2],
    measured_onset: usize,
    warming: usize,
    mode: BinauralMode,
    current: [f32; 3],
    origin: [f32; 3],
    angle: f32,
    fade: usize,
    trim: [Ramp; 3],
    lfe: [Ramp; 3],
}
impl Mixer {
    pub fn new(
        c: &BinauralConfig,
        measured_gain: f32,
        measured_onset: usize,
        spatial: [f32; 2],
    ) -> Self {
        Self {
            measured_gain,
            spatial,
            measured_onset,
            warming: 0,
            mode: c.mode,
            current: unit(c.mode),
            origin: unit(c.mode),
            angle: 0.,
            fade: 0,
            trim: gains(c, measured_gain, spatial).map(Ramp::new),
            lfe: bass(c).map(Ramp::new),
        }
    }
    pub fn reset(&mut self, c: &BinauralConfig) {
        *self = Self::new(c, self.measured_gain, self.measured_onset, self.spatial);
    }
    pub fn update(&mut self, c: &BinauralConfig) {
        if self.mode != c.mode {
            // A dormant convolver has no history. Keep the old mode audible
            // while filling a long predelay, then start the 20 ms transition.
            self.warming = if c.mode == BinauralMode::MeasuredControlRoomBrir
                && self.current[2] == 0.
                && self.measured_onset > REFERENCE_DELAY
            {
                self.measured_onset
            } else {
                0
            };
            // Retarget from the actual instantaneous vector, even during a
            // previous fade. Slerp preserves unit power for all three weights.
            self.origin = self.current;
            self.mode = c.mode;
            self.angle = self.origin[self.mode as usize].clamp(0., 1.).acos();
            if self.angle < 1e-5 {
                self.fade = 0;
                self.current = unit(c.mode);
            } else {
                self.fade = FADE;
            }
        }
        for (r, g) in self
            .trim
            .iter_mut()
            .zip(gains(c, self.measured_gain, self.spatial))
        {
            r.set(g);
        }
        for (r, g) in self.lfe.iter_mut().zip(bass(c)) {
            r.set(g);
        }
    }
    pub fn set_measured_calibration(
        &mut self,
        measured_gain: f32,
        measured_onset: usize,
        c: &BinauralConfig,
    ) {
        self.measured_gain = measured_gain;
        self.measured_onset = measured_onset;
        self.trim[2].set(gains(c, measured_gain, self.spatial)[2]);
    }
    pub fn set_spatial_gain(&mut self, spatial: [f32; 2], c: &BinauralConfig) {
        self.spatial = spatial;
        self.trim[1].set(gains(c, self.measured_gain, spatial)[1]);
    }
    pub fn active(&self) -> [bool; 3] {
        std::array::from_fn(|i| self.current[i] > 0. || self.mode as usize == i)
    }
    pub fn fading(&self) -> bool {
        self.fade != 0
    }
    pub fn mix(
        &mut self,
        inputs: [&[[f32; 2]]; 3],
        dst: &mut [[f32; 2]],
        lfe: Option<&[f32]>,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let target = self.mode as usize;
        let norm = if self.fade > 0 {
            self.angle.sin().recip()
        } else {
            1.
        };
        for (i, output) in dst.iter_mut().enumerate() {
            if self.warming > 0 {
                self.warming -= 1;
            } else if self.fade > 0 {
                self.fade -= 1;
                if self.fade == 0 {
                    self.current = unit(self.mode);
                } else {
                    let t = (FADE - self.fade) as f32 / FADE as f32;
                    let old = ((1. - t) * self.angle).sin() * norm;
                    self.current = self.origin.map(|v| old * v);
                    self.current[target] += (t * self.angle).sin() * norm;
                }
            }
            // There is only one LFE source. Interpolate its scalar gain
            // with squared weights so equal settings stay bit-exact at unity.
            let mut bass = 1.;
            *output = [0.; 2];
            for (j, w) in self.current.into_iter().enumerate() {
                if w > 0. {
                    let g = w * self.trim[j].value(i + 1);
                    let x = inputs[j][i];
                    output[0] += g * x[0];
                    output[1] += g * x[1];
                    bass += w * w * (self.lfe[j].value(i + 1) - 1.);
                }
            }
            let low = lfe.map_or(0., |x| crate::flush_pcm(x[i], crate::PCM_FLOOR.to_bits())) * bass;
            left[i] = crate::flush_pcm(output[0] + low, crate::PCM_FLOOR.to_bits());
            right[i] = crate::flush_pcm(output[1] + low, crate::PCM_FLOOR.to_bits());
        }
        for r in self.trim.iter_mut().chain(&mut self.lfe) {
            r.advance(dst.len());
        }
    }
}
