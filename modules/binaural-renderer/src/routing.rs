//! A voice is keyed by both slot and generation. A scene is first validated
//! in a separate index so a rejected block cannot advance any DSP state.
use crate::{
    BinauralError, HeadPose, HybridSpatialConfig, MAX_BED_CHANNELS, MAX_SCENE_OBJECTS, ObjectSlice,
    SceneFrame,
    direct_path::{HISTORY, LookupKey, Scratch, Voice},
    dvf::{Dvf, TAIL_FRAMES},
    glide,
    hoa_bus::{HoaBus, SourceState},
    hrtf::{Kernel, TAPS},
    spherical,
};
use std::collections::HashMap;

const SLOTS: usize = MAX_SCENE_OBJECTS + MAX_BED_CHANNELS;
const BED: u32 = 1 << 31;
const NATIVE: usize = 4096;
const NONE: usize = usize::MAX;
const DIRECT: usize = 64;
const GLIDE_POOL: usize = 12;
const CHANGE: usize = glide::FADE;
// Keep a selected voice resident for 60 ms. This is the minimum dwell
// required by the Phase 1 handoff contract and pairs with +6 dB hysteresis.
const RESIDENCE: usize = CHANGE;
// Only overlap the outer thirds of successive competitive handoffs.
// A half-fade spacing still pairs the second and fifth 480-frame
// blocks, each of which can require many weak-ear pressure checks.
const COMPETITION_PERIOD: usize = (2 * CHANGE).div_ceil(3);
const DRAIN: usize = HISTORY + TAIL_FRAMES;
// A direct/HOA handoff starts two voices per 480-frame transport packet.
// Keep the accumulator in frame-scaled units so 120-frame tracking slices
// and the 480-frame legacy callback have the same transition envelope.
const DIRECT_BUDGET_STEP: usize = 2;
const DIRECT_BUDGET_PACKET: usize = 480;
const _: () = assert!(DRAIN >= glide::TAPS);
const _: () = assert!(CHANGE <= RESIDENCE && SLOTS < u16::MAX as usize);

pub(crate) fn bed_id(b: crate::BedChannel) -> u32 {
    BED | b as u32
}

// A source at the listener has no geometric direction. Use world front
// before rotating so direct, HOA and correction cues agree. The unit ray
// describes direction only, not the distance used for ranking and DVF.
fn world_ray(position: [f64; 3]) -> ([f64; 3], bool) {
    if position == [0.; 3] {
        ([0., 0., -1.], true)
    } else {
        (position, false)
    }
}

