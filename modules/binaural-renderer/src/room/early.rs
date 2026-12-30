//! First-order scattering nodes. The image-source construction gives the
//! length of both legs of a specular path, including the wall intersection.
//! Store waves in flight, not source slots: a new generation cannot retarget
//! an old reflection. The listener-side delay is steered at reception.
use super::clean;
use crate::{
    HeadPose, HybridSpatialConfig, MAX_SCENE_OBJECTS, SAMPLE_RATE_HZ, SPATIAL_SCALE,
    direct_path::REFERENCE_DELAY,
};

const WALLS: usize = 6;
const FRAMES_PER_M: f64 = SAMPLE_RATE_HZ as f64 / 343.;
// Mode 2 has a declared physical domain.  For a first-order image the
// largest excess flight in that domain spans two room widths.  The ring includes
// the reference origin, the listener/head-radius margin, interpolation
// warm-up, and the largest supported render block.  Keeping this derivation
// next to the storage prevents a stale cursor constant from silently making
// two generations alias.
pub(super) const MAX_MODE2_DIM_M: f64 = 12.0;
const MAX_FIRST_ORDER_FLIGHT: usize =
    (2.0 * MAX_MODE2_DIM_M * SAMPLE_RATE_HZ as f64 / 343.0).ceil() as usize;
pub(super) const MAX_ROOM_CHUNK: usize = 256;
pub(super) const EARLY_RING_FRAMES: usize = 4096;
const RING: usize = EARLY_RING_FRAMES;
const MASK: usize = EARLY_RING_FRAMES - 1;
// Beds and per-phase wall queues retain the full world ring. The IIR output
// history is read only over the listener warm-up window, so it can use a
// smaller independent ring without aliasing a 12 m first-order flight.
const HISTORY_RING_FRAMES: usize = 512;
const HISTORY_MASK: usize = HISTORY_RING_FRAMES - 1;
const WARM: usize = 128;
const BIN_RING_FRAMES: usize = 4096;
const BIN_RING_MASK: usize = BIN_RING_FRAMES - 1;
const _: () =
    assert!(EARLY_RING_FRAMES > REFERENCE_DELAY + MAX_FIRST_ORDER_FLIGHT + MAX_ROOM_CHUNK + WARM);
const _: () = assert!(HISTORY_RING_FRAMES > WARM + MAX_ROOM_CHUNK);
const _: () =
    assert!(BIN_RING_FRAMES > REFERENCE_DELAY + MAX_FIRST_ORDER_FLIGHT + MAX_ROOM_CHUNK + WARM);
// Split the common delay between the source-to-node and node-to-ear legs.
// Even opposing extremes of the image and wall projections are causal at
// the largest allowed head radius (15.4 frames from centre to one ear).
const LISTEN: f64 = 16.5;
const SEND: f64 = REFERENCE_DELAY as f64 - LISTEN;
pub(super) const WALL_LEVEL: f64 = 0.265;
const BED_BIAS: f64 = 0.8;
const SIDES: [f64; 2] = [1., -1.];
type Point = [f64; 3];
type Key = (u32, u64);
const BUCKET_SLOTS: usize = 2048;
const BUCKET_MASK: usize = BUCKET_SLOTS - 1;
const ARRIVAL_CACHE_CAPACITY: usize = 64;
const NONE_SLOT: u16 = u16::MAX;
const _: () = assert!(ARRIVAL_CACHE_CAPACITY <= MAX_SCENE_OBJECTS);
const _: () = assert!(MAX_SCENE_OBJECTS < u16::MAX as usize);
const _: () = assert!(BUCKET_SLOTS.is_power_of_two() && BUCKET_SLOTS > MAX_SCENE_OBJECTS);

fn axis(wall: usize) -> (usize, f64) {
    (wall / 2, SIDES[wall % 2])
}

fn length([x, y, z]: Point) -> f64 {
    (x * x + y * y + z * z).sqrt()
}

fn dot([x, y, z]: Point, [a, b, c]: Point) -> f64 {
    x * a + y * b + z * c
}

