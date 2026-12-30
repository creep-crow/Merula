//! Dynamic Path C room. The room has a source-preserving six-wall early
//! field, followed by a deterministic late FDN. Asset construction stays on
//! the control path. The render path only advances preallocated rings.
use crate::{BedChannel, HeadPose, HybridSpatialConfig, SAMPLE_RATE_HZ, mixer::FADE};

/// Admission ceiling for all three preallocated room banks, including their
/// bounded early ring and late state. Control-thread profile exchanges must
/// reject a topology whose measured working set exceeds this value.
#[cfg(test)]
pub(crate) const ROOM_WORKING_SET_LIMIT_BYTES: usize = 1_258_291;

mod alignment;
mod early;
mod late;
pub use alignment::{
    AlignmentReport, MixingDecision, RoomAlignment, RoomReference, WallAbsorption,
};

pub trait MeasuredRoom: Send {
    fn reset(&mut self);
    fn tail_frames(&self) -> usize;
    fn process(&mut self, stereo: &mut [[f32; 2]]);
}

/// Projected, uncorrelated returns at the reference geometry, both ears.
pub(crate) fn reference_power() -> f32 {
    // The analytic room renders six wall returns plus its diffuse field. Keep
    // the bilateral wall factor here because Mixer calibration is defined in
    // terms of the actual rendered reference response.
    let mut power = late::POWER;
    for distance in [4.2_f32, 5.0, 2.8] {
        power += 4. * (early::WALL_LEVEL as f32 / distance).powi(2);
    }
    power
}

fn clean(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1e-24 {
        x
    } else {
        0.
    }
}

/// A measured correction is bound to the geometry on which it was fit.
/// Only these scalars enter the callback, never the source recording.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Correction {
    topology: u32,
    dims: [f32; 3],
    rt60: f32,
    walls: [early::Finish; 6],
    level: f32,
    power: f32,
    mixing_frame: usize,
}

impl Correction {
    fn matches(&self, c: &HybridSpatialConfig) -> bool {
        self.topology == alignment::ROOM_TOPOLOGY_VERSION
            && self.dims == c.room_dims_m
            && self.rt60 == c.rt60_mid_s
    }
}

struct Bank {
    shape: early::Shape,
    walls: early::Walls,
    late: late::Readout,
    correction: Option<Correction>,
    rt60: f32,
    dims: [f32; 3],
}

/// Control-side room coefficients.  Geometry and decay interpolation are
/// evaluated once, then handed to the render side as fixed-size data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoomPlan {
    dims: [f32; 3],
    rt60: f32,
    shape: early::Shape,
    finishes: [early::Finish; 6],
    late: late::ReadoutPlan,
}

pub const ROOM_PLAN_WORDS: usize = 12;

impl RoomPlan {
    pub fn words(self) -> [u64; ROOM_PLAN_WORDS] {
        let mut bits = [0_u32; ROOM_PLAN_WORDS * 2];
        let mut index = 0;
        for value in self.dims.into_iter().chain([self.rt60]) {
            bits[index] = value.to_bits();
            index += 1;
        }
        for finish in self.finishes {
            bits[index] = finish.pressure.to_bits();
            bits[index + 1] = finish.pole.to_bits();
            index += 2;
        }
        for value in [
            self.late.onset as u32,
            self.late.wall as u32,
            self.late.scatter.to_bits(),
            self.late.duration as u32,
            self.late.lane as u32,
            self.late.gains[0].to_bits(),
            self.late.gains[1].to_bits(),
        ] {
            bits[index] = value;
            index += 1;
        }
        std::array::from_fn(|i| u64::from(bits[2 * i]) | (u64::from(bits[2 * i + 1]) << 32))
    }

    pub fn from_words(words: [u64; ROOM_PLAN_WORDS]) -> Self {
        let bits: [u32; ROOM_PLAN_WORDS * 2] = std::array::from_fn(|i| {
            if i & 1 == 0 {
                words[i / 2] as u32
            } else {
                (words[i / 2] >> 32) as u32
            }
        });
        let mut index = 0;
        let dims = std::array::from_fn(|_| {
            let value = f32::from_bits(bits[index]);
            index += 1;
            value
        });
        let rt60 = f32::from_bits(bits[index]);
        index += 1;
        let finishes = std::array::from_fn(|_| {
            let pressure = f32::from_bits(bits[index]);
            let pole = f32::from_bits(bits[index + 1]);
            index += 2;
            early::Finish { pressure, pole }
        });
        let late = late::ReadoutPlan {
            onset: bits[index] as usize,
            wall: bits[index + 1] as usize,
            scatter: f32::from_bits(bits[index + 2]),
            duration: bits[index + 3] as usize,
            lane: bits[index + 4] as usize,
            gains: [
                f32::from_bits(bits[index + 5]),
                f32::from_bits(bits[index + 6]),
            ],
        };
        Self {
            dims,
            rt60,
            shape: early::Shape::from_dims(dims),
            finishes,
            late,
        }
    }
}

