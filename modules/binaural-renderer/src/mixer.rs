//! Programme-independent calibration and sample-accurate mode switching.
use crate::direct_path::REFERENCE_DELAY;
use crate::{BinauralConfig, BinauralMode, SAMPLE_RATE_HZ};

pub(crate) const FADE: usize = SAMPLE_RATE_HZ as usize / 50;
// The host can disable gain matching. Reserve room for the +6 dB ceiling
// and the other inputs during a mode transition even in that case.
pub(crate) const ROOM_OUTPUT_LIMIT: f32 = f32::MAX / 8.;
const ROOM_REFERENCE_DIMS: [f32; 3] = [4.2, 5.0, 2.8];
const ROOM_WALL_LEVEL: f32 = 0.265;
const ROOM_LATE_POWER: f32 = 0.049;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RoomPowerSource {
    Reference(f32),
    Aligned(f32),
}

/// Estimate the uncorrelated room return power for the current geometry and
/// front direct-to-reverberant protection. Keeping this calculation beside
/// the mixer ensures scalar edits cannot leave a stale equal-loudness trim.
fn room_power_for(c: &BinauralConfig, source: RoomPowerSource) -> f32 {
    let geometry_power = match source {
        RoomPowerSource::Reference(base_power) => {
            let reference_walls: f32 = ROOM_REFERENCE_DIMS
                .into_iter()
                .map(|distance| 4.0 * (ROOM_WALL_LEVEL / distance).powi(2))
                .sum();
            let walls: f32 = c
                .hybrid
                .room_dims_m
                .into_iter()
                .map(|distance| 4.0 * (ROOM_WALL_LEVEL / distance.max(1.0e-3)).powi(2))
                .sum();
            let base_geometry = (base_power - ROOM_LATE_POWER).max(0.0);
            let geometry_scale = if reference_walls > 0.0 {
                walls / reference_walls
            } else {
                1.0
            };
            ROOM_LATE_POWER + base_geometry * geometry_scale
        }
        RoomPowerSource::Aligned(power) => power,
    };
    // The reference profile is calibrated at the default 3 dB protection.
    // More front protection attenuates frontal wet room excitation while
    // keeping the direct path unchanged, reducing room return power along
    // the same angular-weighted slope used by drr_comp.
    let drr_scale = 10.0_f32.powf(-0.5625 * (c.hybrid.drr_front_protect_db - 3.0) / 10.0);
    geometry_power * drr_scale
}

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
    pub fn is_ramping(&self) -> bool {
        self.progress < FADE
    }
}

/// Control thread only. Probe both inputs separately so cross terms cannot
/// cancel. Bound the probe by the host FIR limit. Include the direct sample
/// even for a zero-tail matrix. A quiet profile never receives >6 dB boost.
pub(crate) fn calibrate(
    room: &mut dyn crate::room::MeasuredRoom,
    block: usize,
) -> Option<(f32, usize, usize)> {
    let duration = room.tail_frames().min(65_535) + 1;
    let mut scratch = vec![[0.; 2]; block];
    let mut energy = 0f64;
    let mut absolute = [0_f64; 2];
    let mut ears = [vec![0.; duration], vec![0.; duration]];
    let mut first = usize::MAX;
    let mut last = 0;
    for input in 0..2 {
        room.reset();
        for offset in (0..duration).step_by(block) {
            scratch.fill([0.; 2]);
            if offset == 0 {
                scratch[0][input] = 1.;
            }
            room.process(&mut scratch);
            for (i, pair) in scratch.iter().take(duration - offset).enumerate() {
                for (ear, &x) in pair.iter().enumerate() {
                    absolute[ear] += f64::from(x).abs();
                    energy += f64::from(x).powi(2);
                    ears[ear][offset + i] = x;
                }
            }
        }
        // This is a rendered impulse. Discard single-precision FFT residue
        // before the onset search so a delayed partition cannot look ready
        // at its first transform boundary. Do not modify the room itself.
        for samples in &mut ears {
            let peak = samples.iter().fold(0_f32, |v, x| v.max(x.abs()));
            let floor = peak * (8. * f32::EPSILON);
            for x in samples {
                if x.abs() < floor {
                    *x = 0.;
                }
            }
        }
        if let Some(onset) = crate::brir_profile::column_arrival(&ears) {
            first = first.min(onset);
            last = last.max(onset);
        }
    }
    room.reset();
    // Worst-case coherent sum at each output, over *both* input columns.
    // A small post-convolution trim cannot repair an overflow inside the FIR.
    let input_bound = f64::from(crate::MAX_PCM)
        * (crate::MAX_SCENE_OBJECTS as f64 * f64::from(crate::MAX_GAIN)
            + crate::MAX_BED_CHANNELS as f64);
    if first == usize::MAX
        || !energy.is_finite()
        || energy <= 1e-20
        || absolute
            .iter()
            .any(|x| x * input_bound > f64::from(ROOM_OUTPUT_LIMIT))
    {
        return None;
    }
    let gain = (2. / energy).sqrt().min(10_f64.powf(6. / 20.)) as f32;
    Some((gain, first, last))
}

