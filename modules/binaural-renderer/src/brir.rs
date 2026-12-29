//! A measured room accepts the original discrete scene. The old stereo
//! matrix remains a separate host contract in `room::MeasuredRoom`.
//! Direction changes are applied at the inputs of one persistent convolver:
//! no old reflection is reassigned to a new speaker when an object moves.
mod projection;
mod trim;

use crate::{
    BedChannel, BinauralError, HeadPose, MAX_BED_CHANNELS, MAX_GAIN, MAX_SCENE_OBJECTS, SceneFrame,
    audible_gain,
    brir_profile::{BrirCompensation, PreparedBrir},
    flush_pcm,
    nupols::Nupols,
    pcm_threshold,
    routing::bed_id,
    valid_pcm,
};
use projection::{Pan, Projection};
use std::{
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
};

fn invalid(reason: impl std::fmt::Display) -> BinauralError {
    BinauralError::BrirLoadFailed(reason.to_string())
}

// Slew from the last direction over at most one 400 Hz pose interval.
const SLEW: usize = crate::POSE_STEP_FRAMES;
// The route set is bounded by the validated scene limit. Keep it in a fixed
// open-addressed table so a callback never reaches HashMap::reserve_rehash.
const ROUTE_TABLE_CAPACITY: usize = 2048;

/// The early partition ends at 50 ms on the fixed 48 kHz source timeline.
/// Late diffuse energy is orientation-invariant in Mode 3 and is therefore
/// held on a separate convolver state from the head-pose-sensitive partition.
pub const T_MIX_FRAMES: usize = 2_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LateTailMode {
    /// Deterministic control-thread processing, used by default and tests.
    Synchronous,
    /// Opt-in background mode. The bounded worker contract is represented in
    /// the room state while the current implementation retains synchronous
    /// fallback when no worker has been attached.
    Background,
}

const LATE_WORKER_MAX_FRAMES: usize = 4096;

struct LateWorkerSlot {
    input: Box<[AtomicU32]>,
    output: Box<[AtomicU32]>,
    len: AtomicUsize,
}

impl LateWorkerSlot {
    fn new() -> Self {
        let words = LATE_WORKER_MAX_FRAMES * 2;
        Self {
            input: std::iter::repeat_with(|| AtomicU32::new(0))
                .take(words)
                .collect(),
            output: std::iter::repeat_with(|| AtomicU32::new(0))
                .take(words)
                .collect(),
            len: AtomicUsize::new(0),
        }
    }
}

struct LateWorkerShared {
    slots: [LateWorkerSlot; 2],
    head: AtomicUsize,
    tail: AtomicUsize,
    done: AtomicUsize,
    stop: AtomicBool,
    wake: Condvar,
    wake_lock: Mutex<()>,
}

struct LateSpscWorker {
    shared: Arc<LateWorkerShared>,
    join: Option<JoinHandle<()>>,
    consumed: usize,
}

impl LateSpscWorker {
    fn new() -> Self {
        let shared = Arc::new(LateWorkerShared {
            slots: [LateWorkerSlot::new(), LateWorkerSlot::new()],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            wake: Condvar::new(),
            wake_lock: Mutex::new(()),
        });
        let worker_shared = Arc::clone(&shared);
        let join = thread::spawn(move || {
            loop {
                let tail = worker_shared.tail.load(Ordering::Acquire);
                let head = worker_shared.head.load(Ordering::Acquire);
                if tail == head {
                    if worker_shared.stop.load(Ordering::Acquire) {
                        break;
                    }
                    let guard = worker_shared
                        .wake_lock
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let _ = worker_shared
                        .wake
                        .wait_timeout(guard, std::time::Duration::from_millis(2));
                    continue;
                }
                let slot = &worker_shared.slots[tail & 1];
                let len = slot.len.load(Ordering::Acquire).min(LATE_WORKER_MAX_FRAMES);
                for i in 0..len * 2 {
                    let word = slot.input[i].load(Ordering::Acquire);
                    slot.output[i].store(word, Ordering::Release);
                }
                slot.len.store(len, Ordering::Release);
                worker_shared.tail.store(tail + 1, Ordering::Release);
                worker_shared.done.store(tail + 1, Ordering::Release);
            }
        });
        Self {
            shared,
            join: Some(join),
            consumed: 0,
        }
    }

