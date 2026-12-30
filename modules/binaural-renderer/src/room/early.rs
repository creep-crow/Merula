//! First-order scattering nodes. The image-source construction gives the
//! length of both legs of a specular path, including the wall intersection.
//! Store waves in flight, not source slots: a new generation cannot retarget
//! an old reflection. The listener-side delay is steered at reception.
use super::clean;
use crate::{
    HeadPose, HybridSpatialConfig, SAMPLE_RATE_HZ, SPATIAL_SCALE, direct_path::REFERENCE_DELAY,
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
const RAY_TABLE_CAPACITY: usize = 2048;
const _: () =
    assert!(RAY_TABLE_CAPACITY.is_power_of_two() && RAY_TABLE_CAPACITY >= crate::MAX_SCENE_OBJECTS);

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
fn right(pose: &HeadPose) -> Point {
    std::array::from_fn(|i| {
        let mut basis = [0.; 3];
        basis[i] = 1.;
        pose.relative_direction(basis)[0]
    })
}

#[derive(Clone, Copy)]
pub(super) struct Shape {
    size: Point,
}

impl Shape {
    pub(super) fn new(c: &HybridSpatialConfig) -> Self {
        // Config order is width, depth, height. Windows Y is vertical.
        let [w, d, h] = c.room_dims_m.map(f64::from);
        Self { size: [w, h, d] }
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
    fn new(shape: Shape, position: Point, pose: &HeadPose, radius: f64) -> Self {
        let source = shape.interior(position);
        let listener = shape.interior(pose.translated([0.; 3]).map(|x| -x));
        Self {
            source,
            listener,
            right: right(pose),
            radius,
            direct: length(std::array::from_fn(|i| source[i] - listener[i])),
            size: shape.size,
        }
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

// Scene validation bounds the number of live rays. A fixed open-addressed
// table keeps route lookup and replacement allocation-free on the callback.
#[derive(Clone, Copy, Default)]
struct RayContext {
    listener: Point,
    right: Point,
    radius: f64,
    size: Point,
}

#[derive(Clone, Copy)]
struct RaySlot {
    key_gen: u64,
    source: Point,
    key_slot: u32,
    epoch: u32,
}

impl RaySlot {
    const EMPTY: Self = Self {
        key_gen: 0,
        source: [0.; 3],
        key_slot: 0,
        epoch: 0,
    };
}

struct RayTable {
    slots: Box<[RaySlot; RAY_TABLE_CAPACITY]>,
    touched: Box<[u16; RAY_TABLE_CAPACITY]>,
    len: usize,
    prev_ctx: RayContext,
    curr_ctx: RayContext,
    epoch: u32,
}

impl RayTable {
    fn new() -> Self {
        Self {
            slots: Box::new([RaySlot::EMPTY; RAY_TABLE_CAPACITY]),
            touched: Box::new([0; RAY_TABLE_CAPACITY]),
            len: 0,
            prev_ctx: RayContext::default(),
            curr_ctx: RayContext::default(),
            epoch: 1,
        }
    }

    #[inline]
    fn hash(key: Key) -> usize {
        let x = key.0.wrapping_mul(0x9e37_79b9) ^ (key.1 as u32).wrapping_mul(0x85eb_ca6b);
        (x ^ (x >> 16)) as usize & (RAY_TABLE_CAPACITY - 1)
    }

    fn clear(&mut self) {
        for &index in &self.touched[..self.len] {
            self.slots[index as usize] = RaySlot::EMPTY;
        }
        self.len = 0;
        self.prev_ctx = RayContext::default();
        self.curr_ctx = RayContext::default();
        self.epoch = 1;
    }

    #[cfg(test)]
    fn get(&self, key: Key) -> Option<Ray> {
        let mut index = Self::hash(key);
        for _ in 0..RAY_TABLE_CAPACITY {
            let slot = self.slots[index];
            if slot.epoch == 0 {
                return None;
            }
            if slot.key_slot == key.0 && slot.key_gen == key.1 {
                let context = if slot.epoch == self.epoch {
                    self.curr_ctx
                } else {
                    self.prev_ctx
                };
                return Some(Ray {
                    source: slot.source,
                    listener: context.listener,
                    right: context.right,
                    radius: context.radius,
                    direct: length(std::array::from_fn(|i| {
                        slot.source[i] - context.listener[i]
                    })),
                    size: context.size,
                });
            }
            index = (index + 1) & (RAY_TABLE_CAPACITY - 1);
        }
        None
    }

    fn exchange(&mut self, key: Key, ray: Ray) -> Option<Ray> {
        self.curr_ctx = RayContext {
            listener: ray.listener,
            right: ray.right,
            radius: ray.radius,
            size: ray.size,
        };
        let mut index = Self::hash(key);
        let previous_epoch = self.epoch.wrapping_sub(1);
        let prev_ctx = self.prev_ctx;
        for _ in 0..RAY_TABLE_CAPACITY {
            let slot = &mut self.slots[index];
            if slot.epoch == 0 {
                if self.len == RAY_TABLE_CAPACITY {
                    return None;
                }
                slot.key_slot = key.0;
                slot.key_gen = key.1;
                slot.source = ray.source;
                slot.epoch = self.epoch;
                self.touched[self.len] = index as u16;
                self.len += 1;
                return None;
            }
            if slot.key_slot == key.0 && slot.key_gen == key.1 {
                let previous = (slot.epoch == previous_epoch).then(|| {
                    let context = prev_ctx;
                    Ray {
                        source: slot.source,
                        listener: context.listener,
                        right: context.right,
                        radius: context.radius,
                        direct: length(std::array::from_fn(|i| {
                            slot.source[i] - context.listener[i]
                        })),
                        size: context.size,
                    }
                });
                slot.source = ray.source;
                slot.epoch = self.epoch;
                return previous;
            }
            index = (index + 1) & (RAY_TABLE_CAPACITY - 1);
        }
        None
    }

    fn delete_at(&mut self, mut hole: usize) {
        let mask = RAY_TABLE_CAPACITY - 1;
        let mut next = (hole + 1) & mask;
        loop {
            let slot = self.slots[next];
            if slot.epoch == 0 {
                self.slots[hole] = RaySlot::EMPTY;
                return;
            }
            let home = Self::hash((slot.key_slot, slot.key_gen));
            let dist_next = next.wrapping_sub(home) & mask;
            let dist_hole = hole.wrapping_sub(home) & mask;
            if dist_hole < dist_next {
                self.slots[hole] = slot;
                hole = next;
            }
            next = (next + 1) & mask;
        }
    }

    fn finish(&mut self) {
        let any_retired = self.touched[..self.len]
            .iter()
            .any(|&index| self.slots[index as usize].epoch != self.epoch);
        if any_retired {
            let mut i = 0;
            while i < RAY_TABLE_CAPACITY {
                let epoch = self.slots[i].epoch;
                if epoch != 0 && epoch != self.epoch {
                    self.delete_at(i);
                } else {
                    i += 1;
                }
            }
            self.len = 0;
            for (i, slot) in self.slots.iter().enumerate() {
                if slot.epoch != 0 {
                    self.touched[self.len] = i as u16;
                    self.len += 1;
                }
            }
        }
        self.prev_ctx = self.curr_ctx;
        if self.epoch == u32::MAX {
            for &index in &self.touched[..self.len] {
                self.slots[index as usize].epoch = 1;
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

#[derive(Clone, Copy)]
struct Arrival {
    lag: usize,
    index: usize,
    gain: [f32; 2],
}

impl Arrival {
    fn new(delay: f64, level: f64) -> Self {
        // The unit ray and its wall normal form an acute angle. Their
        // lateral projections differ by at most sqrt(2), leaving over nine
        // causal samples at SEND even for a 110 mm head.
        let lag = (delay - BASE) as usize;
        let phase = (delay - lag as f64 - BASE) * PHASES as f64;
        let index = (phase as usize).min(PHASES - 1);
        let t = phase - index as f64;
        Self {
            lag,
            index,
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
        for (i, gain) in ray.gain.into_iter().enumerate() {
            let phase = ray.index + i;
            self.bins[phase % PHASES].line.scatter(
                pos.wrapping_add(ray.lag + phase / PHASES),
                pcm,
                gain,
            );
        }
    }

    #[inline(always)]
    fn blend(&mut self, pos: usize, a: &[f32], b: &[f32], from: Arrival, to: Arrival) {
        if from.index == to.index && from.lag == to.lag {
            for i in 0..2 {
                let phase = to.index + i;
                self.bins[phase % PHASES].line.blend(
                    pos.wrapping_add(to.lag + phase / PHASES),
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
pub(super) struct Materials(Vec<Finish>);
impl Materials {
    pub(super) fn new() -> Self {
        Self(
            (0..=256)
                .map(|i| {
                    // Eyring's mean energy reflection factor for a diffuse decay.
                    let exponent = i as f64 / 32.;
                    let pressure = (-0.5 * exponent).exp() as f32;
                    Finish {
                        pressure,
                        pole: 0.12 + 0.19 * (1. - pressure),
                    }
                })
                .collect(),
        )
    }

    fn select(&self, [x, y, z]: Point, rt60: f32, wall: usize) -> Finish {
        let mean = 0.161 * x * y * z / (2. * (x * y + y * z + x * z) * f64::from(rt60));
        // Opposite side walls have the same finish. A more absorbent floor
        // and rear wall keep the vertical and fore-aft pairs distinguishable.
        let factor = [1., 1., 0.85, 1.45, 1.15, 0.85][wall];
        let index = ((mean * factor * 32.).round() as usize).min(256);
        self.0[index]
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        self.0.capacity() * std::mem::size_of::<Finish>()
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
    fn sample(&mut self, input: &Incident, pos: usize, mix: f32, out: &mut [f32; 2]) {
        let bed = self
            .bed
            .process(input.beds.data[pos.wrapping_sub(self.bed.lag) & MASK]);
        let finish = self.finish;
        for (ear, output) in out.iter_mut().enumerate() {
            let from = &mut self.current[ear];
            let to = &mut self.next[ear];
            let shadow = from.amplitude + (to.amplitude - from.amplitude) * mix;
            let x = (input.objects[ear].history.data[pos & HISTORY_MASK] + bed) * shadow;
            let y =
                clean(x * (1. - finish.pole) * finish.pressure + self.pressure[ear] * finish.pole);
            self.pressure[ear] = y;
            let line = &mut self.line[ear];
            line[pos & 63] = y;
            let a = from.tap.process(line[pos.wrapping_sub(from.tap.lag) & 63]);
            if mix == 0. {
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

    pub(super) fn configure(&mut self, shape: Shape, rt60: f32, materials: &Materials) {
        for (i, node) in self.nodes.iter_mut().enumerate() {
            *node = Node::new(materials.select(shape.size, rt60, i), shape.size[i / 2]);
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
            + 2 * std::mem::size_of::<RayContext>()
            + RAY_TABLE_CAPACITY * (std::mem::size_of::<RaySlot>() + std::mem::size_of::<u16>())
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
        shape: Shape,
        key: Key,
        position: Point,
        pcm: &[f32],
        ramp: [f32; 2],
        pose: &HeadPose,
    ) {
        let ray = Ray::new(shape, position, pose, self.radius);
        let previous = self.rays.exchange(key, ray).filter(|old| *old != ray);
        let [start, step] = ramp.map(|x| x / SPATIAL_SCALE);
        let inv = 1. / pcm.len() as f32;
        let mut furthest = 0;
        self.dispatch.run(
            #[inline(always)]
            || {
                let [outgoing, incoming] = &mut self.waves;
                for (chunk_idx, chunk) in pcm.chunks(MAX_ROOM_CHUNK).enumerate() {
                    let base = chunk_idx * MAX_ROOM_CHUNK;
                    let old_wave = &mut outgoing[..chunk.len()];
                    let new_wave = &mut incoming[..chunk.len()];
                    if previous.is_some() {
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
                    } else {
                        for (i, (out, &x)) in new_wave.iter_mut().zip(chunk).enumerate() {
                            let u = (base + i + 1) as u32 as f32;
                            *out = x * (start + step * u);
                        }
                    }
                    for (wall, input) in self.lines.iter_mut().enumerate() {
                        if let Some(old) = previous {
                            for ((line, from), to) in input
                                .objects
                                .iter_mut()
                                .zip(old.image(wall))
                                .zip(ray.image(wall))
                            {
                                furthest = furthest.max(from.lag).max(to.lag);
                                line.blend(
                                    self.pos.wrapping_add(base),
                                    old_wave,
                                    new_wave,
                                    from,
                                    to,
                                );
                            }
                        } else {
                            for (line, tap) in input.objects.iter_mut().zip(ray.image(wall)) {
                                furthest = furthest.max(tap.lag);
                                line.scatter(self.pos.wrapping_add(base), new_wave, tap);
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

    pub(super) fn begin(&self, walls: &mut Walls, pose: &HeadPose) {
        let direction = right(pose);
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
                    node.sample(input, pos, 0., &mut [0.; 2]);
                }
            }
        }
    }

    #[inline(never)]
    pub(super) fn read(&self, walls: &mut Walls, progress: f32) -> [f32; 2] {
        let mut out = [0.; 2];
        let mix = if walls.moving { progress } else { 0. };
        for (node, input) in walls.nodes.iter_mut().zip(&self.lines) {
            node.sample(input, self.pos, mix, &mut out);
        }
        out
    }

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

    fn ray(seed: usize) -> Ray {
        let x = seed as f64;
        Ray {
            source: [x, 0., 0.],
            listener: [0., x, 0.],
            right: [0., 0., 1.],
            radius: 0.0875,
            direct: x,
            size: [4., 5., 3.],
        }
    }

    #[test]
    fn fixed_ray_table_handles_max_scene_keys() {
        let mut table = RayTable::new();
        // Early::emit stores one ray per (slot,generation) key. The six wall
        // images are derived from that ray and never consume table slots.
        let count = MAX_SCENE_OBJECTS;
        for i in 0..count {
            assert!(table.exchange((i as u32, i as u64), ray(i)).is_none());
        }
        assert_eq!(table.len, count);
        table.finish();
        for i in (1..count).step_by(2) {
            assert!(
                table
                    .exchange((i as u32, i as u64), ray(i + count))
                    .is_some()
            );
        }
        table.finish();
        assert_eq!(table.len, count / 2);
        for i in 0..count {
            let found = table.get((i as u32, i as u64));
            if i % 2 == 0 {
                assert!(found.is_none());
            } else {
                assert_eq!(found.unwrap().source[0], (i + count) as f64);
            }
        }
        table.clear();
        assert_eq!(table.len, 0);
    }
}
