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
use std::collections::HashMap;

fn invalid(reason: impl std::fmt::Display) -> BinauralError {
    BinauralError::BrirLoadFailed(reason.to_string())
}

// Slew from the last direction over at most one 400 Hz pose interval.
const SLEW: usize = crate::POSE_STEP_FRAMES;
// Ingress slots (< 4096) and bed channels use direct array indexing; higher
// public u31 IDs fall back to a preallocated sparse HashMap.
const ROUTE_SLOTS: usize = MAX_SCENE_OBJECTS + MAX_BED_CHANNELS;
const BED_BIT: u32 = 1 << 31;
const NATIVE_SLOTS: usize = 4096;
const _: () = assert!(ROUTE_SLOTS < u16::MAX as usize);

/// Nominal 50 ms early/late mixing boundary on the fixed 48 kHz source
/// timeline. Mode 3 renders the complete measured response through one unified
/// `Nupols` convolver so no middle FFT tier is duplicated. Direction and head
/// pose updates are applied only at the convolver inputs (identical to the
/// prior split convolver, where both early and late partitions consumed the
/// same projected `planes`), so already-propagating reflections and late tail
/// energy remain invariant to subsequent head rotations.
pub const T_MIX_FRAMES: usize = 2_400;

/// Late-tail execution mode for [`BrirRoom`].
///
/// Mode 3 always executes deterministically through the single unified
/// [`Nupols`] convolver on the calling thread. [`LateTailMode::Background`] is
/// intentionally retained as a source-compatibility alias for
/// [`LateTailMode::Synchronous`]: no background worker thread is spawned, no
/// hold-frame smearing occurs, and [`BrirRoom::late_overruns`] always returns
/// `0`.
///
/// ```
/// use nsp_binaural::{
///     HeadPose, ObjectSlice, SceneFrame,
///     brir::{BrirRoom, LateTailMode, T_MIX_FRAMES},
///     brir_profile::{BrirEmitter, PreparedBrir},
/// };
///
/// let make_room = || {
///     let mut left = vec![0.0_f32; T_MIX_FRAMES + 240];
///     let mut right = vec![0.0_f32; T_MIX_FRAMES + 240];
///     left[0] = 1.0;
///     left[T_MIX_FRAMES + 60] = 0.25;
///     right[T_MIX_FRAMES + 60] = -0.25;
///     let emitters = vec![
///         BrirEmitter { direction: [-1.0, 0.0, 0.0], ir: [left, right], measurement: 0, emitter: 0 },
///         BrirEmitter { direction: [1.0, 0.0, 0.0], ir: [vec![0.0], vec![1.0]], measurement: 0, emitter: 1 },
///     ];
///     BrirRoom::new(PreparedBrir::from_emitters(emitters, None).unwrap(), 120).unwrap()
/// };
///
/// let mut sync_room = make_room();
/// let mut bg_room = make_room();
/// bg_room.set_late_mode(LateTailMode::Background);
/// assert_eq!(bg_room.late_mode(), LateTailMode::Background);
///
/// let pose = HeadPose::default();
/// let mut impulse = [0.0_f32; 120];
/// impulse[0] = 1.0;
/// let silence = [0.0_f32; 120];
/// let mut out_sync = [[0.0_f32; 2]; 120];
/// let mut out_bg = [[0.0_f32; 2]; 120];
///
/// for block in 0..((T_MIX_FRAMES + 240) / 120) {
///     let pcm = if block == 0 { &impulse[..] } else { &silence[..] };
///     let obj = [ObjectSlice { slot_id: 0, generation: 1, gain: 1.0, raw_xyz_m: [-1.0, 0.0, 0.0], pcm }];
///     let scene = SceneFrame { frames: 120, seq: block as u64, discontinuity: false, objects: &obj, beds: &[], lfe: None };
///     assert!(sync_room.process_scene(&scene, &pose, &mut out_sync));
///     assert!(bg_room.process_scene(&scene, &pose, &mut out_bg));
///     assert_eq!(out_bg, out_sync);
/// }
/// assert_eq!(bg_room.late_overruns(), 0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LateTailMode {
    /// Deterministic synchronous processing on the calling thread (default).
    Synchronous,
    /// Source-compatibility alias for [`Self::Synchronous`]. Executes through
    /// the unified synchronous convolver without spawning a background worker
    /// thread or incrementing overrun counters.
    Background,
}