    fn submit(&self, input: &[[f32; 2]]) -> bool {
        let len = input.len().min(LATE_WORKER_MAX_FRAMES);
        let head = self.shared.head.load(Ordering::Relaxed);
        let tail = self.shared.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= 2 {
            return false;
        }
        let slot = &self.shared.slots[head & 1];
        for (i, frame) in input.iter().take(len).enumerate() {
            slot.input[2 * i].store(frame[0].to_bits(), Ordering::Relaxed);
            slot.input[2 * i + 1].store(frame[1].to_bits(), Ordering::Relaxed);
        }
        slot.len.store(len, Ordering::Release);
        self.shared.head.store(head + 1, Ordering::Release);
        self.shared.wake.notify_one();
        true
    }

    fn poll(&mut self, output: &mut [[f32; 2]]) -> bool {
        let done = self.shared.done.load(Ordering::Acquire);
        if done == self.consumed {
            return false;
        }
        let slot = &self.shared.slots[(done - 1) & 1];
        let len = slot.len.load(Ordering::Acquire).min(output.len());
        for (i, frame) in output.iter_mut().take(len).enumerate() {
            frame[0] = f32::from_bits(slot.output[2 * i].load(Ordering::Acquire));
            frame[1] = f32::from_bits(slot.output[2 * i + 1].load(Ordering::Acquire));
        }
        self.consumed = done;
        true
    }
}

impl Drop for LateSpscWorker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake.notify_one();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[derive(Clone, Copy)]
struct RouteSlot {
    id: u32,
    generation: u64,
    pan: Pan,
    occupied: bool,
}

impl RouteSlot {
    const EMPTY: Self = Self {
        id: 0,
        generation: 0,
        pan: Pan {
            weights: [(0, 0.); 4],
            len: 0,
        },
        occupied: false,
    };
}

struct Routes {
    slots: Box<[RouteSlot; ROUTE_TABLE_CAPACITY]>,
    touched: Box<[u16; ROUTE_TABLE_CAPACITY]>,
    len: usize,
}

impl Routes {
    fn new() -> Self {
        Self {
            slots: Box::new([RouteSlot::EMPTY; ROUTE_TABLE_CAPACITY]),
            touched: Box::new([0; ROUTE_TABLE_CAPACITY]),
            len: 0,
        }
    }

    #[inline]
    fn hash(id: u32) -> usize {
        // A multiplicative mix keeps the public u31 id space well distributed
        // without depending on a process-randomized hasher.
        let x = id.wrapping_mul(0x9e37_79b9);
        (x ^ (x >> 16)) as usize & (ROUTE_TABLE_CAPACITY - 1)
    }

    fn find_index(&self, id: u32) -> Option<usize> {
        let mut index = Self::hash(id);
        for _ in 0..ROUTE_TABLE_CAPACITY {
            let slot = self.slots[index];
            if !slot.occupied {
                return None;
            }
            if slot.id == id {
                return Some(index);
            }
            index = (index + 1) & (ROUTE_TABLE_CAPACITY - 1);
        }
        None
    }

    fn clear(&mut self) {
        for &index in &self.touched[..self.len] {
            self.slots[index as usize].occupied = false;
        }
        self.len = 0;
    }

    fn insert(&mut self, id: u32, generation: u64, pan: Pan) -> Option<(u64, Pan)> {
        let mut index = Self::hash(id);
        for _ in 0..ROUTE_TABLE_CAPACITY {
            let slot = &mut self.slots[index];
            if !slot.occupied {
                if self.len == ROUTE_TABLE_CAPACITY {
                    return None;
                }
                slot.id = id;
                slot.generation = generation;
                slot.pan = pan;
                slot.occupied = true;
                self.touched[self.len] = index as u16;
                self.len += 1;
                return None;
            }
            if slot.id == id {
                let old = (slot.generation, slot.pan);
                slot.generation = generation;
                slot.pan = pan;
                return Some(old);
            }
            index = (index + 1) & (ROUTE_TABLE_CAPACITY - 1);
        }
        None
    }