pub fn prepare_room(c: &HybridSpatialConfig) -> RoomPlan {
    let materials = early::Materials::new();
    let shape = early::Shape::new(c);
    let finishes = std::array::from_fn(|wall| materials.select(shape.size(), c.rt60_mid_s, wall));
    let wall_last = last_wall_frame(c);
    let late = late::Readout::new(c.rt60_mid_s, wall_last).plan();
    RoomPlan {
        dims: c.room_dims_m,
        rt60: c.rt60_mid_s,
        shape,
        finishes,
        late,
    }
}

impl Bank {
    #[allow(dead_code)]
    fn new(c: &HybridSpatialConfig, materials: &early::Materials) -> Self {
        let shape = early::Shape::new(c);
        Self {
            shape,
            walls: early::Walls::new(shape, c.rt60_mid_s, materials),
            late: late::Readout::new(c.rt60_mid_s, last_wall_frame(c)),
            correction: None,
            rt60: c.rt60_mid_s,
            dims: c.room_dims_m,
        }
    }

    fn from_plan(plan: RoomPlan, materials: &early::Materials) -> Self {
        Self {
            shape: plan.shape,
            walls: early::Walls::new(plan.shape, plan.rt60, materials),
            late: late::Readout::from_plan(plan.late),
            correction: None,
            rt60: plan.rt60,
            dims: plan.dims,
        }
    }

    fn matches(&self, c: &HybridSpatialConfig, correction: Option<Correction>) -> bool {
        self.rt60 == c.rt60_mid_s && self.dims == c.room_dims_m && self.correction == correction
    }

    #[allow(dead_code)]
    fn configure(
        &mut self,
        c: &HybridSpatialConfig,
        materials: &early::Materials,
        correction: Option<Correction>,
    ) {
        self.shape = early::Shape::new(c);
        self.walls.configure(self.shape, c.rt60_mid_s, materials);
        self.late = late::Readout::new(c.rt60_mid_s, last_wall_frame(c));
        if let Some(fit) = correction {
            self.walls.apply(fit.walls);
            self.late.set_mixing_frame(fit.mixing_frame);
        }
        self.correction = correction;
        self.rt60 = c.rt60_mid_s;
        self.dims = c.room_dims_m;
    }

    fn configure_precomputed(&mut self, plan: RoomPlan, correction: Option<Correction>) {
        self.shape = plan.shape;
        self.walls.configure_precomputed(plan.shape, plan.finishes);
        self.late = late::Readout::from_plan(plan.late);
        if let Some(fit) = correction {
            self.walls.apply(fit.walls);
            self.late.set_mixing_frame(fit.mixing_frame);
        }
        self.correction = correction;
        self.rt60 = plan.rt60;
        self.dims = plan.dims;
    }

    #[inline]
    fn sample(&mut self, early: &early::Early, late: &late::Late, progress: f32) -> [f32; 2] {
        let [a, b] = early.read(&mut self.walls, progress);
        let [l, r] = late.sample(&self.late);
        let level = self.correction.as_ref().map_or(1., |c| c.level);
        [a * level + l, b * level + r]
    }
}

fn last_wall_frame(c: &HybridSpatialConfig) -> usize {
    // Last centred wall arrival plus one millisecond of ear and filter
    // headroom. Scattering beyond first order starts at this distance.
    let max_dim = c.room_dims_m.iter().copied().fold(0., f32::max);
    let flight = (f64::from(max_dim) * SAMPLE_RATE_HZ as f64 / 343.).ceil() as usize;
    crate::direct_path::REFERENCE_DELAY + flight + 48
}

pub(crate) struct Room {
    #[allow(dead_code)]
    materials: early::Materials,
    correction: Option<Correction>,
    banks: [Bank; 3],
    fade: usize,
    queued: bool,
    gain: f32,
    target: f32,
    gain_left: usize,
    active: bool,
    slice_pose: Option<early::SlicePose>,
    early: early::Early,
    late: late::Late,
}