/// Align the two stereo paths to the direct/HOA centre before mixing.
/// The isolated LFE is never sent through this delay or the room matrix.
pub(crate) struct Alignment {
    line: Vec<[f32; 2]>,
    cursor: usize,
    pending: usize,
}
impl Alignment {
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

fn gains(c: &BinauralConfig, measured_gain: f32, spatial: [f32; 2], room_power: f32) -> [f32; 3] {
    if !c.equal_loudness_match {
        return [1.; 3];
    }
    // Dry gains are measured against a fixed pink-power reference using
    // the actual prepared filters. Account separately for the room return.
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
    room_power: f32,
    room_power_source: RoomPowerSource,
    measured_warmup: usize,
    warming: usize,
    mode: BinauralMode,
    previous_mode: BinauralMode,
    current: [f32; 3],
    origin: [f32; 3],
    angle: f32,
    fade: usize,
    trim: [Ramp; 3],
    lfe: [Ramp; 3],
    last_mode3_weight: [f32; 2],
}
impl Mixer {
    pub fn new(
        c: &BinauralConfig,
        measured_gain: f32,
        measured_warmup: usize,
        spatial: [f32; 2],
    ) -> Self {
        Self::with_power(
            c,
            measured_gain,
            measured_warmup,
            spatial,
            RoomPowerSource::Reference(crate::room::reference_power()),
        )
    }

    fn with_power(
        c: &BinauralConfig,
        measured_gain: f32,
        measured_warmup: usize,
        spatial: [f32; 2],
        room_power_source: RoomPowerSource,
    ) -> Self {
        let adjusted_power = room_power_for(c, room_power_source);
        Self {
            measured_gain,
            spatial,
            room_power: adjusted_power,
            room_power_source,
            measured_warmup,
            warming: 0,
            mode: c.mode,
            previous_mode: c.mode,
            current: unit(c.mode),
            origin: unit(c.mode),
            angle: 0.,
            fade: 0,
            trim: gains(c, measured_gain, spatial, adjusted_power).map(Ramp::new),
            lfe: bass(c).map(Ramp::new),
            last_mode3_weight: [if c.mode == BinauralMode::MeasuredControlRoomBrir {
                1.
            } else {
                0.
            }; 2],
        }
    }
    pub fn reset(&mut self, c: &BinauralConfig) {
        *self = Self::with_power(
            c,
            self.measured_gain,
            self.measured_warmup,
            self.spatial,
            self.room_power_source,
        );
    }

    /// A selected room fit changes the static reference, not the
    /// instantaneous level of a programme or its tail. Snap `trim[1]` only
    /// when both the wet room and the ramp are idle.
    pub(super) fn set_room_power(
        &mut self,
        c: &BinauralConfig,
        source: RoomPowerSource,
        active: bool,
    ) {
        self.room_power_source = source;
        self.room_power = room_power_for(c, source);
        let hybrid = gains(c, self.measured_gain, self.spatial, self.room_power)[1];
        if active || self.trim[1].is_ramping() {
            self.trim[1].set(hybrid);
        } else {
            self.trim[1] = Ramp::new(hybrid);
        }
    }