    fn get(&self, id: u32) -> Option<(u64, Pan)> {
        self.find_index(id).map(|index| {
            let slot = self.slots[index];
            (slot.generation, slot.pan)
        })
    }
}

/// Control-thread prepared virtual speakers, scratch and partition history.
/// Standalone output is the measured response including the common gain
/// already applied at import, before mode trim, onset alignment and LFE.
pub struct BrirRoom {
    projection: Projection,
    early_filters: Nupols,
    late_filters: Nupols,
    planes: Vec<Vec<f32>>,
    late_output: Vec<[f32; 2]>,
    late_hold: Vec<[f32; 2]>,
    routes: Routes,
    next: Routes,
    ramp: Vec<[f32; 2]>,
    trim: f32,
    onset: usize,
    compensation: BrirCompensation,
    late_mode: LateTailMode,
    late_overruns: AtomicU64,
    late_worker: Option<LateSpscWorker>,
}

impl BrirRoom {
    /// Prepare the speaker mesh, static programme-independent trim and
    /// preallocated convolution bank off the audio thread. Rooms denser than
    /// `nupols::MAX_CHANNELS` keep bed matches and fill the remaining angular
    /// gaps. [Self::responses] reports the exact retained measurement rows.
    pub fn new(profile: PreparedBrir, block_frames: usize) -> Result<Self, BinauralError> {
        if !(1..=4096).contains(&block_frames) {
            return Err(BinauralError::InvalidConfig(
                "Invalid BRIR block size".into(),
            ));
        }
        let onset = profile.onset;
        let compensation = profile.compensation;
        let (mut projection, ir) = Projection::prepare(profile)?;
        let early_ir = partition_ir(&ir, true);
        let late_ir = partition_ir(&ir, false);
        let early_filters = Nupols::new_for_block(&early_ir, block_frames).map_err(invalid)?;
        let late_filters = Nupols::new_for_block(&late_ir, block_frames).map_err(invalid)?;
        let full_tail = early_filters.tail_frames().max(late_filters.tail_frames());
        if onset > full_tail || projection.last_onset > full_tail {
            return Err(invalid("BRIR onset after end of response"));
        }
        let trim = trim::measure(&mut projection, &ir)?;
        let planes = vec![vec![0.; block_frames]; early_filters.channels()];
        Ok(Self {
            projection,
            early_filters,
            late_filters,
            planes,
            late_output: vec![[0.; 2]; block_frames],
            late_hold: vec![[0.; 2]; block_frames],
            routes: Routes::new(),
            next: Routes::new(),
            ramp: vec![[0.; 2]; SLEW],
            trim,
            onset,
            compensation,
            late_mode: LateTailMode::Synchronous,
            late_overruns: AtomicU64::new(0),
            late_worker: None,
        })
    }

    pub fn compensation(&self) -> BrirCompensation {
        self.compensation
    }

    pub fn late_mode(&self) -> LateTailMode {
        self.late_mode
    }

    pub fn set_late_mode(&mut self, mode: LateTailMode) {
        self.late_mode = mode;
        self.late_worker = (mode == LateTailMode::Background).then(LateSpscWorker::new);
    }

    pub fn late_overruns(&self) -> u64 {
        self.late_overruns.load(Ordering::Relaxed)
    }

    pub const fn t_mix_frames(&self) -> usize {
        T_MIX_FRAMES
    }

    /// Maximum callback size. A shorter sub-block advances by its own length.
    pub fn block_frames(&self) -> usize {
        self.planes[0].len()
    }

    /// Last nonzero lag bound, including the file onset exactly once.
    pub fn tail_frames(&self) -> usize {
        self.early_filters
            .tail_frames()
            .max(self.late_filters.tail_frames())
    }

    /// Additional static loudness trim and common arrival for the mode mixer.
    pub fn calibration(&self) -> (f32, usize) {
        (self.trim, self.onset)
    }