impl Room {
    #[cfg(test)]
    pub(crate) const fn working_set_budget_bytes() -> usize {
        ROOM_WORKING_SET_LIMIT_BYTES
    }

    #[cfg(test)]
    pub(crate) fn working_set_bytes(&self) -> usize {
        let bank_bytes = self
            .banks
            .iter()
            .map(|bank| {
                std::mem::size_of::<Bank>()
                    + bank.walls.working_set_bytes()
                    + bank.late.working_set_bytes()
            })
            .sum::<usize>();
        std::mem::size_of::<Self>()
            + self.materials.working_set_bytes()
            + bank_bytes
            + self.early.working_set_bytes()
            + self.late.working_set_bytes()
    }
}

impl Room {
    #[allow(dead_code)]
    pub fn new(c: &HybridSpatialConfig) -> Self {
        let materials = early::Materials::new();
        let gain = clean(c.externalization);
        Self {
            banks: std::array::from_fn(|_| Bank::new(c, &materials)),
            correction: None,
            materials,
            fade: 0,
            queued: false,
            gain,
            target: gain,
            gain_left: 0,
            active: false,
            slice_pose: None,
            early: early::Early::new(c.head_radius_m),
            late: late::Late::new(),
        }
    }

    pub fn new_precomputed(c: &HybridSpatialConfig, plan: RoomPlan) -> Self {
        let materials = early::Materials::new();
        let gain = clean(c.externalization);
        Self {
            banks: std::array::from_fn(|_| Bank::from_plan(plan, &materials)),
            correction: None,
            materials,
            fade: 0,
            queued: false,
            gain,
            target: gain,
            gain_left: 0,
            active: false,
            slice_pose: None,
            early: early::Early::new(c.head_radius_m),
            late: late::Late::new(),
        }
    }

    pub fn set_radius(&mut self, radius: f32) {
        self.early.radius = f64::from(radius);
        self.slice_pose = None;
    }

    pub(super) fn accepts(&self, c: &HybridSpatialConfig) -> bool {
        self.correction.as_ref().is_none_or(|fit| fit.matches(c))
    }

    pub(super) fn same_alignment(&self, other: &Self) -> bool {
        self.correction == other.correction
    }

    #[allow(dead_code)]
    pub fn configure(&mut self, c: &HybridSpatialConfig) {
        self.configure_precomputed(c, prepare_room(c));
    }

    pub fn configure_precomputed(&mut self, c: &HybridSpatialConfig, plan: RoomPlan) {
        let target = clean(c.externalization);
        self.set_radius(c.head_radius_m);
        if self.target != target {
            self.target = target;
            self.gain_left = FADE;
        }
        if !self.active {
            if !self.banks[0].matches(c, self.correction) {
                self.banks[0].configure_precomputed(plan, self.correction);
            }
            return;
        }
        if self.fade == 0 {
            if !self.banks[0].matches(c, self.correction) {
                self.banks[1].configure_precomputed(plan, self.correction);
                self.fade = FADE;
            }
        } else {
            let was_queued = self.queued;
            self.queued = !self.banks[1].matches(c, self.correction);
            if self.queued && (!was_queued || !self.banks[2].matches(c, self.correction)) {
                self.banks[2].configure_precomputed(plan, self.correction);
            }
        }
    }

    pub fn reset(&mut self) {
        self.slice_pose = None;
        if self.queued {
            self.banks.swap(0, 2);
        } else if self.fade != 0 {
            self.banks.swap(0, 1);
        }
        self.fade = 0;
        self.queued = false;
        self.gain = self.target;
        self.gain_left = 0;
        if self.active {
            for bank in &mut self.banks {
                bank.walls.reset();
            }
            self.early.reset();
            self.late.reset();
            self.active = false;
        }
    }

    #[inline]
    pub(super) fn rendering(&self) -> bool {
        self.target > 0. || self.gain_left != 0
    }

    pub fn reflect(
        &mut self,
        key: (u32, u64),
        position: [f64; 3],
        bed: Option<BedChannel>,
        pcm: &[f32],
        envelope: [f32; 2],
        pose: &HeadPose,
    ) {
        if self.rendering() {
            // Newly emitted waves follow the room being faded in. They do
            // not change the path or the delay of a previously emitted wave.
            let shape = self.banks[usize::from(self.fade != 0)].shape;
            if bed.is_some() {
                self.early.bed(position, pcm, envelope);
            } else {
                let slice = *self
                    .slice_pose
                    .get_or_insert_with(|| early::SlicePose::new(shape, pose, self.early.radius));
                self.early.emit(slice, key, position, pcm, envelope);
            }
        }
    }