#[derive(Clone, Copy)]
struct RouteEntry {
    id: u32,
    generation: u64,
    pan: Pan,
}

/// Direct-indexed route table for ingress slots (< 4096) and bed channels,
/// with a preallocated sparse `HashMap` fallback for higher u31 IDs.
struct RouteIndex {
    native: Box<[u16]>,
    sparse: HashMap<u32, u16>,
    entries: Vec<RouteEntry>,
}

impl RouteIndex {
    fn new() -> Self {
        Self {
            native: vec![u16::MAX; NATIVE_SLOTS + 32].into_boxed_slice(),
            sparse: HashMap::with_capacity(ROUTE_SLOTS),
            entries: Vec::with_capacity(ROUTE_SLOTS),
        }
    }

    #[inline]
    fn address(id: u32) -> Option<usize> {
        if id < NATIVE_SLOTS as u32 {
            Some(id as usize)
        } else if id & BED_BIT != 0 {
            Some(NATIVE_SLOTS + id.trailing_zeros() as usize)
        } else {
            None
        }
    }

    #[inline]
    fn find_index(&self, id: u32) -> Option<usize> {
        let index = if let Some(n) = Self::address(id) {
            self.native[n]
        } else {
            *self.sparse.get(&id)?
        };
        (index != u16::MAX).then_some(index as usize)
    }

    fn clear(&mut self) {
        for entry in &self.entries {
            if let Some(n) = Self::address(entry.id) {
                self.native[n] = u16::MAX;
            }
        }
        if !self.sparse.is_empty() {
            self.sparse.clear();
        }
        self.entries.clear();
    }

    #[inline]
    fn insert(&mut self, id: u32, generation: u64, pan: Pan) -> Option<(u64, Pan)> {
        if let Some(index) = self.find_index(id) {
            let entry = &mut self.entries[index];
            let old = (entry.generation, entry.pan);
            entry.generation = generation;
            entry.pan = pan;
            return Some(old);
        }
        if self.entries.len() == ROUTE_SLOTS {
            return Some((0, pan));
        }
        let index = self.entries.len() as u16;
        if let Some(n) = Self::address(id) {
            self.native[n] = index;
        } else {
            self.sparse.insert(id, index);
        }
        self.entries.push(RouteEntry {
            id,
            generation,
            pan,
        });
        None
    }