    /// The most delayed selected input must have reached its first ear before
    /// the old room can fade out. Alignment still uses the common first onset.
    pub(crate) fn last_onset(&self) -> usize {
        self.projection.last_onset
    }

    /// Original (measurement, emitter) pairs retained in the bounded speaker bank.
    pub fn responses(&self) -> &[(usize, usize)] {
        &self.projection.rows
    }

    pub fn reset(&mut self) {
        self.early_filters.reset();
        self.late_filters.reset();
        self.late_output.fill([0.; 2]);
        self.late_hold.fill([0.; 2]);
        self.routes.clear();
        self.next.clear();
        self.projection.reset();
    }

    /// Validate before changing any history, including when a malformed
    /// block also requests a discontinuity. Caller mixes the single LFE
    /// separately, whether supplied as a bed or a separate plane.
    #[inline(never)]
    pub fn process_scene(
        &mut self,
        scene: &SceneFrame<'_>,
        pose: &HeadPose,
        output: &mut [[f32; 2]],
    ) -> bool {
        let n = scene.frames;
        if !(1..=self.block_frames()).contains(&n)
            || output.len() != n
            || scene.objects.len() > MAX_SCENE_OBJECTS
            || scene.beds.len() > MAX_BED_CHANNELS
            || !valid_pose(pose)
        {
            return false;
        }
        let valid = |pcm: &[f32]| pcm.len() == n && valid_pcm(pcm);
        if scene.lfe.is_some_and(|lfe| !valid(lfe)) {
            return false;
        }
        self.next.clear();
        for plane in &mut self.planes {
            plane[..n].fill(0.);
        }
        for o in scene.objects {
            if o.slot_id >= 1 << 31
                || !o
                    .raw_xyz_m
                    .iter()
                    .all(|x| x.abs() <= crate::pose::MAX_COORD_M)
                || !o.gain.is_finite()
                || o.gain.abs() > MAX_GAIN
                || !valid(o.pcm)
            {
                return false;
            }
            let target = self.projection.pan(pose, pose.translated(o.raw_xyz_m));
            if !self.add(
                o.slot_id,
                o.generation,
                target,
                o.pcm,
                o.gain,
                scene.discontinuity,
            ) {
                return false;
            }
        }
        let mut has_lfe = scene.lfe.is_some();
        for b in scene.beds {
            if !valid(b.pcm) {
                return false;
            }
            if b.channel == BedChannel::LowFrequency {
                if has_lfe {
                    return false;
                }
                has_lfe = true;
            } else {
                let target = self.projection.pan(pose, self.projection.bed(b.channel));
                if !self.add(bed_id(b.channel), 0, target, b.pcm, 1., scene.discontinuity) {
                    return false;
                }
            }
        }
        if scene.discontinuity {
            self.early_filters.reset();
            self.late_filters.reset();
            self.projection.reset();
        }
        self.projection.distribute(pose, &mut self.planes, n);
        let early_ok = self.early_filters.process_planar(&self.planes, output);
        self.late_output[..n].fill([0.; 2]);
        let late_ok = self
            .late_filters
            .process_planar(&self.planes, &mut self.late_output[..n]);
        if !early_ok {
            self.reset();
            return false;
        }
        if !late_ok {
            if self.late_mode != LateTailMode::Background {
                self.reset();
                return false;
            }
        } else if self.late_worker.is_some() {
            let submitted = self
                .late_worker
                .as_ref()
                .is_some_and(|worker| worker.submit(&self.late_output[..n]));
            self.late_output[..n].fill([0.; 2]);
            let ready = self
                .late_worker
                .as_mut()
                .is_some_and(|worker| worker.poll(&mut self.late_output[..n]));
            if !submitted || !ready {
                self.late_overruns.fetch_add(1, Ordering::Relaxed);
                self.late_output[..n].copy_from_slice(&self.late_hold[..n]);
            } else {
                for (dst, hold) in self.late_output[..n].iter_mut().zip(&self.late_hold[..n]) {
                    dst[0] = 0.5 * (dst[0] + hold[0]);
                    dst[1] = 0.5 * (dst[1] + hold[1]);
                }
            }
            self.late_hold[..n].copy_from_slice(&self.late_output[..n]);
        } else {
            self.late_hold[..n].copy_from_slice(&self.late_output[..n]);
        }
        for (dst, late) in output.iter_mut().zip(&self.late_output[..n]) {
            dst[0] += late[0];
            dst[1] += late[1];
        }
        std::mem::swap(&mut self.routes, &mut self.next);
        true
    }