// Right ear axis expressed in the scene's right/up/back coordinates.
pub(super) fn right(pose: &HeadPose) -> Point {
    std::array::from_fn(|i| {
        let mut basis = [0.; 3];
        basis[i] = 1.;
        pose.relative_direction(basis)[0]
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Shape {
    size: Point,
}

impl Shape {
    pub(super) fn new(c: &HybridSpatialConfig) -> Self {
        // Config order is width, depth, height. Windows Y is vertical.
        let [w, d, h] = c.room_dims_m.map(f64::from);
        Self { size: [w, h, d] }
    }

    pub(super) fn from_dims(dims: [f32; 3]) -> Self {
        let [w, d, h] = dims.map(f64::from);
        Self { size: [w, h, d] }
    }

    pub(super) fn size(self) -> Point {
        self.size
    }

    // The room is a realizable listening enclosure; scene coordinates can
    // reach kilometres. Project along the original ray into its interior.
    // Retain the actual position for points inside the listening volume.
    fn interior(self, p: Point) -> Point {
        let mut scale = 1_f64;
        for (&x, width) in p.iter().zip(self.size) {
            let edge = width * 0.5 - 0.2;
            if x.abs() > edge {
                scale = scale.min(edge / x.abs());
            }
        }
        p.map(|x| x * scale)
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct SlicePose {
    right: Point,
    listener: Point,
    shape: Shape,
    radius: f64,
}

impl SlicePose {
    pub(super) fn new(shape: Shape, pose: &HeadPose, radius: f64) -> Self {
        Self {
            right: right(pose),
            listener: shape.interior(pose.translated([0.; 3]).map(|x| -x)),
            shape,
            radius,
        }
    }

    #[inline]
    pub(super) fn right(&self) -> Point {
        self.right
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Ray {
    source: Point,
    listener: Point,
    right: Point,
    radius: f64,
    direct: f64,
    size: Point,
}
impl Ray {
    fn from_slice(slice: SlicePose, source: Point) -> Self {
        Self {
            source,
            listener: slice.listener,
            right: slice.right,
            radius: slice.radius,
            direct: length(std::array::from_fn(|i| source[i] - slice.listener[i])),
            size: slice.shape.size,
        }
    }

    fn all_images(&self) -> [[Arrival; 2]; WALLS] {
        std::array::from_fn(|wall| self.image(wall))
    }

    fn image(&self, wall: usize) -> [Arrival; 2] {
        let (axis, sign) = axis(wall);
        let mut reflected = self.source;
        reflected[axis] = self.size[axis] * sign - reflected[axis];
        let v = std::array::from_fn(|i| reflected[i] - self.listener[i]);
        let distance = length(v);
        // The direct path already contains the programme's propagation.
        // Delay only the excess length. Distance loss uses the *full* path.
        let excess = (distance - self.direct).max(0.);
        // The source is normalized to a one metre reference distance.  This
        // keeps reflection level independent of the arbitrary scene scale
        // while retaining the physically meaningful direct-to-reflected
        // distance ratio.  Clamp only the denominator for near-field safety.
        let direct = if self.direct == 0. {
            1.
        } else {
            self.direct.max(0.05)
        };
        let level = WALL_LEVEL * (direct / distance.max(0.05));
        let lateral = (dot(self.right, v) / distance).clamp(-1., 1.);
        let nominal = self.right[axis] * sign;
        let residual = lateral - nominal;
        SIDES.map(|ear| {
            Arrival::new(
                SEND + FRAMES_PER_M * (excess + ear * self.radius * residual),
                // Factor out the wall's nominal head shadow here. The
                // receiving node applies it using the latest orientation,
                // including after this voice has left the scene.
                level * ((1. - 0.55 * ear * lateral) / (1. - 0.55 * ear * nominal)).sqrt(),
            )
        })
    }
}

// Scene validation bounds the number of live rays. A fixed-capacity
// open-addressed index (`BUCKET_SLOTS > MAX_SCENE_OBJECTS`) over compact
// `entries` keeps route lookup, arrival reuse, and backward-shift retirement
// strictly allocation-free on the audio callback for any u32 slot ID.
#[derive(Clone, Copy)]
struct RayEntry {
    generation: u64,
    source: Point,
    slot_id: u32,
    epoch: u16,
    arrival_idx: u16,
}

struct RayTable {
    buckets: Vec<u16>,
    entries: Vec<RayEntry>,
    prev_arrivals: Vec<[[Arrival; 2]; WALLS]>,
    curr_arrivals: Vec<[[Arrival; 2]; WALLS]>,
    scratch: [[[Arrival; 2]; WALLS]; 2],
    prev_ctx: SlicePose,
    curr_ctx: SlicePose,
    epoch: u16,
}

impl RayTable {
    fn new() -> Self {
        Self {
            buckets: vec![NONE_SLOT; BUCKET_SLOTS],
            entries: Vec::with_capacity(MAX_SCENE_OBJECTS),
            prev_arrivals: Vec::with_capacity(ARRIVAL_CACHE_CAPACITY),
            curr_arrivals: Vec::with_capacity(ARRIVAL_CACHE_CAPACITY),
            scratch: [[[Arrival::default(); 2]; WALLS]; 2],
            prev_ctx: SlicePose::default(),
            curr_ctx: SlicePose::default(),
            epoch: 1,
        }
    }

    #[cfg(test)]
    fn working_set_bytes(&self) -> usize {
        self.buckets.capacity() * std::mem::size_of::<u16>()
            + self.entries.capacity() * std::mem::size_of::<RayEntry>()
            + (self.prev_arrivals.capacity() + self.curr_arrivals.capacity())
                * std::mem::size_of::<[[Arrival; 2]; WALLS]>()
    }

    #[inline]
    fn hash(slot_id: u32) -> usize {
        (slot_id.wrapping_mul(0x9E37_79B1) as usize) & BUCKET_MASK
    }

    #[inline]
    fn find(&self, slot_id: u32) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let mut b = Self::hash(slot_id);
        loop {
            let idx = self.buckets[b];
            if idx == NONE_SLOT {
                return None;
            }
            if self.entries[idx as usize].slot_id == slot_id {
                return Some(idx as usize);
            }
            b = (b + 1) & BUCKET_MASK;
        }
    }

    #[inline]
    fn insert_bucket(&mut self, slot_id: u32, index: u16) {
        let mut b = Self::hash(slot_id);
        while self.buckets[b] != NONE_SLOT {
            b = (b + 1) & BUCKET_MASK;
        }
        self.buckets[b] = index;
    }

    #[inline]
    fn remove_bucket(&mut self, slot_id: u32) {
        let mut b = Self::hash(slot_id);
        loop {
            let idx = self.buckets[b];
            if idx == NONE_SLOT {
                return;
            }
            if self.entries[idx as usize].slot_id == slot_id {
                break;
            }
            b = (b + 1) & BUCKET_MASK;
        }
        let mut hole = b;
        let mut j = (hole + 1) & BUCKET_MASK;
        while self.buckets[j] != NONE_SLOT {
            let home = Self::hash(self.entries[self.buckets[j] as usize].slot_id);
            if (hole.wrapping_sub(home) & BUCKET_MASK) < (j.wrapping_sub(home) & BUCKET_MASK) {
                self.buckets[hole] = self.buckets[j];
                hole = j;
            }
            j = (j + 1) & BUCKET_MASK;
        }
        self.buckets[hole] = NONE_SLOT;
    }

    #[inline]
    fn repoint_bucket(&mut self, slot_id: u32, old_index: u16, new_index: u16) {
        let mut b = Self::hash(slot_id);
        while self.buckets[b] != old_index {
            debug_assert_ne!(self.buckets[b], NONE_SLOT);
            b = (b + 1) & BUCKET_MASK;
        }
        self.buckets[b] = new_index;
    }

    #[inline]
    fn cache_arrivals(&mut self, arrivals: [[Arrival; 2]; WALLS]) -> u16 {
        if self.curr_arrivals.len() < ARRIVAL_CACHE_CAPACITY {
            let idx = self.curr_arrivals.len() as u16;
            self.curr_arrivals.push(arrivals);
            idx
        } else {
            NONE_SLOT
        }
    }

    fn clear(&mut self) {
        if !self.entries.is_empty() {
            self.buckets.fill(NONE_SLOT);
            self.entries.clear();
        }
        self.prev_arrivals.clear();
        self.curr_arrivals.clear();
        self.prev_ctx = SlicePose::default();
        self.curr_ctx = SlicePose::default();
        self.epoch = 1;
    }

    #[cfg(test)]
    fn get(&self, key: Key) -> Option<Ray> {
        let index = self.find(key.0)?;
        let entry = self.entries[index];
        if entry.generation != key.1 {
            return None;
        }
        let context = if entry.epoch == self.epoch {
            self.curr_ctx
        } else {
            self.prev_ctx
        };
        Some(Ray::from_slice(context, entry.source))
    }

    fn exchange(
        &mut self,
        key: Key,
        slice: SlicePose,
        source: Point,
    ) -> (Option<&[[Arrival; 2]; WALLS]>, &[[Arrival; 2]; WALLS]) {
        self.curr_ctx = slice;
        let previous_epoch = self.epoch.wrapping_sub(1);
        if let Some(index) = self.find(key.0) {
            let entry = self.entries[index];
            if entry.generation == key.1 && entry.epoch == previous_epoch {
                if self.prev_ctx == slice && entry.source == source {
                    let arrivals = if entry.arrival_idx != NONE_SLOT {
                        self.prev_arrivals[entry.arrival_idx as usize]
                    } else {
                        Ray::from_slice(slice, source).all_images()
                    };
                    let arrival_idx = self.cache_arrivals(arrivals);
                    let entry = &mut self.entries[index];
                    entry.epoch = self.epoch;
                    entry.arrival_idx = arrival_idx;
                    return if arrival_idx != NONE_SLOT {
                        (None, &self.curr_arrivals[arrival_idx as usize])
                    } else {
                        self.scratch[1] = arrivals;
                        (None, &self.scratch[1])
                    };
                }
                let to = Ray::from_slice(slice, source).all_images();
                let to_idx = self.cache_arrivals(to);
                let old_idx = entry.arrival_idx;
                let old_source = entry.source;
                let entry = &mut self.entries[index];
                entry.source = source;
                entry.epoch = self.epoch;
                entry.arrival_idx = to_idx;
                if old_idx == NONE_SLOT {
                    self.scratch[0] = Ray::from_slice(self.prev_ctx, old_source).all_images();
                }
                if to_idx == NONE_SLOT {
                    self.scratch[1] = to;
                }
                let from_ref = if old_idx != NONE_SLOT {
                    &self.prev_arrivals[old_idx as usize]
                } else {
                    &self.scratch[0]
                };
                let to_ref = if to_idx != NONE_SLOT {
                    &self.curr_arrivals[to_idx as usize]
                } else {
                    &self.scratch[1]
                };
                return (Some(from_ref), to_ref);
            }
            let to = Ray::from_slice(slice, source).all_images();
            let arrival_idx = self.cache_arrivals(to);
            let entry = &mut self.entries[index];
            entry.generation = key.1;
            entry.source = source;
            entry.epoch = self.epoch;
            entry.arrival_idx = arrival_idx;
            return if arrival_idx != NONE_SLOT {
                (None, &self.curr_arrivals[arrival_idx as usize])
            } else {
                self.scratch[1] = to;
                (None, &self.scratch[1])
            };
        }
        let to = Ray::from_slice(slice, source).all_images();
        if self.entries.len() < MAX_SCENE_OBJECTS {
            let arrival_idx = self.cache_arrivals(to);
            let idx = self.entries.len() as u16;
            self.entries.push(RayEntry {
                generation: key.1,
                source,
                slot_id: key.0,
                epoch: self.epoch,
                arrival_idx,
            });
            self.insert_bucket(key.0, idx);
            if arrival_idx != NONE_SLOT {
                return (None, &self.curr_arrivals[arrival_idx as usize]);
            }
        }
        self.scratch[1] = to;
        (None, &self.scratch[1])
    }

    fn finish(&mut self) {
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].epoch != self.epoch {
                let retired_slot = self.entries[i].slot_id;
                self.remove_bucket(retired_slot);
                self.entries.swap_remove(i);
                if i < self.entries.len() {
                    let moved_slot = self.entries[i].slot_id;
                    let old_index = self.entries.len() as u16;
                    self.repoint_bucket(moved_slot, old_index, i as u16);
                }
            } else {
                i += 1;
            }
        }
        std::mem::swap(&mut self.prev_arrivals, &mut self.curr_arrivals);
        self.curr_arrivals.clear();
        self.prev_ctx = self.curr_ctx;
        if self.epoch == u16::MAX {
            for entry in &mut self.entries {
                entry.epoch = 1;
            }
            self.epoch = 2;
        } else {
            self.epoch += 1;
        }
    }
}

/// First order Thiran all-pass (a + z^-1)/(1 + a z^-1). Centre the
/// fractional part on one, keeping |a| <= 1/3 across integer boundaries.
#[derive(Clone, Copy, Default)]
struct Tap {
    lag: usize,
    a: f32,
    gain: f32,
    memory: f32,
}
impl Tap {
    fn new(delay: f64, gain: f64) -> Self {
        let lag = (delay - 0.5) as usize;
        let fraction = delay - lag as f64;
        Self {
            lag,
            a: ((1. - fraction) / (1. + fraction)) as f32,
            gain: gain as f32,
            memory: 0.,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let input = self.gain * x;
        let y = self.a * input + self.memory;
        let memory = input - self.a * y;
        self.memory = if memory.abs().to_bits() < 1e-24_f32.to_bits() {
            0.
        } else {
            memory
        };
        y
    }
}

// A wall receives every source. Group by fractional phase before running
// the allpasses, leaving just two contiguous scaled adds per ray. Adjacent
// phase weights sum to 1 and their first moment is the exact travel time.
// Every third of a sample is a third-order Thiran, including a pure
// 3-frame delay. Wrap from the final phase to the *same* first filter
// one sample later, so there is no phase jump at an integer boundary.
const PHASES: usize = 3;
const BASE: f64 = 2. + 2. / PHASES as f64;

#[derive(Clone, Copy, Default)]
struct Arrival {
    lag: u16,
    index: u16,
    gain: [f32; 2],
}

impl Arrival {
    fn new(delay: f64, level: f64) -> Self {
        // The unit ray and its wall normal form an acute angle. Their
        // lateral projections differ by at most sqrt(2), leaving over nine
        // causal samples at SEND even for a 110 mm head.
        let lag = (delay - BASE) as usize;
        debug_assert!(lag < EARLY_RING_FRAMES);
        let phase = (delay - lag as f64 - BASE) * PHASES as f64;
        let index = (phase as usize).min(PHASES - 1);
        let t = phase - index as f64;
        Self {
            lag: lag as u16,
            index: index as u16,
            gain: [(level * (1. - t)) as f32, (level * t) as f32],
        }
    }
}

struct Line {
    data: Vec<f32>,
}

impl Line {
    fn new(frames: usize) -> Self {
        debug_assert!(frames > 0);
        Self {
            data: vec![0.; frames],
        }
    }

    #[inline(always)]
    fn scatter(&mut self, cursor: usize, pcm: &[f32], gain: f32) {
        let ring = self.data.len();
        debug_assert!(ring.is_power_of_two());
        let start = cursor & (ring - 1);
        let n = pcm.len().min(ring - start);
        for (y, &x) in self.data[start..start + n].iter_mut().zip(&pcm[..n]) {
            *y += x * gain;
        }
        for (y, &x) in self.data[..pcm.len() - n].iter_mut().zip(&pcm[n..]) {
            *y += x * gain;
        }
    }

    #[inline(always)]
    fn blend(&mut self, cursor: usize, a: &[f32], b: &[f32], x: f32, y: f32) {
        let ring = self.data.len();
        debug_assert!(ring.is_power_of_two());
        let start = cursor & (ring - 1);
        if start + a.len() <= ring {
            for ((out, &old), &new) in self.data[start..start + a.len()].iter_mut().zip(a).zip(b) {
                *out += x * old + y * new;
            }
        } else {
            self.scatter(cursor, a, x);
            self.scatter(cursor, b, y);
        }
    }
}

struct Queue {
    line: Line,
    coefficients: [f32; 3],
    memory: [f32; 3],
}

struct Ear {
    bins: [Queue; PHASES],
    history: Line,
}

impl Ear {
    fn new() -> Self {
        let bins = std::array::from_fn(|i| Queue {
            line: Line::new(BIN_RING_FRAMES),
            coefficients: crate::direct_path::thiran(
                (i as f32 + 2. - PHASES as f32) / PHASES as f32,
            ),
            memory: [0.; 3],
        });
        Self {
            bins,
            history: Line::new(HISTORY_RING_FRAMES),
        }
    }

    fn reset(&mut self) {
        self.history.data.fill(0.);
        for bin in &mut self.bins {
            bin.line.data.fill(0.);
            bin.memory = [0.; 3];
        }
    }

    #[inline(always)]
    fn scatter(&mut self, pos: usize, pcm: &[f32], ray: Arrival) {
        let base_lag = usize::from(ray.lag);
        let base_index = usize::from(ray.index);
        for (i, gain) in ray.gain.into_iter().enumerate() {
            let phase = base_index + i;
            self.bins[phase % PHASES].line.scatter(
                pos.wrapping_add(base_lag + phase / PHASES),
                pcm,
                gain,
            );
        }
    }

    #[inline(always)]
    fn blend(&mut self, pos: usize, a: &[f32], b: &[f32], from: Arrival, to: Arrival) {
        if from.index == to.index && from.lag == to.lag {
            let base_lag = usize::from(to.lag);
            let base_index = usize::from(to.index);
            for i in 0..2 {
                let phase = base_index + i;
                self.bins[phase % PHASES].line.blend(
                    pos.wrapping_add(base_lag + phase / PHASES),
                    a,
                    b,
                    from.gain[i],
                    to.gain[i],
                );
            }
        } else {
            self.scatter(pos, a, from);
            self.scatter(pos, b, to);
        }
    }

    fn accumulate(&mut self, start: usize, history_start: usize, n: usize) {
        let output = &mut self.history.data[history_start..history_start + n];
        // The independent recurrences can advance in parallel. Accumulate
        // them in phase order and write the return only once per frame.
        let mut state = self.bins.each_ref().map(|q| q.memory);
        let coeff = self.bins.each_ref().map(|q| q.coefficients);
        let data = self
            .bins
            .each_mut()
            .map(|q| &mut q.line.data[start..start + n]);
        for (i, y) in output.iter_mut().enumerate() {
            let mut sum = 0.;
            for j in 0..PHASES {
                let [a, b, c] = coeff[j];
                let x = data[j][i];
                data[j][i] = 0.;
                let [u, v, w] = state[j];
                let value = u + c * x;
                let t1 = v + b * x - a * value;
                let t2 = w + a * x - b * value;
                let t3 = x - c * value;
                // |pole| < 0.68. The positive bit pattern for 2^-95
                // is a single set bit, so this test is equivalent to
                // bounding all three magnitudes. Flush well before
                // the state reaches denormals on a silent return.
                let bits = (t1.to_bits() | t2.to_bits() | t3.to_bits()) & 0x7fff_ffff;
                state[j] = if bits < 0x1000_0000 {
                    [0.; 3]
                } else {
                    [t1, t2, t3]
                };
                sum += value;
            }
            *y = sum;
        }
        for (bin, memory) in self.bins.iter_mut().zip(state) {
            bin.memory = memory;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Finish {
    pub(super) pressure: f32,
    pub(super) pole: f32,
}

/// Precompute a bounded family of minimum-phase wall absorbers during
/// construction. Live scalar edits only select a stable member of the bank.
/// Keeping the bounded table inline also makes control-side room-plan edits
/// allocation-free.
const MATERIAL_COUNT: usize = 257;
pub(super) struct Materials([Finish; MATERIAL_COUNT]);
impl Materials {
    pub(super) fn new() -> Self {
        Self(std::array::from_fn(|i| {
            // Eyring's mean energy reflection factor for a diffuse decay.
            let exponent = i as f64 / 32.;
            let pressure = (-0.5 * exponent).exp() as f32;
            Finish {
                pressure,
                pole: 0.12 + 0.19 * (1. - pressure),
            }
        }))
    }

    pub(super) fn select(&self, [x, y, z]: Point, rt60: f32, wall: usize) -> Finish {
        let mean = 0.161 * x * y * z / (2. * (x * y + y * z + x * z) * f64::from(rt60));
        // Opposite side walls have the same finish. A more absorbent floor
        // and rear wall keep the vertical and fore-aft pairs distinguishable.
        let factor = [1., 1., 0.85, 1.45, 1.15, 0.85][wall];
        let index = ((mean * factor * 32.).round() as usize).min(256);
        self.0[index]
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        std::mem::size_of_val(&self.0)
    }
}

struct Incident {
    objects: [Ear; 2],
    beds: Line,
}

impl Incident {
    fn new() -> Self {
        Self {
            objects: std::array::from_fn(|_| Ear::new()),
            beds: Line::new(RING),
        }
    }

    fn reset(&mut self) {
        self.beds.data.fill(0.);
        for line in &mut self.objects {
            line.reset();
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Pickup {
    tap: Tap,
    amplitude: f32,
}
impl Pickup {
    fn new(delta: f64, lateral: f64, pole: f32) -> Self {
        // The absorber adds p/(1-p) frames at DC. Take it from the common
        // propagation origin so material choice cannot move the wall.
        let shift = f64::from(pole) / (1. - f64::from(pole));
        Self {
            tap: Tap::new(LISTEN + delta - shift, 1.),
            amplitude: (1. - 0.55 * lateral).sqrt() as f32,
        }
    }
}

struct Node {
    bed: Tap,
    finish: Finish,
    pressure: [f32; 2],
    // A 64-frame ring holds the listener leg plus the history needed to
    // prime a second Thiran interpolator on a turn.
    line: [[f32; 64]; 2],
    current: [Pickup; 2],
    next: [Pickup; 2],
}
impl Node {
    fn new(finish: Finish, width: f64) -> Self {
        Self {
            bed: Tap::new(SEND + width * FRAMES_PER_M, WALL_LEVEL / width),
            finish,
            pressure: [0.; 2],
            line: [[0.; 64]; 2],
            current: [Pickup::default(); 2],
            next: [Pickup::default(); 2],
        }
    }

    fn orient(&mut self, lateral: f64, radius: f64, pos: usize, fresh: bool) {
        self.next = SIDES.map(|ear| {
            Pickup::new(
                ear * lateral * radius * FRAMES_PER_M,
                ear * lateral,
                self.finish.pole,
            )
        });
        if fresh {
            self.current = self.next;
        } else {
            for (line, target) in self.line.iter().zip(&mut self.next) {
                let at = pos.wrapping_sub(target.tap.lag);
                for i in (1..=32).rev() {
                    target.tap.process(line[at.wrapping_sub(i) & 63]);
                }
            }
        }
    }

    #[inline]
    fn sample<const MOVING: bool>(
        &mut self,
        input: &Incident,
        pos: usize,
        mix: f32,
        out: &mut [f32; 2],
    ) {
        let bed = self
            .bed
            .process(input.beds.data[pos.wrapping_sub(self.bed.lag) & MASK]);
        let finish = self.finish;
        for (ear, output) in out.iter_mut().enumerate() {
            let from = &mut self.current[ear];
            let to = &mut self.next[ear];
            let shadow = if MOVING {
                from.amplitude + (to.amplitude - from.amplitude) * mix
            } else {
                from.amplitude
            };
            let x = (input.objects[ear].history.data[pos & HISTORY_MASK] + bed) * shadow;
            let y =
                clean(x * (1. - finish.pole) * finish.pressure + self.pressure[ear] * finish.pole);
            self.pressure[ear] = y;
            let line = &mut self.line[ear];
            line[pos & 63] = y;
            let a = from.tap.process(line[pos.wrapping_sub(from.tap.lag) & 63]);
            if !MOVING || mix == 0. {
                *output += a;
            } else {
                let b = to.tap.process(line[pos.wrapping_sub(to.tap.lag) & 63]);
                *output += a + (b - a) * mix;
            }
        }
    }
}

pub(super) struct Walls {
    nodes: Vec<Node>,
    right: Option<Point>,
    radius: f64,
    moving: bool,
}
impl Walls {
    pub(super) fn apply(&mut self, finishes: [Finish; WALLS]) {
        for (node, finish) in self.nodes.iter_mut().zip(finishes) {
            node.finish = finish;
        }
    }

    pub(super) fn new(shape: Shape, rt60: f32, materials: &Materials) -> Self {
        let nodes = (0..WALLS)
            .map(|i| Node::new(materials.select(shape.size, rt60, i), shape.size[i / 2]))
            .collect();
        Self {
            nodes,
            right: None,
            radius: 0.,
            moving: false,
        }
    }

    #[allow(dead_code)]
    pub(super) fn configure(&mut self, shape: Shape, rt60: f32, materials: &Materials) {
        for (i, node) in self.nodes.iter_mut().enumerate() {
            *node = Node::new(materials.select(shape.size, rt60, i), shape.size[i / 2]);
        }
        self.right = None;
    }

    pub(super) fn configure_precomputed(&mut self, shape: Shape, finishes: [Finish; WALLS]) {
        for (i, node) in self.nodes.iter_mut().enumerate() {
            *node = Node::new(finishes[i], shape.size[i / 2]);
        }
        self.right = None;
    }

    pub(super) fn reset(&mut self) {
        self.right = None;
        for node in &mut self.nodes {
            node.pressure = [0.; 2];
            node.bed.memory = 0.;
            node.line = [[0.; 64]; 2];
        }
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.nodes.capacity() * std::mem::size_of::<Node>()
    }
}

pub(super) struct Early {
    lines: Vec<Incident>,
    dispatch: nsp_vector::Dispatch,
    waves: [Vec<f32>; 2],
    rays: RayTable,
    pos: usize,
    pending: usize,
    pub(super) radius: f64,
}

impl Early {
    pub(super) fn new(radius: f32) -> Self {
        Self {
            lines: (0..WALLS).map(|_| Incident::new()).collect(),
            dispatch: nsp_vector::Dispatch::default(),
            waves: std::array::from_fn(|_| vec![0.; MAX_ROOM_CHUNK]),
            rays: RayTable::new(),
            pos: 0,
            pending: 0,
            radius: f64::from(radius),
        }
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        let incident_heap = self
            .lines
            .iter()
            .map(|incident| {
                incident.beds.data.capacity() * std::mem::size_of::<f32>()
                    + incident
                        .objects
                        .iter()
                        .map(|ear| {
                            ear.history.data.capacity() * std::mem::size_of::<f32>()
                                + ear
                                    .bins
                                    .iter()
                                    .map(|queue| queue.line.data.capacity())
                                    .sum::<usize>()
                                    * std::mem::size_of::<f32>()
                        })
                        .sum::<usize>()
            })
            .sum::<usize>();
        std::mem::size_of::<Self>()
            + self.lines.capacity() * std::mem::size_of::<Incident>()
            + incident_heap
            + self.waves.iter().map(Vec::capacity).sum::<usize>() * std::mem::size_of::<f32>()
            + self.rays.working_set_bytes()
    }

    pub(super) fn reset(&mut self) {
        self.pos = 0;
        self.pending = 0;
        self.rays.clear();
        for line in &mut self.lines {
            line.reset();
        }
    }

    pub(super) fn bed(&mut self, direction: Point, pcm: &[f32], ramp: [f32; 2]) {
        // A directional bed has no range. Feed the six scattering nodes
        // from a centred source with a normalized directional pattern.
        let norm = (1. + BED_BIAS * BED_BIAS / 3.).sqrt();
        for (wall, input) in self.lines.iter_mut().enumerate() {
            let (axis, side) = axis(wall);
            let gain = ((1. + BED_BIAS * side * direction[axis]) / norm) as f32;
            let [first, step] = ramp.map(|x| x * gain / SPATIAL_SCALE);
            for (i, &x) in pcm.iter().enumerate() {
                input.beds.data[self.pos.wrapping_add(i) & MASK] +=
                    x * (first + (i + 1) as u32 as f32 * step);
            }
        }
    }

    pub(super) fn tail(&self) -> usize {
        self.pending
    }

    #[inline(never)]
    pub(super) fn emit(
        &mut self,
        slice: SlicePose,
        key: Key,
        position: Point,
        pcm: &[f32],
        ramp: [f32; 2],
    ) {
        let source = slice.shape.interior(position);
        let (from_ref, to_ref) = self.rays.exchange(key, slice, source);
        let [start, step] = ramp.map(|x| x / SPATIAL_SCALE);
        let inv = 1. / pcm.len() as f32;
        let mut furthest = 0;
        let pos = self.pos;
        let lines = &mut self.lines;
        let [outgoing, incoming] = &mut self.waves;
        self.dispatch.run(
            #[inline(always)]
            || {
                for (chunk_idx, chunk) in pcm.chunks(MAX_ROOM_CHUNK).enumerate() {
                    let base = chunk_idx * MAX_ROOM_CHUNK;
                    let old_wave = &mut outgoing[..chunk.len()];
                    let new_wave = &mut incoming[..chunk.len()];
                    if let Some(from) = from_ref {
                        // Split the pressure before propagation. The source
                        // envelope and the path envelope are independent ramps.
                        for (i, ((a, b), &x)) in old_wave
                            .iter_mut()
                            .zip(&mut *new_wave)
                            .zip(chunk)
                            .enumerate()
                        {
                            let u = (base + i + 1) as u32 as f32;
                            let s = x * (start + step * u);
                            *b = s * (u * inv);
                            *a = s - *b;
                        }
                        for (wall, input) in lines.iter_mut().enumerate() {
                            for ((line, from_tap), to_tap) in
                                input.objects.iter_mut().zip(from[wall]).zip(to_ref[wall])
                            {
                                furthest = furthest
                                    .max(usize::from(from_tap.lag))
                                    .max(usize::from(to_tap.lag));
                                line.blend(
                                    pos.wrapping_add(base),
                                    old_wave,
                                    new_wave,
                                    from_tap,
                                    to_tap,
                                );
                            }
                        }
                    } else {
                        for (i, (out, &x)) in new_wave.iter_mut().zip(chunk).enumerate() {
                            let u = (base + i + 1) as u32 as f32;
                            *out = x * (start + step * u);
                        }
                        for (wall, input) in lines.iter_mut().enumerate() {
                            for (line, tap) in input.objects.iter_mut().zip(to_ref[wall]) {
                                furthest = furthest.max(usize::from(tap.lag));
                                line.scatter(pos.wrapping_add(base), new_wave, tap);
                            }
                        }
                    }
                }
            },
        );
        // A new, smaller room may report a shorter late field than the
        // flight time of this wave. Reserve bounded decay of the shared
        // third-order all-pass (pole <0.68), wall and ear all-pass (<1/3)
        // plus the 32-frame pickup ring lag, even at maximum input.
        self.pending = self.pending.max(furthest + pcm.len() + 640);
    }

    pub(super) fn collect(&mut self, frames: usize) {
        let mut offset = 0;
        while offset < frames {
            let world = self.pos.wrapping_add(offset);
            let bin_start = world & BIN_RING_MASK;
            let history_start = world & HISTORY_MASK;
            let n = (frames - offset)
                .min(BIN_RING_FRAMES - bin_start)
                .min(HISTORY_RING_FRAMES - history_start);
            for input in &mut self.lines {
                for ear in &mut input.objects {
                    if self.pending == 0 {
                        // No object wave nor IIR release remains in flight.
                        // Keep history defined for a room edit in a bed scene.
                        ear.history.data[history_start..history_start + n].fill(0.);
                    } else {
                        ear.accumulate(bin_start, history_start, n);
                    }
                }
            }
            offset += n;
        }
    }

    pub(super) fn begin(&self, walls: &mut Walls, direction: Point) {
        let fresh = walls.right.is_none();
        if walls.moving {
            for node in &mut walls.nodes {
                node.current = node.next;
            }
        }
        let changed = walls.right != Some(direction) || walls.radius != self.radius;
        walls.moving = changed && !fresh;
        if changed {
            for (i, node) in walls.nodes.iter_mut().enumerate() {
                let (axis, side) = axis(i);
                node.orient(direction[axis] * side, self.radius, self.pos, fresh);
            }
            walls.right = Some(direction);
            walls.radius = self.radius;
        }
        if fresh {
            // A new readout shares the actual wave history. Refill its
            // bounded IIR state before giving it any audible weight.
            for i in (1..=WARM).rev() {
                let pos = self.pos.wrapping_sub(i);
                for (node, input) in walls.nodes.iter_mut().zip(&self.lines) {
                    node.sample::<false>(input, pos, 0., &mut [0.; 2]);
                }
            }
        }
    }

    #[inline]
    pub(super) fn read(&self, walls: &mut Walls, progress: f32) -> [f32; 2] {
        let mut out = [0.; 2];
        if walls.moving {
            for (node, input) in walls.nodes.iter_mut().zip(&self.lines) {
                node.sample::<true>(input, self.pos, progress, &mut out);
            }
        } else {
            for (node, input) in walls.nodes.iter_mut().zip(&self.lines) {
                node.sample::<false>(input, self.pos, 0., &mut out);
            }
        }
        out
    }

    #[inline]
    pub(super) fn read_block(
        &mut self,
        walls: &mut Walls,
        n: usize,
        offset: usize,
        step: f32,
    ) -> [&[f32]; 2] {
        let [out_l, out_r] = &mut self.waves;
        out_l[..n].fill(0.);
        out_r[..n].fill(0.);
        let base_pos = self.pos;
        if walls.moving {
            for (node, input) in walls.nodes.iter_mut().zip(&self.lines) {
                for local in 0..n {
                    let progress = ((offset + local + 1) as f32 * step).min(1.);
                    let mut out = [0.; 2];
                    node.sample::<true>(input, base_pos.wrapping_add(local), progress, &mut out);
                    out_l[local] += out[0];
                    out_r[local] += out[1];
                }
            }
        } else {
            for (node, input) in walls.nodes.iter_mut().zip(&self.lines) {
                for local in 0..n {
                    let mut out = [0.; 2];
                    node.sample::<false>(input, base_pos.wrapping_add(local), 0., &mut out);
                    out_l[local] += out[0];
                    out_r[local] += out[1];
                }
            }
        }
        self.pending = self.pending.saturating_sub(n);
        let clear_start = base_pos.wrapping_sub(EARLY_RING_FRAMES / 2) & MASK;
        let first = n.min(RING - clear_start);
        for input in &mut self.lines {
            input.beds.data[clear_start..clear_start + first].fill(0.);
            if first < n {
                input.beds.data[..n - first].fill(0.);
            }
        }
        self.pos = base_pos.wrapping_add(n);
        [&out_l[..n], &out_r[..n]]
    }

    #[inline]
    pub(super) fn advance(&mut self) {
        self.pending = self.pending.saturating_sub(1);
        for input in &mut self.lines {
            // Retain all bed arrivals for the maximum width plus warmup.
            // This used to be a second, hard-coded ring size.  Derive the
            // cleanup cursor from the ring itself so every wrap proof remains
            // valid when the bounded physical domain changes.
            input.beds.data[self.pos.wrapping_sub(EARLY_RING_FRAMES / 2) & MASK] = 0.;
        }
        self.pos = self.pos.wrapping_add(1);
    }

    pub(super) fn finish(&mut self) {
        self.rays.finish();
    }
}

#[cfg(test)]
mod ray_table_tests {
    use super::*;
    use crate::MAX_SCENE_OBJECTS;

    fn slice(seed: usize) -> SlicePose {
        SlicePose {
            right: [0., 0., 1.],
            listener: [0., (seed % 7) as f64 * 0.05, 0.],
            shape: Shape { size: [4., 5., 3.] },
            radius: 0.0875,
        }
    }

    fn source(seed: usize) -> Point {
        [0.1 + (seed % 31) as f64 * 0.04, 0.2, -0.3]
    }

    #[test]
    fn fixed_ray_table_handles_max_scene_keys() {
        let mut table = RayTable::new();
        // Early::emit stores one ray per (slot,generation) key. The six wall
        // images are derived from that ray and never consume table slots.
        let count = MAX_SCENE_OBJECTS;
        let s0 = slice(0);
        for i in 0..count {
            assert!(
                table
                    .exchange((i as u32, i as u64), s0, source(i))
                    .0
                    .is_none()
            );
        }
        assert_eq!(table.entries.len(), count);
        table.finish();
        let s1 = slice(1);
        for i in (1..count).step_by(2) {
            assert!(
                table
                    .exchange((i as u32, i as u64), s1, source(i + count))
                    .0
                    .is_some()
            );
        }
        table.finish();
        assert_eq!(table.entries.len(), count / 2);
        for i in 0..count {
            let found = table.get((i as u32, i as u64));
            if i % 2 == 0 {
                assert!(found.is_none());
            } else {
                assert_eq!(found.unwrap().source, source(i + count));
            }
        }
        table.clear();
        assert_eq!(table.entries.len(), 0);
        assert!(table.buckets.iter().all(|&x| x == NONE_SLOT));
    }

    #[test]
    fn ray_table_handles_generation_bumps_and_sparse_slots() {
        let mut table = RayTable::new();
        let s0 = slice(0);
        let s1 = slice(1);
        let sparse_id = 4096 + 1234;
        assert!(table.exchange((7, 1), s0, source(1)).0.is_none());
        assert!(table.exchange((sparse_id, 10), s0, source(2)).0.is_none());
        assert_eq!(table.curr_arrivals.len(), 2);
        table.finish();

        // Identical pose and source hits the steady cached-arrival path.
        assert!(table.exchange((sparse_id, 10), s0, source(2)).0.is_none());
        // Reused slot_id with bumped generation must not blend from retired source.
        assert!(table.exchange((7, 2), s0, source(3)).0.is_none());
        assert_eq!(table.curr_arrivals.len(), 2);
        table.finish();

        // Turning pose blends from cached previous arrivals for both native and sparse slots.
        assert!(table.exchange((7, 2), s1, source(3)).0.is_some());
        assert!(table.exchange((sparse_id, 10), s1, source(2)).0.is_some());
        assert_eq!(table.curr_arrivals.len(), 2);
        table.finish();
        assert_eq!(table.entries.len(), 2);
        table.clear();
        assert_eq!(table.entries.len(), 0);
        assert!(table.buckets.iter().all(|&x| x == NONE_SLOT));
    }

    #[test]
    fn fixed_ray_table_handles_max_sparse_keys_and_churn() {
        let mut table = RayTable::new();
        let count = MAX_SCENE_OBJECTS;
        let base = 4096_u32 + 10_000;
        let s0 = slice(0);
        let s1 = slice(1);
        let s2 = slice(2);

        for i in 0..count {
            assert!(
                table
                    .exchange((base + i as u32, i as u64), s0, source(i))
                    .0
                    .is_none()
            );
        }
        assert_eq!(table.entries.len(), count);
        table.finish();

        // Retire even keys and keep odd keys, exercising backward-shift deletion.
        for i in (1..count).step_by(2) {
            assert!(
                table
                    .exchange((base + i as u32, i as u64), s1, source(i + count))
                    .0
                    .is_some()
            );
        }
        table.finish();
        assert_eq!(table.entries.len(), count / 2);

        // Re-populate up to full MAX_SCENE_OBJECTS with fresh sparse IDs alongside surviving odd keys.
        for i in (1..count).step_by(2) {
            assert!(
                table
                    .exchange((base + i as u32, i as u64), s2, source(i + count))
                    .0
                    .is_some()
            );
        }
        let fresh_base = base + count as u32 * 2;
        for i in 0..(count - count / 2) {
            assert!(
                table
                    .exchange((fresh_base + i as u32, 1), s2, source(i))
                    .0
                    .is_none()
            );
        }
        table.finish();
        assert_eq!(table.entries.len(), count);
        for i in (1..count).step_by(2) {
            assert_eq!(
                table.get((base + i as u32, i as u64)).unwrap().source,
                source(i + count)
            );
        }
        for i in (0..count).step_by(2) {
            assert!(table.get((base + i as u32, i as u64)).is_none());
        }
        table.clear();
        assert_eq!(table.entries.len(), 0);
        assert!(table.buckets.iter().all(|&x| x == NONE_SLOT));
    }
}