    pub fn tail(&self) -> usize {
        if self.target == 0. {
            return self.gain_left;
        }
        self.late_tail().max(self.early.tail())
    }

    fn bank_count(&self) -> usize {
        1 + usize::from(self.fade != 0) + usize::from(self.queued)
    }

    fn late_tail(&self) -> usize {
        self.banks[..self.bank_count()]
            .iter()
            .map(|bank| bank.late.tail())
            .max()
            .unwrap_or(0)
    }

    #[inline(never)]
    pub fn add(&mut self, send: &[[f32; 4]], frames: &mut [[f32; 2]], pose: &HeadPose) {
        if !self.rendering() {
            return;
        }
        self.active = true;
        let direction = self
            .slice_pose
            .take()
            .map_or_else(|| early::right(pose), |slice| slice.right());
        let count = self.bank_count();
        self.late.set_horizon(self.late_tail());
        let step = 1. / frames.len() as f32;
        let mut offset = 0;
        while offset < frames.len() {
            let end = (offset + early::MAX_ROOM_CHUNK).min(frames.len());
            self.early.collect(end - offset);
            if offset == 0 {
                for bank in &mut self.banks[..count] {
                    self.early.begin(&mut bank.walls, direction);
                }
            }
            if self.fade == 0 {
                let bank = &mut self.banks[0];
                let level = bank.correction.as_ref().map_or(1., |c| c.level);
                let [early_l, early_r] =
                    self.early
                        .read_block(&mut bank.walls, end - offset, offset, step);
                for (local, (&x, y)) in send[offset..end]
                    .iter()
                    .zip(&mut frames[offset..end])
                    .enumerate()
                {
                    if self.gain_left != 0 {
                        self.gain += (self.target - self.gain) / self.gain_left as f32;
                        self.gain_left -= 1;
                    }
                    self.late.push(x.map(clean));
                    let [l, r] = self.late.sample(&bank.late);
                    y[0] += (early_l[local] * level + l) * self.gain;
                    y[1] += (early_r[local] * level + r) * self.gain;
                }
            } else {
                for (local, (&x, y)) in send[offset..end]
                    .iter()
                    .zip(&mut frames[offset..end])
                    .enumerate()
                {
                    let i = offset + local;
                    if self.gain_left != 0 {
                        self.gain += (self.target - self.gain) / self.gain_left as f32;
                        self.gain_left -= 1;
                    }
                    self.late.push(x.map(clean));
                    let progress = ((i + 1) as f32 * step).min(1.);
                    let mut wet = self.banks[0].sample(&self.early, &self.late, progress);
                    if self.fade != 0 {
                        let next = self.banks[1].sample(&self.early, &self.late, progress);
                        // Both readouts use the same wave history. Preserve unity
                        // for the correlated component of their room returns.
                        let t = (FADE + 1 - self.fade) as f32 / FADE as f32;
                        let weight = t * t * (3. - 2. * t);
                        for (a, b) in wet.iter_mut().zip(next) {
                            *a += (b - *a) * weight;
                        }
                        if self.queued {
                            self.early.read(&mut self.banks[2].walls, progress);
                        }
                        self.fade -= 1;
                        if self.fade == 0 {
                            self.banks.swap(0, 1);
                            if self.queued {
                                self.banks.swap(1, 2);
                                self.queued = false;
                                self.fade = FADE;
                            }
                            // Expire hidden lanes immediately. A new selection
                            // may arrive right on the next block boundary.
                            self.late.set_horizon(self.late_tail());
                        }
                    }
                    y[0] += wet[0] * self.gain;
                    y[1] += wet[1] * self.gain;
                    self.early.advance();
                }
            }
            offset = end;
        }
        self.early.finish();
        if !self.rendering() {
            self.reset();
        }
    }
}

#[cfg(test)]
mod working_set_tests {
    use super::*;

    #[test]
    fn all_three_preallocated_banks_fit_the_admission_ceiling() {
        let room = Room::new(&crate::BinauralConfig::reference().hybrid);
        assert!(room.working_set_bytes() <= Room::working_set_budget_bytes());
    }
}