    #[inline]
    fn get(&self, id: u32) -> Option<(u64, Pan)> {
        self.find_index(id).map(|index| {
            let entry = self.entries[index];
            (entry.generation, entry.pan)
        })
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Control-thread prepared virtual speakers, scratch and partition history.
/// Standalone output is the measured response including the common gain
/// already applied at import, before mode trim, onset alignment and LFE.
pub struct BrirRoom {
    projection: Projection,
    filters: Nupols,
    planes: Vec<Vec<f32>>,
    routes: RouteIndex,
    next: RouteIndex,
    ramp: [Vec<f32>; 2],
    trim: f32,
    onset: usize,
    compensation: BrirCompensation,
    late_mode: LateTailMode,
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
        let filters = Nupols::new_for_block(&ir, block_frames).map_err(invalid)?;
        let full_tail = filters.tail_frames();
        if onset > full_tail || projection.last_onset > full_tail {
            return Err(invalid("BRIR onset after end of response"));
        }
        let trim = trim::measure(&mut projection, &ir)?;
        let planes = vec![vec![0.; block_frames]; filters.channels()];
        Ok(Self {
            projection,
            filters,
            planes,
            routes: RouteIndex::new(),
            next: RouteIndex::new(),
            ramp: [vec![0.; SLEW], vec![0.; SLEW]],
            trim,
            onset,
            compensation,
            late_mode: LateTailMode::Synchronous,
        })
    }

    pub fn compensation(&self) -> BrirCompensation {
        self.compensation
    }

    /// Current configured late-tail mode. Both variants execute through the
    /// unified synchronous `Nupols` convolver.
    pub fn late_mode(&self) -> LateTailMode {
        self.late_mode
    }

    /// Record the requested late-tail mode for API compatibility.
    ///
    /// [`LateTailMode::Background`] intentionally executes through the same
    /// unified synchronous convolver as [`LateTailMode::Synchronous`] without
    /// spawning a background thread.
    pub fn set_late_mode(&mut self, mode: LateTailMode) {
        self.late_mode = mode;
    }

    /// Count of late-tail worker overruns. Always `0` under the unified
    /// synchronous `Nupols` convolver.
    pub fn late_overruns(&self) -> u64 {
        0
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
        self.filters.tail_frames()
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
        self.filters.reset();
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
        self.finish_scene(n, scene.discontinuity, pose, output, false)
    }

    /// Process a scene already validated by `BinauralEngine::validate`.
    /// Skips duplicate PCM/metadata checks and fuses `Nupols` range guards
    /// into its scaling pass.
    #[inline(never)]
    pub(crate) fn process_validated_scene(
        &mut self,
        scene: &SceneFrame<'_>,
        pose: &HeadPose,
        output: &mut [[f32; 2]],
    ) -> bool {
        let n = scene.frames;
        if !(1..=self.block_frames()).contains(&n) || output.len() != n {
            return false;
        }
        self.next.clear();
        for plane in &mut self.planes {
            plane[..n].fill(0.);
        }
        for o in scene.objects {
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
        for b in scene.beds {
            if b.channel != BedChannel::LowFrequency {
                let target = self.projection.pan(pose, self.projection.bed(b.channel));
                if !self.add(bed_id(b.channel), 0, target, b.pcm, 1., scene.discontinuity) {
                    return false;
                }
            }
        }
        self.finish_scene(n, scene.discontinuity, pose, output, true)
    }

    #[inline(always)]
    fn finish_scene(
        &mut self,
        n: usize,
        discontinuity: bool,
        pose: &HeadPose,
        output: &mut [[f32; 2]],
        fused: bool,
    ) -> bool {
        if discontinuity {
            self.filters.reset();
            self.projection.reset();
        }
        self.projection.distribute(pose, &mut self.planes, n);
        let ok = if fused {
            self.filters.process_planar_fused(&self.planes, output)
        } else {
            self.filters.process_planar(&self.planes, output)
        };
        if !ok {
            self.reset();
            return false;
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
            let one_minus_dot = 1. - previous.similarity(&target);
            start = pcm.len().min(SLEW);
            let inv_start = 1. / start as f32;
            let [ramp_prev, ramp_next] = &mut self.ramp;
            let prev_dst = &mut ramp_prev[..start - 1];
            let next_dst = &mut ramp_next[..start - 1];
            let src = &pcm[..start - 1];
            if one_minus_dot <= 0.05 {
                // For u = 2*s*t*(1 - dot) <= 0.025, the cubic Taylor series for
                // (1 - u)^(-1/2) stays within ~1.1e-7 (< 2.2e-7 power error).
                for i in 0..start - 1 {
                    let t = (i + 1) as f32 * inv_start;
                    let s = 1. - t;
                    let u = 2. * s * t * one_minus_dot;
                    let inv_norm = 1. + u * (0.5 + u * (0.375 + u * 0.3125));
                    let x = flush_pcm(src[i], floor) * gain * inv_norm;
                    prev_dst[i] = s * x;
                    next_dst[i] = t * x;
                }
            } else {
                for i in 0..start - 1 {
                    let t = (i + 1) as f32 * inv_start;
                    let s = 1. - t;
                    let norm = (1. - 2. * s * t * one_minus_dot).sqrt();
                    let x = flush_pcm(src[i], floor) * gain / norm;
                    prev_dst[i] = s * x;
                    next_dst[i] = t * x;
                }
            }
            // Exact endpoint at t = 1.0, s = 0.0 regardless of start * inv_start rounding.
            ramp_prev[start - 1] = 0.;
            ramp_next[start - 1] = flush_pcm(pcm[start - 1], floor) * gain;
            for (i, pan) in [previous, target].iter().enumerate() {
                let ramp = &self.ramp[i][..start];
                for &(row, w) in &pan.weights[..pan.len] {
                    if w > 0. {
                        let dst = &mut self.planes[row][..start];
                        for (v, &b) in dst.iter_mut().zip(ramp) {
                            *v += w * b;
                        }
                    }
                }
            }
        }
        if start < pcm.len() {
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
        }
        true
    }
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
    fn route_index_handles_native_beds_sparse_ids_and_duplicates() {
        let mut routes = RouteIndex::new();
        for id in 0..MAX_SCENE_OBJECTS as u32 {
            let slot = if id % 2 == 0 {
                id
            } else {
                (NATIVE_SLOTS as u32) + id.wrapping_mul(2049)
            };
            assert!(routes.insert(slot, id as u64, pan(id as usize)).is_none());
        }
        let bed = bed_id(BedChannel::FrontLeft);
        assert!(routes.insert(bed, 0, pan(0)).is_none());
        assert!(routes.insert(bed, 1, pan(1)).is_some());
        assert_eq!(routes.len(), MAX_SCENE_OBJECTS + 1);
        for id in 0..MAX_SCENE_OBJECTS as u32 {
            let slot = if id % 2 == 0 {
                id
            } else {
                (NATIVE_SLOTS as u32) + id.wrapping_mul(2049)
            };
            let got = routes.get(slot).unwrap();
            assert_eq!(got.0, id as u64);
            assert_eq!(got.1.weights[0].0, id as usize);
        }
        assert_eq!(routes.get(bed).unwrap().0, 1);
        routes.clear();
        assert_eq!(routes.len(), 0);
        assert!(routes.get(0).is_none());
        assert!(routes.get(bed).is_none());
    }

    fn make_room_profile(taps: usize) -> PreparedBrir {
        use crate::brir_profile::BrirEmitter;
        let dirs = [[-1., 0., 0.], [1., 0., 0.]];
        let emitters = dirs
            .into_iter()
            .enumerate()
            .map(|(i, direction)| {
                let ir = [0, 1].map(|ear| {
                    let mut h = vec![0.0_f32; taps];
                    h[0] = if ear == i { 0.5 } else { 0.1 };
                    h[120 + i * 10 + ear] = 0.08;
                    h[1_200 + i * 7 + ear] = -0.05;
                    h[T_MIX_FRAMES - 1] = 0.04 * (ear as f32 + 1.0);
                    h[T_MIX_FRAMES] = -0.03 * (ear as f32 + 1.0);
                    h[T_MIX_FRAMES + 1] = 0.025;
                    if taps > 8_500 {
                        h[8_500 + i * 13 + ear] = 0.02;
                    }
                    h[taps - 1] = 0.01;
                    h
                });
                BrirEmitter {
                    direction,
                    ir,
                    measurement: 0,
                    emitter: i,
                }
            })
            .collect();
        PreparedBrir::from_emitters(emitters, None).unwrap()
    }

    #[test]
    fn long_brir_room_allocates_only_active_early_and_late_tiers() {
        let taps = 96_000;
        let room_120 = BrirRoom::new(make_room_profile(taps), 120).unwrap();
        assert_eq!(room_120.filters.tier_lengths(), (60, 480, 3840));
        assert_eq!(room_120.tail_frames(), taps - 1);

        let room_64 = BrirRoom::new(make_room_profile(taps), 64).unwrap();
        assert_eq!(room_64.filters.tier_lengths(), (64, 512, 4096));
        assert_eq!(room_64.tail_frames(), taps - 1);
    }

    #[test]
    fn brir_room_matches_unsplit_reference_across_early_tmix_and_late_tail() {
        use crate::ObjectSlice;
        let taps = 10_000;
        for (block, expected_tiers) in [(120, (60, 480, 3840)), (64, (64, 512, 4096))] {
            let (_, raw_ir) = Projection::prepare(make_room_profile(taps)).unwrap();
            let mut unsplit = Nupols::new_for_block(&raw_ir, block).unwrap();
            let mut room = BrirRoom::new(make_room_profile(taps), block).unwrap();
            assert_eq!(room.filters.tier_lengths(), expected_tiers);

            let total_frames = taps + 240;
            let mut signal = vec![0.0_f32; total_frames];
            signal[0] = 1.0;
            for (i, sample) in signal.iter_mut().enumerate().take(180).skip(1) {
                *sample = ((i as f32) * 0.17).sin() * 0.25;
            }
            let pose = HeadPose::default();
            let mut got = Vec::with_capacity(total_frames);
            let mut expected = Vec::with_capacity(total_frames);
            let mut offset = 0;
            while offset < total_frames {
                let end = (offset + block).min(total_frames);
                let n = end - offset;
                let obj = [ObjectSlice {
                    slot_id: 0,
                    generation: 1,
                    gain: 1.0,
                    raw_xyz_m: [-1.0, 0.0, 0.0],
                    pcm: &signal[offset..end],
                }];
                let scene = SceneFrame {
                    frames: n,
                    seq: (offset / block) as u64,
                    discontinuity: false,
                    objects: &obj,
                    beds: &[],
                    lfe: None,
                };
                let mut out_room = vec![[0.0_f32; 2]; n];
                assert!(room.process_scene(&scene, &pose, &mut out_room));
                got.extend_from_slice(&out_room);

                // Feed the same single speaker direction to the unsplit reference convolver.
                let zeros = vec![0.0_f32; n];
                let mut out_ref = vec![[0.0_f32; 2]; n];
                assert!(unsplit.process(&[&signal[offset..end], &zeros], &mut out_ref));
                expected.extend_from_slice(&out_ref);
                offset = end;
            }

            let mut max_err = 0.0_f32;
            for (frame, (a, b)) in got.iter().zip(&expected).enumerate() {
                for ear in 0..2 {
                    let err = (a[ear] - b[ear]).abs();
                    max_err = max_err.max(err);
                    assert!(
                        err <= 1e-6,
                        "block={block} frame={frame} ear={ear} room={} ref={} err={err}",
                        a[ear],
                        b[ear]
                    );
                }
            }
            // Verify non-zero energy across early, T_MIX_FRAMES boundary, and late tail.
            assert!(got[0][0].abs() > 0.1);
            assert!(got[T_MIX_FRAMES - 1][0].abs() > 1e-3);
            assert!(got[T_MIX_FRAMES][0].abs() > 1e-3);
            assert!(got[8_500][0].abs() > 1e-3);
            assert!(got[taps - 1][0].abs() > 1e-3);
            assert!(max_err <= 1e-6);

            // Background mode remains source-compatible and renders through the unified convolver.
            room.reset();
            room.set_late_mode(LateTailMode::Background);
            assert_eq!(room.late_mode(), LateTailMode::Background);
            assert_eq!(room.late_overruns(), 0);
            let obj = [ObjectSlice {
                slot_id: 0,
                generation: 2,
                gain: 1.0,
                raw_xyz_m: [-1.0, 0.0, 0.0],
                pcm: &signal[..block],
            }];
            let scene = SceneFrame {
                frames: block,
                seq: 0,
                discontinuity: false,
                objects: &obj,
                beds: &[],
                lfe: None,
            };
            let mut bg_out = vec![[0.0_f32; 2]; block];
            assert!(room.process_scene(&scene, &pose, &mut bg_out));
            for (frame, (a, b)) in bg_out.iter().zip(&expected[..block]).enumerate() {
                for ear in 0..2 {
                    assert!(
                        (a[ear] - b[ear]).abs() <= 1e-6,
                        "background mismatch block={block} frame={frame} ear={ear}"
                    );
                }
            }
            assert_eq!(room.late_overruns(), 0);
        }
    }

    fn yaw_pose(rad: f64) -> HeadPose {
        let half = 0.5 * rad;
        HeadPose {
            flags: 1,
            quat_xyzw: [0., 0., half.sin() as f32, half.cos() as f32],
            ..HeadPose::default()
        }
    }

    fn make_multi_orientation_profile(taps: usize) -> PreparedBrir {
        use crate::{
            brir_profile::BrirEmitter,
            sofa::{Measurement, Pose},
        };
        let dirs = [[-1., 0., 0.], [1., 0., 0.]];
        let mut emitters = Vec::new();
        for measurement in 0..2 {
            for (i, direction) in dirs.into_iter().enumerate() {
                let ir = [0, 1].map(|ear| {
                    let mut h = vec![0.0_f32; taps];
                    let sign = if measurement == 0 { 1.0 } else { -1.0 };
                    h[0] = if ear == i { 0.45 } else { 0.12 };
                    h[120 + i * 10 + measurement * 5 + ear] = 0.08 * sign;
                    h[T_MIX_FRAMES - 1] = 0.04 * (ear as f32 + 1.0) * sign;
                    h[T_MIX_FRAMES] = -0.03 * (ear as f32 + 1.0) * sign;
                    h[T_MIX_FRAMES + 17 + measurement * 3] = 0.025 * sign;
                    if taps > 8_500 {
                        h[8_500 + i * 13 + measurement * 7 + ear] = 0.02 * sign;
                    }
                    h[taps - 1] = 0.01 * sign;
                    h
                });
                emitters.push(BrirEmitter {
                    direction,
                    ir,
                    measurement,
                    emitter: i,
                });
            }
        }
        let mut profile = PreparedBrir::from_emitters(emitters, None).unwrap();
        let make_measurement = |view: [f32; 3]| Measurement {
            listener: Pose {
                position_m: [0., 0., 0.],
                view,
                up: [0., 0., 1.],
            },
            source: Pose {
                position_m: [0., 0., 0.],
                view: [1., 0., 0.],
                up: [0., 0., 1.],
            },
            receiver_positions_m: [[0., 0.09, 0.], [0., -0.09, 0.]],
            reversed_ears: false,
            corrected_ari_positions: false,
            sample_rate_hz: 48_000,
            frames: taps,
        };
        profile.measurements = vec![
            make_measurement([1., 0., 0.]),
            make_measurement([0., 1., 0.]),
        ];
        profile
    }

    fn split_ir_reference(ir: &[[Vec<f32>; 2]], early: bool) -> Vec<[Vec<f32>; 2]> {
        ir.iter()
            .map(|pair| {
                std::array::from_fn(|ear| {
                    let src = &pair[ear];
                    let cut = src.len().min(T_MIX_FRAMES);
                    if early {
                        src[..cut].to_vec()
                    } else {
                        let mut response = src.clone();
                        response[..cut].fill(0.);
                        response
                    }
                })
            })
            .collect()
    }

    #[test]
    fn pose_changes_preserve_late_tail_invariance_and_match_split_reference() {
        use crate::ObjectSlice;
        let taps = 10_000;
        let total_frames = taps + 240;

        for block in [120, 64] {
            // Part A: Once an impulse/burst enters the convolver at pose P0,
            // aggressive head rotations during the decaying response (both
            // before and after T_MIX_FRAMES) must leave the entire tail
            // bit-for-bit invariant, including in multi-orientation rooms where
            // projection.distribute(pose, ...) is active.
            let mut fixed_room =
                BrirRoom::new(make_multi_orientation_profile(taps), block).unwrap();
            let mut turning_room =
                BrirRoom::new(make_multi_orientation_profile(taps), block).unwrap();

            let mut burst = vec![0.0_f32; block];
            burst[0] = 1.0;
            for (i, sample) in burst.iter_mut().enumerate().skip(1) {
                *sample = ((i as f32) * 0.21).sin() * 0.2;
            }
            let silence = vec![0.0_f32; block];
            let mut fixed_out = Vec::with_capacity(total_frames);
            let mut turning_out = Vec::with_capacity(total_frames);

            let mut offset = 0;
            let mut step = 0usize;
            while offset < total_frames {
                let n = (total_frames - offset).min(block);
                let pcm = if step == 0 {
                    &burst[..n]
                } else {
                    &silence[..n]
                };
                let obj = [ObjectSlice {
                    slot_id: 0,
                    generation: 1,
                    gain: 1.0,
                    raw_xyz_m: [-1.0, 0.0, 0.0],
                    pcm,
                }];
                let scene = SceneFrame {
                    frames: n,
                    seq: step as u64,
                    discontinuity: false,
                    objects: &obj,
                    beds: &[],
                    lfe: None,
                };
                let fixed_pose = HeadPose::default();
                let turning_pose = if step == 0 {
                    HeadPose::default()
                } else {
                    yaw_pose((step as f64) * 0.35)
                };
                let mut out_fixed = vec![[0.0_f32; 2]; n];
                let mut out_turning = vec![[0.0_f32; 2]; n];
                assert!(fixed_room.process_scene(&scene, &fixed_pose, &mut out_fixed));
                assert!(turning_room.process_scene(&scene, &turning_pose, &mut out_turning));
                fixed_out.extend_from_slice(&out_fixed);
                turning_out.extend_from_slice(&out_turning);
                offset += n;
                step += 1;
            }

            assert_eq!(
                turning_out, fixed_out,
                "block={block}: head rotation altered already-emitted reflections/late tail"
            );
            assert!(fixed_out[T_MIX_FRAMES - 1][0].abs() > 1e-3);
            assert!(fixed_out[T_MIX_FRAMES][0].abs() > 1e-3);
            assert!(fixed_out[8_500][0].abs() > 1e-3);
            assert!(fixed_out[taps - 1][0].abs() > 1e-3);

            // Part B: Under continuous head rotation with active audio in a
            // multi-orientation room (exercising both pan(pose, ...) and
            // projection.distribute(pose, ...) every block), the unified
            // convolver must match the prior split early+late Nupols pair
            // within 1e-6 across early, T_MIX_FRAMES, and late tail.
            let (_, raw_ir) = Projection::prepare(make_multi_orientation_profile(taps)).unwrap();
            let mut early_ref =
                Nupols::new_for_block(&split_ir_reference(&raw_ir, true), block).unwrap();
            let mut late_ref =
                Nupols::new_for_block(&split_ir_reference(&raw_ir, false), block).unwrap();
            let mut room = BrirRoom::new(make_multi_orientation_profile(taps), block).unwrap();

            let signal: Vec<f32> = (0..total_frames)
                .map(|i| ((i as f32) * 0.07).sin() * 0.3 + ((i as f32) * 0.19).cos() * 0.15)
                .collect();

            let mut offset = 0;
            let mut step = 0usize;
            let mut max_err = 0.0_f32;
            while offset < total_frames {
                let end = (offset + block).min(total_frames);
                let n = end - offset;
                let pose = yaw_pose((step as f64) * 0.12);
                let obj = [ObjectSlice {
                    slot_id: 0,
                    generation: 1,
                    gain: 1.0,
                    raw_xyz_m: [-1.0, 0.0, 0.0],
                    pcm: &signal[offset..end],
                }];
                let scene = SceneFrame {
                    frames: n,
                    seq: step as u64,
                    discontinuity: false,
                    objects: &obj,
                    beds: &[],
                    lfe: None,
                };
                let mut out_room = vec![[0.0_f32; 2]; n];
                assert!(room.process_scene(&scene, &pose, &mut out_room));

                let mut out_early = vec![[0.0_f32; 2]; n];
                let mut out_late = vec![[0.0_f32; 2]; n];
                assert!(early_ref.process_planar(&room.planes, &mut out_early));
                assert!(late_ref.process_planar(&room.planes, &mut out_late));
                for frame in 0..n {
                    for ear in 0..2 {
                        let expected = out_early[frame][ear] + out_late[frame][ear];
                        let err = (out_room[frame][ear] - expected).abs();
                        max_err = max_err.max(err);
                        assert!(
                            err <= 1e-6,
                            "block={block} frame={} ear={ear} room={} split_ref={} err={err}",
                            offset + frame,
                            out_room[frame][ear],
                            expected
                        );
                    }
                }
                offset = end;
                step += 1;
            }
            assert!(max_err <= 1e-6);
        }
    }

    #[test]
    fn background_late_mode_matches_synchronous_across_full_tail_with_zero_overruns() {
        use crate::ObjectSlice;
        let taps = 10_000;
        let total_frames = taps + 240;
        let mut signal = vec![0.0_f32; total_frames];
        signal[0] = 1.0;
        for (i, sample) in signal.iter_mut().enumerate().take(180).skip(1) {
            *sample = ((i as f32) * 0.17).sin() * 0.25;
        }

        for block in [120, 64] {
            let mut sync_room = BrirRoom::new(make_room_profile(taps), block).unwrap();
            let mut bg_room = BrirRoom::new(make_room_profile(taps), block).unwrap();
            bg_room.set_late_mode(LateTailMode::Background);
            assert_eq!(sync_room.late_mode(), LateTailMode::Synchronous);
            assert_eq!(bg_room.late_mode(), LateTailMode::Background);

            let pose = HeadPose::default();
            let mut sync_out = Vec::with_capacity(total_frames);
            let mut bg_out = Vec::with_capacity(total_frames);
            let mut offset = 0;
            let mut step = 0usize;
            while offset < total_frames {
                let end = (offset + block).min(total_frames);
                let n = end - offset;
                let obj = [ObjectSlice {
                    slot_id: 0,
                    generation: 1,
                    gain: 1.0,
                    raw_xyz_m: [-1.0, 0.0, 0.0],
                    pcm: &signal[offset..end],
                }];
                let scene = SceneFrame {
                    frames: n,
                    seq: step as u64,
                    discontinuity: false,
                    objects: &obj,
                    beds: &[],
                    lfe: None,
                };
                let mut out_sync = vec![[0.0_f32; 2]; n];
                let mut out_bg = vec![[0.0_f32; 2]; n];
                assert!(sync_room.process_scene(&scene, &pose, &mut out_sync));
                assert!(bg_room.process_scene(&scene, &pose, &mut out_bg));
                sync_out.extend_from_slice(&out_sync);
                bg_out.extend_from_slice(&out_bg);
                offset = end;
                step += 1;
            }

            assert_eq!(
                bg_out, sync_out,
                "block={block}: Background mode must match Synchronous bit-for-bit"
            );
            assert_eq!(bg_room.late_overruns(), 0);
            assert_eq!(sync_room.late_overruns(), 0);

            // Toggling back to Synchronous preserves clean state and zero overruns.
            bg_room.set_late_mode(LateTailMode::Synchronous);
            assert_eq!(bg_room.late_mode(), LateTailMode::Synchronous);
            assert_eq!(bg_room.late_overruns(), 0);
        }
    }
}