    fn add(
        &mut self,
        slot: u32,
        generation: u64,
        target: Pan,
        pcm: &[f32],
        gain: f32,
        discontinuity: bool,
    ) -> bool {
        if self.next.insert(slot, generation, target).is_some() {
            return false;
        }
        let gain = audible_gain(gain);
        if gain == 0. {
            return true;
        }
        let floor = pcm_threshold(gain);
        let mut start = 0;
        if !discontinuity
            && let Some((last, previous)) = self.routes.get(slot)
            && last == generation
            && previous != target
        {
            // The same speaker may occur in both bases. Account for its
            // cross term to keep the projected source at unit power.
            let dot = previous.similarity(&target);
            start = pcm.len().min(SLEW);
            for (i, pair) in self.ramp[..start].iter_mut().enumerate() {
                let t = (i + 1) as f32 / start as f32;
                let s = 1. - t;
                let norm = (1. - 2. * s * t * (1. - dot)).sqrt();
                let x = flush_pcm(pcm[i], floor) * gain / norm;
                *pair = [s * x, t * x];
            }
            for (i, pan) in [previous, target].iter().enumerate() {
                for &(row, w) in &pan.weights[..pan.len] {
                    if w > 0. {
                        let dst = &mut self.planes[row][..start];
                        for (v, b) in dst.iter_mut().zip(&self.ramp) {
                            *v += w * b[i];
                        }
                    }
                }
            }
        }
        for &(row, w) in &target.weights[..target.len] {
            if w > 0. {
                let scale = audible_gain(gain * w);
                let threshold = pcm_threshold(scale);
                let dst = &mut self.planes[row][start..pcm.len()];
                for (v, &x) in dst.iter_mut().zip(&pcm[start..]) {
                    *v += scale * flush_pcm(x, threshold);
                }
            }
        }
        true
    }
}

fn partition_ir(ir: &[[Vec<f32>; 2]], early: bool) -> Vec<[Vec<f32>; 2]> {
    ir.iter()
        .map(|pair| {
            std::array::from_fn(|ear| {
                let mut response = pair[ear].clone();
                for (index, sample) in response.iter_mut().enumerate() {
                    if early == (index >= T_MIX_FRAMES) {
                        *sample = 0.;
                    }
                }
                response
            })
        })
        .collect()
}

fn valid_pose(pose: &HeadPose) -> bool {
    let length = pose.quat_xyzw.iter().map(|x| x * x).sum::<f32>();
    pose.flags & !7 == 0
        && length.is_finite()
        && length >= 1e-12
        && pose
            .pos_xyz_m
            .iter()
            .all(|x| f64::from(x.abs()) <= crate::pose::MAX_COORD_M)
}

#[cfg(test)]
mod route_table_tests {
    use super::*;

    fn pan(row: usize) -> Pan {
        Pan {
            weights: [(row, 1.), (0, 0.), (0, 0.), (0, 0.)],
            len: 1,
        }
    }

    #[test]
    fn fixed_route_table_survives_supported_scene_and_collisions() {
        let mut routes = Routes::new();
        for id in 0..MAX_SCENE_OBJECTS as u32 {
            assert!(
                routes
                    .insert(id.wrapping_mul(2049), id as u64, pan(id as usize))
                    .is_none()
            );
        }
        assert_eq!(routes.len, MAX_SCENE_OBJECTS);
        for id in 0..MAX_SCENE_OBJECTS as u32 {
            let got = routes.get(id.wrapping_mul(2049)).unwrap();
            assert_eq!(got.0, id as u64);
            assert_eq!(got.1.weights[0].0, id as usize);
        }
        routes.clear();
        assert_eq!(routes.len, 0);
        assert!(routes.get(0).is_none());
    }
}