    /// Swap only the calibration and ramps owned by the measured room.
    /// Both mode vectors are stationary during a resource-only handoff.
    pub(super) fn swap_measured(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.measured_gain, &mut other.measured_gain);
        std::mem::swap(&mut self.measured_warmup, &mut other.measured_warmup);
        std::mem::swap(&mut self.trim[2], &mut other.trim[2]);
        std::mem::swap(&mut self.lfe[2], &mut other.lfe[2]);
    }

    pub fn update(&mut self, c: &BinauralConfig) {
        let next_power = room_power_for(c, self.room_power_source);
        if (next_power - self.room_power).abs() > f32::EPSILON {
            self.room_power = next_power;
            let hybrid = gains(c, self.measured_gain, self.spatial, next_power)[1];
            self.trim[1].set(hybrid);
        }
        if self.mode != c.mode {
            // A dormant convolver has no history. Keep the old mode audible
            // while filling a long predelay, then start the 20 ms transition.
            self.warming = if c.mode == BinauralMode::MeasuredControlRoomBrir
                && self.current[2] == 0.
                && self.measured_warmup > REFERENCE_DELAY
            {
                self.measured_warmup
            } else {
                0
            };
            // Retarget from the actual instantaneous vector, even during a
            // previous fade. Slerp preserves unit power for all three weights.
            self.origin = self.current;
            self.previous_mode = self.mode;
            self.mode = c.mode;
            self.angle = self.origin[self.mode as usize].clamp(0., 1.).acos();
            if self.angle < 1e-5 {
                self.fade = 0;
                self.current = unit(c.mode);
            } else {
                self.fade = FADE;
            }
        }
        for (r, g) in
            self.trim
                .iter_mut()
                .zip(gains(c, self.measured_gain, self.spatial, self.room_power))
        {
            r.set(g);
        }
        for (r, g) in self.lfe.iter_mut().zip(bass(c)) {
            r.set(g);
        }
    }
    /// The last silent warmup sample can end exactly on a block boundary.
    /// Test the actual weight rather than just the remaining warmup time.
    pub(super) fn unheard_room_origin(&self) -> Option<BinauralMode> {
        (self.mode == BinauralMode::MeasuredControlRoomBrir && self.current[2] == 0.)
            .then_some(self.previous_mode)
    }
    pub fn active(&self) -> [bool; 3] {
        std::array::from_fn(|i| self.current[i] > 0. || self.mode as usize == i)
    }
    pub fn warmup_frames(&self) -> usize {
        if self.active()[2] {
            self.measured_warmup
        } else {
            REFERENCE_DELAY
        }
    }
    pub fn fading(&self) -> bool {
        self.fade != 0
    }

