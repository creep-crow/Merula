//! Preallocated object bookkeeping. Render work scales with active inputs,
//! independent of the largest slot ID that has ever appeared.
use crate::{
    BinauralError, HISTORY, MAX_BED_CHANNELS, MAX_SCENE_OBJECTS, ObjectSlice, SceneFrame,
    direct_path::Voice, spherical,
};
use std::collections::HashMap;

const SLOTS: usize = MAX_SCENE_OBJECTS + MAX_BED_CHANNELS;
const BED: u32 = 1 << 31;
pub(crate) fn bed_id(b: crate::BedChannel) -> u32 {
    BED | b as u32
}

#[derive(Clone, Copy)]
struct Entry {
    generation: u64,
    voice: usize,
    energy: f32,
    residence: usize,
    direct: bool,
}
impl Entry {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            voice: usize::MAX,
            energy: 0.,
            residence: 0,
            direct: false,
        }
    }
}
#[derive(Clone, Copy)]
struct Score {
    slot: u32,
    score: f32,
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

pub(crate) struct Routes {
    active: HashMap<u32, Entry>,
    next: HashMap<u32, Entry>,
    // Drain tails in input order. Randomised map iteration would change the
    // result of the f32 sum between two otherwise identical playback runs.
    active_ids: Vec<u32>,
    next_ids: Vec<u32>,
    pool: Vec<Voice>,
    free: Vec<usize>,
    winners: Vec<Score>,
    pending: Vec<[f32; 2]>,
}
impl Routes {
    pub fn new() -> Self {
        Self {
            active: HashMap::with_capacity(SLOTS),
            next: HashMap::with_capacity(SLOTS),
            active_ids: Vec::with_capacity(SLOTS),
            next_ids: Vec::with_capacity(SLOTS),
            pool: vec![Voice::default(); SLOTS],
            free: (0..SLOTS).rev().collect(),
            winners: Vec::with_capacity(64),
            pending: vec![[0.; 2]; HISTORY],
        }
    }
    pub fn reset(&mut self) {
        self.active.clear();
        self.active_ids.clear();
        self.pending.fill([0.; 2]);
        self.free.clear();
        self.free.extend((0..SLOTS).rev());
    }
    pub fn direct(&self, id: u32, generation: u64) -> bool {
        self.active
            .get(&id)
            .is_some_and(|x| x.generation == generation && x.direct)
    }

    // Stage IDs separately from the committed state. A rejected scene must
    // not advance the playhead, retire voices or publish a partial ranking.
    pub fn begin(&mut self) {
        self.next.clear();
        self.next_ids.clear();
    }
    pub fn register(&mut self, id: u32, generation: u64) -> Result<(), BinauralError> {
        if self.next.insert(id, Entry::new(generation)).is_some() {
            return Err(BinauralError::InvalidScene);
        }
        self.next_ids.push(id);
        Ok(())
    }

    fn rank(&mut self, o: &ObjectSlice<'_>, keep: f32, k: usize) {
        let id = o.slot_id;
        let Some(entry) = self.next.get_mut(&id) else {
            return;
        };
        let energy = o.pcm.iter().map(|x| x * x).sum::<f32>() / o.pcm.len() as f32 * o.gain.powi(2);
        let previous = self
            .active
            .get(&id)
            .filter(|p| p.generation == o.generation);
        let held = previous.is_some_and(|p| p.direct);
        let last = previous.map_or(energy, |p| p.energy);
        entry.energy = keep * last + (1. - keep) * energy;
        let distance = spherical(o.raw_xyz_m)[2] as f32;
        let score = Score {
            slot: id,
            score: (entry.energy + (energy - last).max(0.) * 0.25) * if held { 2. } else { 1. }
                / distance.clamp(0.2, 10.),
            held: held && entry.residence < crate::SAMPLE_RATE_HZ as usize / 20,
        };
        // Sorted best K only. Bounded, non-recursive and never pushes K+1.
        let pos = self.winners.partition_point(|old| old.higher(score));
        if pos < k {
            if self.winners.len() == k {
                self.winners.pop();
            }
            self.winners.insert(pos, score);
        }
    }
    pub fn commit(&mut self, scene: &SceneFrame<'_>, k: usize, out: &mut [[f32; 2]]) -> usize {
        self.winners.clear();
        // Retire deleted or replaced sources before allocating replacements.
        // Sum their remaining linear responses once. Even 1-frame blocks with
        // unrelated IDs each time cannot exhaust the pool or truncate a tail.
        for id in &self.active_ids {
            let Some(old) = self.active.get(id) else {
                continue;
            };
            if let Some(new) = self.next.get_mut(id)
                && new.generation == old.generation
            {
                *new = *old;
                continue;
            }
            self.pool[old.voice].drain(&mut self.pending);
            self.free.push(old.voice);
        }
        let n = HISTORY.min(out.len());
        out[..n].copy_from_slice(&self.pending[..n]);
        self.pending.copy_within(n.., 0);
        self.pending[HISTORY - n..].fill([0.; 2]);

        let keep = (-(scene.frames as f32) / (0.05 * crate::SAMPLE_RATE_HZ as f32)).exp();
        for o in scene.objects {
            self.rank(o, keep, k);
        }
        for entry in self.next.values_mut() {
            if entry.voice == usize::MAX
                && let Some(i) = self.free.pop()
            {
                self.pool[i] = Voice::default();
                entry.voice = i;
            }
            entry.direct = false;
        }
        for score in &self.winners {
            if let Some(v) = self.next.get_mut(&score.slot) {
                v.direct = true;
                v.residence = v.residence.saturating_add(scene.frames);
            }
        }
        for entry in self.next.values_mut() {
            if !entry.direct {
                entry.residence = 0;
            }
        }
        std::mem::swap(&mut self.active, &mut self.next);
        std::mem::swap(&mut self.active_ids, &mut self.next_ids);
        self.winners.len()
    }

    pub fn voice(&mut self, id: u32) -> Option<(&mut Voice, bool)> {
        let entry = self.active.get(&id)?;
        Some((self.pool.get_mut(entry.voice)?, entry.direct))
    }
}