// Accumulate independent objects together, never split a single object's
// reduction across lanes. Even a one-ulp energy change can break a tie.
// PCM length and range were checked before commit. Use the same floor
// as the renderer, then square in f64 so quiet signals cannot underflow.
fn energies<const N: usize>(objects: &[ObjectSlice<'_>; N]) -> [f64; N] {
    let gains = objects.each_ref().map(|o| crate::audible_gain(o.gain));
    let floors = gains.map(crate::pcm_threshold);
    let frames = objects[0].pcm.len();
    let mut sum = [0_f64; N];
    for i in 0..frames {
        for j in 0..N {
            let x = crate::flush_pcm(objects[j].pcm[i], floors[j]);
            sum[j] += f64::from(x).powi(2);
        }
    }
    std::array::from_fn(|j| sum[j] / frames as f64 * f64::from(gains[j]).powi(2))
}

#[derive(Clone, Copy)]
struct Entry {
    id: u32,
    generation: u64,
    state: usize,
    energy: f64,
    residence: usize,
    direct: bool,
}

impl Entry {
    fn new(id: u32, generation: u64) -> Self {
        Self {
            id,
            generation,
            state: NONE,
            energy: 0.,
            residence: 0,
            direct: false,
        }
    }
}

/// Ingress slots and all supported beds use a direct subscript. Preserve the
/// public u31 ID space for offline callers without sizing storage by max(ID).
struct Index {
    native: Vec<u16>,
    sparse: HashMap<u32, u16>,
    entries: Vec<Entry>,
}

impl Index {
    fn new() -> Self {
        Self {
            native: vec![u16::MAX; NATIVE + 32],
            sparse: HashMap::with_capacity(SLOTS),
            entries: Vec::with_capacity(SLOTS),
        }
    }
    fn address(id: u32) -> Option<usize> {
        if id < NATIVE as u32 {
            Some(id as usize)
        } else if id & BED != 0 {
            Some(NATIVE + id.trailing_zeros() as usize)
        } else {
            None
        }
    }
    fn find(&self, id: u32) -> Option<usize> {
        let i = if let Some(n) = Self::address(id) {
            self.native[n]
        } else {
            *self.sparse.get(&id)?
        };
        (i != u16::MAX).then_some(i as usize)
    }

    fn clear(&mut self) {
        for e in &self.entries {
            if let Some(n) = Self::address(e.id) {
                self.native[n] = u16::MAX;
            }
        }
        self.sparse.clear();
        self.entries.clear();
    }

    fn insert(&mut self, id: u32, generation: u64) -> Result<(), BinauralError> {
        if self.entries.len() == SLOTS || self.find(id).is_some() {
            return Err(BinauralError::InvalidScene);
        }
        let i = self.entries.len() as u16;
        if let Some(n) = Self::address(id) {
            self.native[n] = i;
        } else {
            self.sparse.insert(id, i);
        }
        self.entries.push(Entry::new(id, generation));
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Score {
    index: usize,
    slot: u32,
    score: f64,
    held: bool,
}

impl Score {
    fn higher(self, other: Self) -> bool {
        self.held
            .cmp(&other.held)
            .then(self.score.total_cmp(&other.score))
            .then_with(|| other.slot.cmp(&self.slot))
            .is_gt()
    }
}

struct Source {
    hoa: SourceState,
    voice: usize,
    phase: usize,
    on_bus: bool,
}

impl Source {
    fn new() -> Self {
        Self {
            hoa: SourceState::default(),
            voice: NONE,
            phase: 0,
            on_bus: false,
        }
    }
}

#[derive(Default)]
struct Foreground {
    voice: Voice,
    field: Dvf,
    glide: Option<Box<glide::Glide>>,
}

impl Foreground {
    fn reset(&mut self) {
        self.voice.reset();
        self.field = Dvf::default();
        if let Some(g) = &mut self.glide {
            g.reset();
        }
    }

    fn remaining(&self) -> usize {
        (self.voice.remaining + self.field.tail_frames())
            .max(self.glide.as_ref().map_or(0, |g| g.remaining))
    }

    fn retire(
        &mut self,
        scratch: &mut [[f32; 2]],
        pending: &mut [[f32; 2]],
        voice_scratch: &mut Scratch,
    ) -> usize {
        let n = self.remaining().min(pending.len());
        let dst = &mut scratch[..n];
        dst.fill([0.; 2]);
        self.voice.drain_with_scratch(dst, voice_scratch);
        self.field.drain(dst);
        if let Some(g) = &mut self.glide {
            g.drain(dst);
        }
        add_stereo(dst, pending);
        self.reset();
        n
    }
}

fn add_stereo(input: &[[f32; 2]], output: &mut [[f32; 2]]) {
    for (y, x) in output.iter_mut().zip(input) {
        y[0] += x[0];
        y[1] += x[1];
    }
}

pub(crate) struct SpatialInput<'a> {
    pub(crate) id: u32,
    pub(crate) pcm: &'a [f32],
    pub(crate) gain: f32,
    pub(crate) world: [f64; 3],
    pub(crate) pose: &'a HeadPose,
    pub(crate) head: &'a crate::assets::SpatialHead,
    pub(crate) config: &'a HybridSpatialConfig,
}

/// Only foreground objects own a direct FIR. Retired filters are summed
/// once in input order, independent of map iteration or slot reuse.
pub(crate) struct Routes {
    active: Index,
    next: Index,
    sources: Vec<Source>,
    free: Vec<usize>,
    foreground: Vec<Foreground>,
    available: Vec<usize>,
    winners: Vec<Score>,
    incumbents: Vec<Score>,
    previous_k: usize,
    competition_hold: usize,
    // Only one foreground voice is evaluated at a time. Reuse its target
    // on the heap rather than copying stereo FIRs onto the worker stack.
    kernel: Box<Kernel>,
    scratch: Vec<[f32; 2]>,
    pending: Vec<[f32; 2]>,
    pending_len: usize,
    weights: Vec<[f32; 2]>,
    direct_in: Vec<f32>,
    bus_in: Vec<f32>,
    bus_weight: Vec<f32>,
    work: Option<Box<glide::Work>>,
    // One heap-owned direct-path scratch bank is shared by all foreground
    // voices. A voice never retains this reference across a profile swap or
    // glide retirement, keeping simultaneous migrations allocation-free.
    voice_scratch: Box<Scratch>,
    direct_budget: Option<DirectBudgetState>,
}

#[derive(Clone, Copy, Debug)]
struct DirectBudgetState {
    current: usize,
    target: usize,
    // Fixed-point work, measured in `DIRECT_BUDGET_STEP * frames` units.
    // One unit of K is released every 480 such units.
    units: usize,
    // A crossfade can render two route banks in one callback. Consume this
    // latch in the next advance so that callback cannot start another cohort.
    frozen: bool,
}

impl DirectBudgetState {
    // Leading-edge token bucket: once idle, the first seat change starts on
    // sample 0 regardless of callback length (1..4096 frames), while further
    // seats still respect the 2-seats-per-480-frames rate bound.
    const READY: usize = DIRECT_BUDGET_PACKET - 1;

    fn new(requested: usize) -> Self {
        Self {
            current: requested,
            target: requested,
            units: Self::READY,
            frozen: false,
        }
    }

    fn advance(&mut self, requested: usize, frames: usize) -> usize {
        if self.frozen {
            self.frozen = false;
            return self.current;
        }
        self.target = requested;
        if self.current == self.target {
            self.units = self
                .units
                .saturating_add(frames.saturating_mul(DIRECT_BUDGET_STEP))
                .min(Self::READY);
            return self.current;
        }
        self.units = self
            .units
            .saturating_add(frames.saturating_mul(DIRECT_BUDGET_STEP));
        let steps = self.units / DIRECT_BUDGET_PACKET;
        if steps == 0 {
            return self.current;
        }
        self.units %= DIRECT_BUDGET_PACKET;
        let delta = steps.min(self.current.abs_diff(self.target));
        if self.target > self.current {
            self.current += delta;
        } else {
            self.current -= delta;
        }
        self.current
    }

    #[inline]
    fn freeze(&mut self) {
        // A dual-engine transition renders two independent route banks in the
        // same callback. Pin this bank for that callback so a settings edit
        // cannot start a second cohort of A/B migrations while the other bank
        // is still fading. The next ordinary block observes the requested
        // target again and resumes the frame-scaled ramp.
        self.units = self.units.min(Self::READY);
        self.frozen = true;
    }
}

impl Routes {
    pub(crate) fn new(frames: usize, glider: Option<&glide::Model>) -> Self {
        // Explicit K edits can displace several overlapping cohorts without
        // waiting for residence. After ceil(CHANGE / frames) blocks outside
        // the winners a voice is retired, including its pending arrivals.
        // Bound the union of those previous winners and the current block.
        let capacity = MAX_SCENE_OBJECTS.min(DIRECT * (1 + CHANGE.div_ceil(frames)));
        // Multiply the two paths at their inputs. Use complementary
        // amplitudes because these are two renders of the same source.
        let weights = (0..=CHANGE)
            .map(|i| {
                let a = glide::mix(i as f64 / CHANGE as f64);
                [a as f32, (1. - a) as f32]
            })
            .collect();
        Self {
            active: Index::new(),
            next: Index::new(),
            sources: (0..SLOTS).map(|_| Source::new()).collect(),
            free: (0..SLOTS).rev().collect(),
            foreground: (0..capacity)
                .map(|i| Foreground {
                    glide: glider
                        .and_then(|_| (i < GLIDE_POOL).then(|| Box::new(glide::Glide::new()))),
                    ..Foreground::default()
                })
                .collect(),
            work: glider.map(|g| Box::new(glide::Work::new(g))),
            available: (0..capacity).rev().collect(),
            winners: Vec::with_capacity(DIRECT),
            incumbents: Vec::with_capacity(DIRECT),
            previous_k: 0,
            competition_hold: 0,
            kernel: Box::default(),
            scratch: vec![[0.; 2]; frames.max(DRAIN)],
            pending: vec![[0.; 2]; DRAIN],
            pending_len: 0,
            weights,
            direct_in: vec![0.; frames],
            bus_in: vec![0.; frames],
            bus_weight: vec![0.; frames],
            direct_budget: None,
            voice_scratch: Box::default(),
        }
    }

    pub(crate) fn reset(&mut self) {
        // Leave the already-validated next scene intact on a discontinuity.
        for e in &self.active.entries {
            let source = &mut self.sources[e.state];
            if source.voice != NONE {
                self.foreground[source.voice].reset();
                self.available.push(source.voice);
                source.voice = NONE;
            }
            source.hoa.reset();
            source.on_bus = false;
            source.phase = 0;
            self.free.push(e.state);
        }
        self.active.clear();
        self.previous_k = 0;
        self.competition_hold = 0;
        self.direct_budget = None;
        self.pending[..self.pending_len].fill([0.; 2]);
        self.pending_len = 0;
    }

    pub(crate) fn tail_frames(&self) -> usize {
        self.active.entries.iter().fold(self.pending_len, |n, e| {
            let i = self.sources[e.state].voice;
            if i == NONE {
                n
            } else {
                n.max(self.foreground[i].remaining())
            }
        })
    }

    pub(crate) fn direct(&self, id: u32, generation: u64) -> bool {
        self.active.find(id).is_some_and(|i| {
            let entry = &self.active.entries[i];
            entry.generation == generation && entry.direct
        })
    }

    #[cfg(test)]
    pub(crate) fn voice_cache_hits(&self, id: u32) -> Option<u64> {
        let i = self.active.find(id)?;
        let voice = self.sources[self.active.entries[i].state].voice;
        (voice != NONE).then(|| self.foreground[voice].voice.cache_hits())
    }

    pub(crate) fn begin(&mut self) {
        self.next.clear();
    }

    /// Return the effective direct-object budget for this block. The limit is
    /// intentionally owned by the renderer so timed and untimed callers share
    /// the same K-step transition bound. A freshly created route adopts its
    /// requested budget immediately, while later edits move by two seats per
    /// 480 samples with a frame-scaled fixed-point accumulator.
    pub(crate) fn effective_direct_budget(&mut self, requested: usize, frames: usize) -> usize {
        self.direct_budget
            .get_or_insert_with(|| DirectBudgetState::new(requested))
            .advance(requested, frames)
    }

    pub(crate) fn freeze_direct_budget(&mut self) {
        if let Some(budget) = &mut self.direct_budget {
            budget.freeze();
        }
    }

    pub(crate) fn register(&mut self, id: u32, generation: u64) -> Result<(), BinauralError> {
        self.next.insert(id, generation)
    }

    fn retire(&mut self, bus: &mut HoaBus) {
        for old in &self.active.entries {
            if let Some(i) = self.next.find(old.id)
                && self.next.entries[i].generation == old.generation
            {
                self.next.entries[i] = *old;
                continue;
            }
            let state = &mut self.sources[old.state];
            if state.voice != NONE {
                let len = self.foreground[state.voice].retire(
                    &mut self.scratch,
                    &mut self.pending,
                    &mut self.voice_scratch,
                );
                self.pending_len = self.pending_len.max(len);
                self.available.push(state.voice);
                state.voice = NONE;
            }
            if state.on_bus {
                bus.drain(&mut state.hoa);
                state.on_bus = false;
            }
            state.phase = 0;
            self.free.push(old.state);
        }
    }

    fn rank(
        &mut self,
        object: &ObjectSlice<'_>,
        energy: f64,
        keep: f32,
        k: usize,
        pose: &HeadPose,
    ) {
        let Some(i) = self.next.find(object.slot_id) else {
            return;
        };
        let entry = &mut self.next.entries[i];
        let keep = f64::from(keep);
        let previous = if entry.state == NONE {
            energy
        } else {
            entry.energy
        };
        entry.energy = keep * previous + (1. - keep) * energy;
        if entry.energy < f64::from(crate::PCM_FLOOR).powi(2) {
            entry.energy = 0.;
        }
        let (position, coincident) = world_ray(pose.translated(object.raw_xyz_m));
        let [x, y, z] = pose.relative_direction(position);
        let length = (x * x + y * y + z * z).sqrt() as f32;
        let distance = if coincident { 0. } else { length };
        // Frontal transients receive a small preference. A +6 dB power-ratio
        // hysteresis and a 60 ms residence keep a decaying object stable.
        let front = (-z as f32 / length.max(1e-6)).clamp(0., 1.);
        let focus = 1. + 0.125 * front * front;
        let power = entry.energy + (energy - previous).max(0.) * 0.25;
        let score = Score {
            index: i,
            slot: object.slot_id,
            score: power * f64::from(focus) * if entry.direct { 4. } else { 1. }
                / f64::from(distance.clamp(0.2, 10.)),
            held: entry.direct && entry.residence < RESIDENCE,
        };
        if entry.direct {
            let pos = self.incumbents.partition_point(|x| x.higher(score));
            self.incumbents.insert(pos, score);
        }
        let pos = self.winners.partition_point(|x| x.higher(score));
        if pos < k {
            if self.winners.len() == k {
                self.winners.pop();
            }
            self.winners.insert(pos, score);
        }
    }

    // Spread bursts of source competition across the sample clock. Both
    // sides of a replacement need a full direct filter and a correction
    // until the handoff finishes. Fill vacancies and obey an explicit K
    // edit immediately. All deferred candidates keep sounding on the bus
    // and are ranked afresh each period, without a queue of stale IDs.
    fn stagger_competitors(&mut self, k: usize, frames: usize) {
        if k != self.previous_k || self.incumbents.is_empty() || k < 2 {
            self.previous_k = k;
            self.competition_hold = 0;
            return;
        }
        let vacancies = k.saturating_sub(self.incumbents.len());
        // At most one pair per group of 16 seats per 40 ms. A callback
        // shorter than the period cannot spend the next allowance early.
        let swaps = if self.competition_hold == 0 {
            // At most two pairs per group may overlap. Count the outgoing
            // voices that actually have a tail, so early departure returns
            // capacity immediately. Arrivals share the same two budgets.
            let group_count = k.div_ceil(16);
            let occupied = self.foreground.len() - self.available.len();
            let outgoing = occupied.saturating_sub(self.incumbents.len());
            group_count.min((2 * group_count).saturating_sub(outgoing))
        } else {
            0
        };
        let mut kept = 0;
        let mut admitted = 0;
        self.winners.retain(|winner| {
            if self.next.entries[winner.index].direct {
                kept += 1;
                true
            } else if admitted < vacancies + swaps {
                admitted += 1;
                true
            } else {
                false
            }
        });
        if admitted > vacancies {
            self.competition_hold = COMPETITION_PERIOD;
        }
        self.competition_hold = self.competition_hold.saturating_sub(frames);
        // Both lists use the same total order. The direct winners already
        // present are exactly the highest-ranked prefix of incumbents.
        let end = (k - admitted).min(self.incumbents.len());
        self.winners.extend_from_slice(&self.incumbents[kept..end]);
    }

    #[inline(never)] // Keep the audited x64 worker stack boundary visible.
    pub(crate) fn commit(
        &mut self,
        scene: &SceneFrame<'_>,
        k: usize,
        pose: &HeadPose,
        bus: &mut HoaBus,
        output: &mut [[f32; 2]],
    ) -> usize {
        self.retire(bus);
        let n = output.len().min(self.pending_len);
        output[..n].copy_from_slice(&self.pending[..n]);
        self.pending.copy_within(n..self.pending_len, 0);
        self.pending[self.pending_len - n..self.pending_len].fill([0.; 2]);
        self.pending_len -= n;

        self.winners.clear();
        self.incumbents.clear();
        let keep = (-(scene.frames as f32) / RESIDENCE as f32).exp();
        let (groups, rest) = scene.objects.as_chunks::<2>();
        for group in groups {
            for (object, energy) in group.iter().zip(energies(group)) {
                self.rank(object, energy, keep, k, pose);
            }
        }
        for object in rest {
            let [energy] = energies(std::array::from_ref(object));
            self.rank(object, energy, keep, k, pose);
        }
        self.stagger_competitors(k, scene.frames);
        for entry in &mut self.next.entries {
            if entry.state == NONE {
                // Capacity was checked during register(). All previous IDs
                // either retained their own state or returned it above.
                if let Some(i) = self.free.pop() {
                    entry.state = i;
                }
            }
            entry.direct = false;
        }
        let mut count = 0;
        for score in &self.winners {
            let entry = &mut self.next.entries[score.index];
            let source = &mut self.sources[entry.state];
            if source.voice == NONE {
                let Some(i) = self.available.pop() else {
                    // Defensive fallback if the capacity invariant is broken.
                    // Never drop an audible object from the bus.
                    debug_assert!(false, "foreground voice accounting");
                    continue;
                };
                source.voice = i;
                if !source.on_bus {
                    // A newly born source has no other audible path to fade.
                    source.phase = CHANGE;
                }
            }
            entry.direct = true;
            entry.residence = entry.residence.saturating_add(scene.frames);
            count += 1;
        }
        for entry in &mut self.next.entries {
            if !entry.direct {
                entry.residence = 0;
            }
        }
        std::mem::swap(&mut self.active, &mut self.next);
        count
    }

    #[inline(never)] // Do not combine the foreground FIR frame with scene validation.
    pub(crate) fn render(
        &mut self,
        input: SpatialInput<'_>,
        source: Option<[f64; 3]>,
        bus: &mut HoaBus,
        out: &mut [[f32; 2]],
    ) {
        let Some(i) = self.active.find(input.id) else {
            return;
        };
        let e = &self.active.entries[i];
        let s = &mut self.sources[e.state];
        let endpoint = if e.direct { CHANGE } else { 0 };
        let migrating = s.phase != endpoint;
        let n = input.pcm.len();
        // Fade inputs to both linear paths, so delayed arrivals and FIR tails
        // remain attributable to the samples that created them.
        if migrating {
            for (((x, a), b), position) in input
                .pcm
                .iter()
                .zip(&mut self.direct_in)
                .zip(&mut self.bus_in)
                .zip(&mut self.bus_weight)
            {
                s.phase = if e.direct {
                    (s.phase + 1).min(CHANGE)
                } else {
                    s.phase.saturating_sub(1)
                };
                let [wa, wb] = self.weights[s.phase];
                *a = *x * wa;
                *b = *x * wb;
                *position = wb;
            }
        }
        let (world, coincident) = world_ray(input.world);
        // The raw scene angles remain valid without translation or a
        // replacement direction for an object at the listener. Compare
        // bits to preserve the azimuth convention at signed zero.
        let world_angles = source.filter(|_| !coincident);
        let local = input.pose.relative_direction(world);
        let angles = world_angles
            .filter(|_| local.map(f64::to_bits) == world.map(f64::to_bits))
            .unwrap_or_else(|| spherical(local));
        let [az, el, length] = angles.map(|v| v as f32);
        let distance = if coincident { 0. } else { length };
        let side = az.sin() * el.cos();
        let cfg = input.config;
        if !e.direct || migrating {
            let [world_az, world_el, _] = world_angles.unwrap_or_else(|| spherical(world));
            // The single-bus decoder also needs head-relative interpolation
            // weights for its shared mid/side residual modes.
            let cues = input.head.cues(az, el, side);
            let x = if migrating {
                &self.bus_in[..n]
            } else {
                input.pcm
            };
            bus.add(
                &mut s.hoa,
                x,
                input.gain,
                [world_az as f32, world_el as f32],
                side,
                cues,
            );
            s.on_bus = true;
        } else if s.on_bus {
            bus.drain(&mut s.hoa);
            s.on_bus = false;
        }
        if s.voice != NONE {
            let fg = &mut self.foreground[s.voice];
            if e.direct || migrating {
                let key = LookupKey::new(az, el, cfg.head_radius_m, input.head.profile.as_ref());
                let x = if migrating {
                    &self.direct_in[..n]
                } else {
                    input.pcm
                };
                let y = &mut self.scratch[..n];
                y.fill([0.; 2]);
                if !migrating && fg.voice.has_cached_kernel(key) {
                    fg.voice
                        .render_cached_with_scratch(x, input.gain, y, &mut self.voice_scratch);
                } else {
                    let kernel = self.kernel.as_mut();
                    let taps = if let Some(profile) = input.head.profile.as_deref() {
                        profile.kernel_into(az, el, cfg.head_radius_m, kernel);
                        TAPS
                    } else {
                        kernel.set_synthetic(az, el, cfg.head_radius_m);
                        2
                    };
                    fg.voice.render_with_scratch(
                        x,
                        input.gain,
                        kernel,
                        taps,
                        y,
                        &mut self.voice_scratch,
                    );
                    fg.voice.cache_if_unretimed(key);
                }
                fg.field.process(
                    y,
                    side,
                    distance,
                    input.head.dvf_radius_m(cfg.head_radius_m),
                    cfg.near_field_dvf,
                );
                // The correction follows the input weight, independent of the
                // PCM value. Past contributions still drain after either end.
                if let (Some(g), Some(work), Some(model)) =
                    (&mut fg.glide, &mut self.work, &input.head.glider)
                {
                    if migrating {
                        g.render(
                            model,
                            work,
                            &input,
                            glide::Target {
                                kernel: self.kernel.as_ref(),
                                direction: [az, el],
                                distance,
                                reverse: e.direct,
                                weights: &self.bus_weight[..n],
                            },
                            y,
                        );
                    } else {
                        g.drain(y);
                    }
                }
                add_stereo(y, out);
            }
            if !e.direct && s.phase == 0 {
                // The next sample is in the following block. Retire now so
                // this exact state cannot be reused by a new generation.
                let len = fg.retire(
                    &mut self.scratch,
                    &mut self.pending,
                    &mut self.voice_scratch,
                );
                self.pending_len = self.pending_len.max(len);
                self.available.push(s.voice);
                s.voice = NONE;
            }
        }
    }
}

#[cfg(test)]
mod direct_budget_tests {
    use super::{DIRECT_BUDGET_PACKET, DIRECT_BUDGET_STEP, DirectBudgetState};

    #[test]
    fn scales_two_seats_per_480_frames_across_tracking_slices() {
        let mut budget = DirectBudgetState::new(64);
        assert_eq!(budget.advance(0, 120), 63);
        assert_eq!(budget.advance(0, 120), 63);
        assert_eq!(budget.advance(0, 120), 62);
        assert_eq!(budget.advance(0, 120), 62);
        assert_eq!(DIRECT_BUDGET_STEP * DIRECT_BUDGET_PACKET, 960);

        // Split-block parity: a 1-seat edit from steady state starts on
        // sample 0 for any block size while 480 single-sample callbacks still
        // release at most two seats.
        for block in [1, 31, 127, 251, 480, 1003, 4096] {
            let mut split = DirectBudgetState::new(1);
            assert_eq!(split.advance(0, block), 0, "block={block}");
        }
        let mut single = DirectBudgetState::new(64);
        for _ in 0..480 {
            single.advance(0, 1);
        }
        assert_eq!(single.current, 62);
    }

    #[test]
    fn changing_target_restarts_accumulator_and_reset_restarts_immediately() {
        let mut budget = DirectBudgetState::new(16);
        assert_eq!(budget.advance(64, 240), 17);
        assert_eq!(budget.advance(64, 240), 18);
        assert_eq!(budget.advance(0, 240), 17);
        budget = DirectBudgetState::new(32);
        assert_eq!(budget.advance(0, 480), 30);
    }

    #[test]
    fn crossfade_freeze_is_consumed_once_then_ramp_resumes() {
        let mut budget = DirectBudgetState::new(64);
        assert_eq!(budget.advance(0, 480), 62);
        budget.freeze();
        assert_eq!(budget.advance(0, 480), 62);
        assert_eq!(budget.advance(0, 480), 60);
    }
}

#[cfg(test)]
mod scratch_lifetime_tests {
    use super::Routes;

    #[test]
    fn one_heap_scratch_bank_survives_reset_and_replacement() {
        let mut routes = Routes::new(480, None);
        let address = (&*routes.voice_scratch) as *const _ as usize;
        routes.reset();
        assert_eq!((&*routes.voice_scratch) as *const _ as usize, address);
        // A second reset models a profile replacement while a prior voice is
        // still retiring. The bank remains stable and is never duplicated.
        routes.reset();
        assert_eq!((&*routes.voice_scratch) as *const _ as usize, address);
    }
}