    pub(crate) fn last_mode3_weight(&self) -> [f32; 2] {
        self.last_mode3_weight
    }
    // Keep the complete mixing step visible to the x64 render-stack audit.
    #[inline(never)]
    pub fn mix(
        &mut self,
        inputs: [&[[f32; 2]]; 3],
        dst: &mut [[f32; 2]],
        lfe: Option<&[f32]>,
        bass_out: &mut [f32],
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let start_mode3 = self.current[2];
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
            bass_out[i] = low;
            left[i] = crate::flush_pcm(output[0] + low, crate::PCM_FLOOR.to_bits());
            right[i] = crate::flush_pcm(output[1] + low, crate::PCM_FLOOR.to_bits());
        }
        for r in self.trim.iter_mut().chain(&mut self.lfe) {
            r.advance(dst.len());
        }
        self.last_mode3_weight = [start_mode3, self.current[2]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_power_tracks_geometry_and_drr_protection() {
        let mut c = BinauralConfig::reference();
        let base = RoomPowerSource::Reference(crate::room::reference_power());
        let reference = room_power_for(&c, base);
        assert!((reference - crate::room::reference_power()).abs() < 1e-6);
        c.hybrid.room_dims_m = [2.5, 4.0, 3.0];
        let close_walls = room_power_for(&c, base);
        assert!(close_walls > reference);
        c.hybrid.drr_front_protect_db += 6.0;
        let protected = room_power_for(&c, base);
        assert!(protected < close_walls);
        c.hybrid.drr_front_protect_db = 24.0;
        let max_protected = room_power_for(&c, base);
        assert!(max_protected < protected);
    }

    #[test]
    fn aligned_room_power_skips_geometry_rescaling_across_update_and_reset() {
        let mut small = BinauralConfig::reference();
        small.hybrid.room_dims_m = [2.0, 2.5, 2.2];
        let aligned_power = 0.42;
        let mut mixer = Mixer::new(&small, 1.0, 0, [1.0, 1.0]);
        mixer.set_room_power(&small, RoomPowerSource::Aligned(aligned_power), false);
        assert_eq!(mixer.room_power, aligned_power);

        // Scalar updates while aligned apply only drr_scale, never geometry_scale.
        let mut protected = small.clone();
        protected.hybrid.drr_front_protect_db = 12.0;
        mixer.update(&protected);
        let expected_protected = aligned_power * 10.0_f32.powf(-0.5625 * (12.0 - 3.0) / 10.0);
        assert!((mixer.room_power - expected_protected).abs() < 1e-6);

        // Reset preserves the Aligned variant so geometry is still not double-scaled.
        mixer.reset(&small);
        assert_eq!(
            mixer.room_power_source,
            RoomPowerSource::Aligned(aligned_power)
        );
        assert_eq!(mixer.room_power, aligned_power);

        // Restoring Reference re-enables geometry scaling for non-reference rooms.
        let reference = crate::room::reference_power();
        mixer.set_room_power(&small, RoomPowerSource::Reference(reference), false);
        assert!(mixer.room_power > reference);
    }

    #[test]
    fn update_retargets_room_trim_without_replacing_mixer() {
        let c = BinauralConfig::reference();
        let mut mixer = Mixer::new(&c, 1.0, 0, [1.0, 1.0]);
        let old_power = mixer.room_power;
        let mut next = c.clone();
        next.hybrid.room_dims_m = [2.5, 4.0, 3.0];
        mixer.update(&next);
        assert!(mixer.room_power > old_power);
        assert!(mixer.trim[1].value(0).is_finite());
    }

    #[test]
    fn set_room_power_preserves_active_trim_ramp_and_snaps_when_idle() {
        let mut dry = BinauralConfig::reference();
        dry.hybrid.externalization = 0.0;
        let mut mixer = Mixer::new(&dry, 1.0, 0, [1.0, 1.0]);
        let dry_gain = mixer.trim[1].value(0);
        assert!(!mixer.trim[1].is_ramping());

        // Cold/idle engine snaps immediately when both room and ramp are idle.
        let mut cold_wet = dry.clone();
        cold_wet.hybrid.externalization = 1.0;
        let mut cold_mixer = Mixer::new(&cold_wet, 1.0, 0, [1.0, 1.0]);
        let alt_power = RoomPowerSource::Aligned(crate::room::reference_power() * 2.5);
        cold_mixer.set_room_power(&cold_wet, alt_power, false);
        assert!(!cold_mixer.trim[1].is_ramping());
        let expected_wet_gain = gains(
            &cold_wet,
            1.0,
            [1.0, 1.0],
            room_power_for(&cold_wet, alt_power),
        )[1];
        assert_eq!(cold_mixer.trim[1].value(0), expected_wet_gain);

        // Starting a ramp via update() keeps trim[1] ramping across set_room_power(..., false).
        mixer.update(&cold_wet);
        assert!(mixer.trim[1].is_ramping());
        mixer.set_room_power(&cold_wet, alt_power, false);
        assert!(mixer.trim[1].is_ramping());
        assert_eq!(mixer.trim[1].value(0), dry_gain);
        assert_eq!(mixer.trim[1].value(FADE), expected_wet_gain);
    }
}
