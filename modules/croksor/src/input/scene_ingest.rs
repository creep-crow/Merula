//! One decoder and slot lifecycle for OLR and the headphone renderer.
use super::*;

// The compact layout addresses raw source channels by identity. Stereo aliases
// receive their own slots and are summed into FL/FR only in the rendered mix.
// PCM-only WAVE speaker positions carry a private "MP" tag. Future unknown
// single-bit AudioObjectType values must never become PCM speakers by accident.
fn source_channel(typ: u32) -> Option<usize> {
    match typ {
        0x4d50_0001..=0x4d50_0005 => {
            Some(BedChannel::BED_8144.len() + (typ - 0x4d50_0001) as usize)
        }
        262_144 => Some(MAX_BED_CHANNELS),
        524_288 => Some(MAX_BED_CHANNELS + 1),
        2..=131_072 if typ.is_power_of_two() => Some(typ.trailing_zeros() as usize - 1),
        _ => None,
    }
}

// Check one borrowed packet before it can claim a lease or alter the
// headphone worker's history. Match BinauralEngine::validate for updates and
// samples. The renderer still validates the complete multi-lane mixture.
pub(super) fn valid_binaural_packet(
    data: &[u8],
    count: usize,
    frames: usize,
    unified: bool,
) -> bool {
    const MAX_COORD_M: f64 = 1e6;
    const MAX_PCM: f32 = 1e10;
    const _: () = assert!(BED_CHANNELS <= u32::BITS as usize);
    let Ok(input) = CaptureInput::new(data, count, frames) else {
        return false;
    };
    let mut seen = 0_u32;
    let mut front = [None; 2];
    for slot in 0..count {
        let typ = input.object_type(slot);
        let mut alias = None;
        if typ != 1 {
            let Some(channel) = source_channel(typ) else {
                // Future types are opaque, including their property and PCM.
                continue;
            };
            let bit = 1 << channel;
            if seen & bit != 0 {
                return false;
            }
            seen |= bit;
            // Front L/R and Stereo L/R are distinct records but mix into
            // the same two planes. Both the records and their sums must fit.
            if let Some(other) = front.get_mut(channel % MAX_BED_CHANNELS) {
                alias = other.replace(slot);
            }
        }
        let Ok(prop) = input.property(slot) else {
            return false;
        };
        if typ == 1 && prop.flags & 4 != 0 && prop.xyz.iter().any(|v| v.abs() > MAX_COORD_M) {
            return false;
        }
        // A fresh fixed-stream object cannot inherit a position. Preserve
        // silent births, ordinary position reuse and unified lane policy.
        let limit = if !unified && typ == 1 && prop.flags & 5 == 1 {
            0
        } else {
            MAX_PCM.to_bits()
        };
        // IEEE-754 magnitude bits include infinities and NaNs above the
        // finite limit. This reduction works on unaligned packet slices.
        let (samples, _) = input.pcm_bytes(slot).as_chunks::<4>();
        if samples.iter().fold(false, |bad, &word| {
            bad | ((u32::from_le_bytes(word) & 0x7fff_ffff) > limit)
        }) {
            return false;
        }
        if let Some(other) = alias {
            let (previous, _) = input.pcm_bytes(other).as_chunks::<4>();
            if previous
                .iter()
                .zip(samples)
                .any(|(&a, &b)| (f32::from_le_bytes(a) + f32::from_le_bytes(b)).abs() > MAX_PCM)
            {
                return false;
            }
        }
    }
    true
}

// Copy one borrowed packet into the pooled destination buffer while running the
// same synchronous ingress checks as `valid_binaural_packet` in a single pass
// over incoming PCM bytes. On failure, `dst` is cleared and `false` is returned.
pub(super) fn copy_and_validate_binaural_packet(
    data: &[u8],
    dst: &mut Vec<u8>,
    count: usize,
    frames: usize,
    unified: bool,
) -> bool {
    const MAX_COORD_M: f64 = 1e6;
    const MAX_PCM: f32 = 1e10;
    const _: () = assert!(BED_CHANNELS <= u32::BITS as usize);
    dst.clear();
    let Ok(input) = CaptureInput::new(data, count, frames) else {
        return false;
    };
    let mut seen = 0_u32;
    let mut front = [None; 2];
    let mut limits = [None; MAX_OBJECTS];
    let mut aliases = [None; MAX_OBJECTS];
    for slot in 0..count {
        let typ = input.object_type(slot);
        if typ != 1 {
            let Some(channel) = source_channel(typ) else {
                // Future types are opaque, including their property and PCM.
                continue;
            };
            let bit = 1 << channel;
            if seen & bit != 0 {
                return false;
            }
            seen |= bit;
            // Front L/R and Stereo L/R are distinct records but mix into
            // the same two planes. Both the records and their sums must fit.
            if let Some(other) = front.get_mut(channel % MAX_BED_CHANNELS) {
                aliases[slot] = other.replace(slot);
            }
        }
        let Ok(prop) = input.property(slot) else {
            return false;
        };
        if typ == 1 && prop.flags & 4 != 0 && prop.xyz.iter().any(|v| v.abs() > MAX_COORD_M) {
            return false;
        }
        // A fresh fixed-stream object cannot inherit a position. Preserve
        // silent births, ordinary position reuse and unified lane policy.
        limits[slot] = Some(if !unified && typ == 1 && prop.flags & 5 == 1 {
            0
        } else {
            MAX_PCM.to_bits()
        });
    }
    let header_bytes = count * crate::capture_input::PROPERTY_BYTES;
    let slot_bytes = frames * 4;
    dst.reserve(data.len());
    let spare = &mut dst.spare_capacity_mut()[..data.len()];
    let (hdr_dst, mut pcm_rest) = spare.split_at_mut(header_bytes);
    hdr_dst.write_copy_of_slice(&data[..header_bytes]);
    for slot in 0..count {
        let (dst_slot, rest) = pcm_rest.split_at_mut(slot_bytes);
        pcm_rest = rest;
        let src_pcm = input.pcm_bytes(slot);
        dst_slot.write_copy_of_slice(src_pcm);
        let Some(limit) = limits[slot] else {
            continue;
        };
        let (src_chunks, _) = src_pcm.as_chunks::<4>();
        // IEEE-754 magnitude bits include infinities and NaNs above the
        // finite limit. Validate each 1.9 KB slot while it is hot in L1 cache.
        if src_chunks.iter().fold(false, |bad, &word| {
            bad | ((u32::from_le_bytes(word) & 0x7fff_ffff) > limit)
        }) {
            return false;
        }
        if let Some(other) = aliases[slot] {
            let (previous, _) = input.pcm_bytes(other).as_chunks::<4>();
            if previous
                .iter()
                .zip(src_chunks)
                .any(|(&a, &b)| (f32::from_le_bytes(a) + f32::from_le_bytes(b)).abs() > MAX_PCM)
            {
                return false;
            }
        }
    }
    // SAFETY: `CaptureInput::new` verified `data.len() == header_bytes + count * slot_bytes`.
    // Both `hdr_dst` and every `dst_slot` chunk covering `count * slot_bytes` were written above.
    unsafe {
        dst.set_len(data.len());
    }
    true
}

// Keep the speaker renderers' 7.1.4 planar contract. Route lower corners to
// their horizontal counterparts, and distribute centres at constant power.
fn fold_legacy_bed(
    bed: &mut [f32],
    seen: &mut [bool; MAX_BED_CHANNELS],
    summed: &mut [bool; MAX_BED_CHANNELS],
    n: usize,
) {
    const CORE: usize = BedChannel::BED_714.len();
    const TARGETS: [&[usize]; MAX_BED_CHANNELS - CORE] = [
        &[0],
        &[1],
        &[6],
        &[7],
        &[6, 7], // BFL, BFR, BBL, BBR, BC
        &[0, 2],
        &[1, 2],
        &[8, 9, 10, 11],
        &[8, 9],
        &[10, 11], // PCM centres
    ];
    let (core, extra) = bed.split_at_mut(CORE * n);
    for (i, targets) in TARGETS.into_iter().enumerate() {
        if !seen[CORE + i] {
            continue;
        }
        let gain = match targets.len() {
            1 => 1.,
            2 => std::f32::consts::FRAC_1_SQRT_2,
            _ => 0.5,
        };
        let src = &extra[i * n..(i + 1) * n];
        for &target in targets {
            let dst = &mut core[target * n..(target + 1) * n];
            for (sample, value) in dst.iter_mut().zip(src) {
                *sample += value * gain;
            }
            seen[target] = true;
            summed[target] = true;
        }
        seen[CORE + i] = false;
    }
}

// Decode buffers are sized on the control thread for the active slot profile.
// Only touched slots need clearing between blocks, including after decode errors.
struct DecodeScratch {
    props: Vec<Property>,
    occupied: Vec<usize>,
    dynamic: Vec<usize>,
    desired: Vec<bool>,
}
impl DecodeScratch {
    fn new(slots: usize) -> Self {
        Self {
            props: vec![Property::default(); slots],
            occupied: Vec::with_capacity(slots),
            dynamic: Vec::with_capacity(slots),
            desired: vec![false; slots],
        }
    }
    fn clear(&mut self) {
        for &slot in &self.occupied {
            self.props[slot] = Property::default();
            self.desired[slot] = false;
        }
        self.occupied.clear();
        self.dynamic.clear();
    }
}

struct CompactScratch {
    keys: Vec<ObjectKey>,
    newcomers: Vec<ObjectKey>,
    previous: Vec<Option<ObjectKey>>,
    assignments: [usize; COMPACT_OBJECTS],
}
impl CompactScratch {
    fn new() -> Self {
        Self {
            keys: Vec::with_capacity(COMPACT_OBJECTS),
            newcomers: Vec::with_capacity(COMPACT_OBJECTS),
            previous: vec![None; COMPACT_OBJECTS],
            assignments: [0; COMPACT_OBJECTS],
        }
    }
}

pub(super) struct SceneIngest {
    pub(super) n: usize,
    pub(super) apply_gain: bool,
    pub(super) states: Vec<State>,
    pub(super) compact: Option<(CompactStorage, Receiver<PreparedLane>, Arc<AtomicU64>)>,
    pub(super) source_leases: [u64; crate::unified_input::LANES],
    pub(super) last: Option<u64>,
    pub(super) discontinuities: AtomicU64,
    pub(super) resync_count: AtomicU64,
    pub(super) last_block_discontinuity: BlockDiscontinuity,
    pub(super) pcm: Vec<f32>,
    pub(super) bed: Vec<f32>,
    pub(super) mapping: Mapping,
    pub(super) decode_ns: u64,
    pub(super) metadata_ns: u64,
    pub(super) dsp_ns: u64,
    pub(super) unified_tap_ids: Option<Box<UnifiedTapIds>>,
    pub(super) object_tap_truncated_records: u64,
    pub(super) object_tap_truncated_blocks: u64,
    pub(super) extended_bed: bool,
    scratch: DecodeScratch,
    compact_scratch: Option<Box<CompactScratch>>,
}
pub(super) struct DecodedBlock<'a> {
    pub(super) dynamic: &'a [usize],
    pub(super) desired: &'a [bool],
    pub(super) lane_counts: &'a [Option<usize>],
    pub(super) seen_bed: [bool; MAX_BED_CHANNELS],
    pub(super) discontinuity: BlockDiscontinuity,
    pub(super) pcm_validated: bool,
}
impl SceneIngest {
    pub(super) fn new(n: u32, apply_gain: bool, allocate_legacy_storage: bool) -> Self {
        let slots = if allocate_legacy_storage {
            SLOTS
        } else {
            COMPACT_SLOTS
        };
        Self {
            n: n as usize,
            apply_gain,
            states: vec![State::default(); slots],
            compact: None,
            source_leases: [0; crate::unified_input::LANES],
            last: None,
            discontinuities: AtomicU64::new(0),
            resync_count: AtomicU64::new(0),
            last_block_discontinuity: BlockDiscontinuity::default(),
            pcm: if allocate_legacy_storage {
                vec![0.; SLOTS * n as usize]
            } else {
                Vec::new()
            },
            bed: if allocate_legacy_storage {
                vec![0.; MAX_BED_CHANNELS * n as usize]
            } else {
                Vec::new()
            },
            mapping: Mapping::default(),
            decode_ns: 0,
            metadata_ns: 0,
            dsp_ns: 0,
            unified_tap_ids: None,
            object_tap_truncated_records: 0,
            object_tap_truncated_blocks: 0,
            extended_bed: false,
            scratch: DecodeScratch::new(slots),
            compact_scratch: None,
        }
    }
    pub(super) fn enable_unified(&mut self) {
        self.states.resize(RENDER_SLOTS, State::default());
        self.pcm.resize(RENDER_SLOTS * self.n, 0.);
        self.scratch = DecodeScratch::new(RENDER_SLOTS);
        self.unified_tap_ids = Some(Box::new(UnifiedTapIds {
            slots: [TapSlot::default(); SLOTS],
            lookup: vec![None; RENDER_SLOTS],
        }));
    }
    pub(super) fn enable_compact(
        &mut self,
        prepared: Receiver<PreparedLane>,
        object_budget_drops: Arc<AtomicU64>,
    ) {
        self.compact = Some((CompactStorage::new(self.n), prepared, object_budget_drops));
        self.compact_scratch = Some(Box::new(CompactScratch::new()));
        self.unified_tap_ids = Some(Box::new(UnifiedTapIds {
            slots: [TapSlot::default(); SLOTS],
            lookup: vec![None; COMPACT_SLOTS],
        }));
    }
    pub(super) fn mapping(mut self) -> Mapping {
        self.mapping.retires += self.states.iter().filter(|s| s.present).count() as u64;
        self.mapping.discontinuities = self.discontinuities.load(Ordering::Relaxed);
        self.mapping.resync_count = self.resync_count.load(Ordering::Relaxed);
        self.mapping
    }
    pub(super) fn block<'a>(
        compact: Option<&'a CompactStorage>,
        pcm: &'a [f32],
        n: usize,
        slot: usize,
    ) -> &'a [f32] {
        if let Some(storage) = compact {
            if slot < COMPACT_OBJECTS {
                return storage.dynamic_pcm(slot);
            }
            let lane = (slot - COMPACT_OBJECTS) / BED_CHANNELS;
            let channel = (slot - COMPACT_OBJECTS) % BED_CHANNELS;
            let (kind, index) = compact_lane(lane);
            return storage
                .lane(kind, index)
                .map_or(&[], |samples| &samples[channel * n..(channel + 1) * n]);
        }
        &pcm[slot * n..(slot + 1) * n]
    }

    pub(super) fn bed_samples(&self) -> &[f32] {
        self.compact
            .as_ref()
            .map_or(&self.bed, |(storage, _, _)| storage.bed_mix())
    }
    pub(super) fn decode_sources<'a>(
        &mut self,
        seq: u64,
        sources: &[(usize, usize, &[u8], u64)],
        object_tap: Option<&mut telemetry::Producer>,
        unified: bool,
        upmixed_bed: Option<&[f32]>,
        pre_validated: bool,
        render: impl FnOnce(&Self, DecodedBlock<'_>) -> Result<&'a mut [f32], String>,
    ) -> Result<&'a mut [f32], String> {
        let begin = Instant::now();
        let skip_pcm_scan = pre_validated && !self.apply_gain;
        let seq_discontinuity = self
            .last
            .is_some_and(|last| last.checked_add(1) != Some(seq));
        let mut any_lane_discontinuity = false;
        let mut pcm_lane_discontinuity = false;
        let mut accepted_lanes = 0u16;
        let mut discontinuous_lanes = 0u16;
        // A stale lease can arrive in the same batch as its replacement.
        // Retain only the newest generation before reserving compact slots.
        let mut latest = self.source_leases;
        for &(lane, _, _, lease) in sources {
            if lane >= crate::unified_input::LANES || (!unified && lane != 0) {
                return err("Invalid input lane");
            }
            latest[lane] = latest[lane].max(unpack_source_lease(lease).0);
        }
        let mut supplied_lanes = 0u16;
        for &(lane, objects, _, lease) in sources {
            if unpack_source_lease(lease).0 < latest[lane] {
                continue;
            }
            if supplied_lanes & (1 << lane) != 0 {
                return err("Invalid or duplicate input lane");
            }
            if lane >= crate::unified_input::PCM && objects > PCM_CHANNELS {
                return err("PCM input exceeds its channel budget");
            }
            supplied_lanes |= 1 << lane;
        }
        self.scratch.clear();
        if let Some((storage, prepared, budget_drops)) = &mut self.compact {
            for buffer in prepared.try_iter() {
                storage
                    .install_lane(buffer)
                    .map_err(|_| "Invalid prepared slot")?;
            }
            let scratch = self
                .compact_scratch
                .as_deref_mut()
                .ok_or("Missing compact scratch")?;
            let keys = &mut scratch.keys;
            let newcomers = &mut scratch.newcomers;
            keys.clear();
            newcomers.clear();
            let mut new_count = 0;
            let mut seen_lanes = 0u32;
            for &(lane, objects, data, raw_lease) in sources {
                let (source_lease, _) = unpack_source_lease(raw_lease);
                if lane >= crate::unified_input::PCM || source_lease < latest[lane] {
                    continue;
                }
                seen_lanes |= 1 << lane;
                let input = CaptureInput::new(data, objects, self.n).map_err(str::to_string)?;
                for local_slot in 0..objects {
                    if input.object_type(local_slot) != 1 {
                        continue;
                    }
                    let key = ObjectKey {
                        lane,
                        source_slot: local_slot,
                        generation: source_lease,
                    };
                    if storage.slot(key).is_some() {
                        keys.push(key);
                    } else {
                        if new_count < COMPACT_OBJECTS {
                            newcomers.push(key);
                        }
                        new_count += 1;
                    }
                }
            }
            let accepted = new_count.min(COMPACT_OBJECTS - keys.len());
            if accepted != new_count {
                budget_drops.fetch_add((new_count - accepted) as u64, Ordering::Relaxed);
            }
            keys.extend_from_slice(&newcomers[..accepted]);
            let previous = &mut scratch.previous;
            // Preserve metadata for a lane missing this block when space permits.
            for (slot, old) in previous.iter_mut().enumerate() {
                *old = storage.object(slot);
                if let Some(key) = *old
                    && seen_lanes & (1 << key.lane) == 0
                    && self.states[slot].present
                    && keys.len() < COMPACT_OBJECTS
                {
                    keys.push(key);
                }
            }
            storage
                .reconcile_objects(keys, &mut scratch.assignments)
                .map_err(|e| format!("{e:?}"))?;
            for (slot, &old) in previous.iter().enumerate() {
                if storage.object(slot) != old {
                    let state = &mut self.states[slot];
                    self.mapping.retires += u64::from(state.present);
                    state.present = false;
                    state.position = None;
                }
            }
        }
        let DecodeScratch {
            props,
            occupied,
            dynamic,
            desired,
        } = &mut self.scratch;
        let mut lane_counts = [None; crate::unified_input::LANES];
        let tap_active = object_tap.as_ref().is_some_and(|tap| tap.active());
        for &(lane, objects, data, raw_lease) in sources {
            let (source_lease, source_discontinuity) = unpack_source_lease(raw_lease);
            if source_lease < latest[lane] {
                continue;
            }
            let lane_bit = 1u16 << lane;
            accepted_lanes |= lane_bit;
            let mut lane_discontinuity = source_discontinuity;
            if source_lease > self.source_leases[lane] {
                if unified && self.source_leases[lane] != 0 {
                    lane_discontinuity = true;
                }
                let (start, slots) = if self.compact.is_some() {
                    (COMPACT_OBJECTS + BED_CHANNELS * lane, BED_CHANNELS)
                } else {
                    (
                        source_slot(lane, 0),
                        if lane < crate::unified_input::PCM {
                            SLOTS
                        } else {
                            PCM_CHANNELS
                        },
                    )
                };
                for state in &mut self.states[start..start + slots] {
                    self.mapping.retires += u64::from(state.present);
                    state.present = false;
                    state.position = None;
                }
                self.source_leases[lane] = source_lease;
            }
            if lane_discontinuity {
                any_lane_discontinuity = true;
                discontinuous_lanes |= lane_bit;
                if lane == crate::unified_input::PCM {
                    pcm_lane_discontinuity = true;
                }
            }
            if lane == crate::unified_input::PCM && upmixed_bed.is_some() && !tap_active {
                continue;
            }
            let input = CaptureInput::new(data, objects, self.n).map_err(str::to_string)?;
            lane_counts[lane] = Some(objects);
            for local_slot in 0..objects {
                let typ = input.object_type(local_slot);
                let channel = source_channel(typ);
                if typ != 1 && channel.is_none() {
                    self.mapping.unknown += 1;
                    continue;
                }
                let prop = input.property(local_slot).map_err(str::to_string)?;
                let slot = if let Some((storage, _, _)) = &self.compact {
                    if let Some(channel) = channel {
                        COMPACT_OBJECTS + BED_CHANNELS * lane + channel
                    } else {
                        if lane >= crate::unified_input::PCM {
                            continue;
                        }
                        let Some(slot) = storage.slot(ObjectKey {
                            lane,
                            source_slot: local_slot,
                            generation: source_lease,
                        }) else {
                            continue;
                        };
                        slot
                    }
                } else {
                    source_slot(lane, local_slot)
                };
                if props[slot].typ != 0 {
                    return err("Duplicate input slot");
                }
                props[slot] = prop;
                occupied.push(slot);
                let dest = if let Some((storage, _, _)) = &mut self.compact {
                    if slot < COMPACT_OBJECTS {
                        storage.dynamic_pcm_mut(slot)
                    } else {
                        let channel = (slot - COMPACT_OBJECTS) % BED_CHANNELS;
                        let (kind, index) = compact_lane(lane);
                        let buffer = storage
                            .lane_mut(kind, index)
                            .ok_or("Compact lane is not prepared")?;
                        &mut buffer[channel * self.n..(channel + 1) * self.n]
                    }
                } else {
                    &mut self.pcm[slot * self.n..(slot + 1) * self.n]
                };
                if skip_pcm_scan {
                    let (chunks, _) = input.pcm_bytes(local_slot).as_chunks::<4>();
                    for (dst, &bytes) in dest.iter_mut().zip(chunks) {
                        *dst = f32::from_le_bytes(bytes);
                    }
                } else {
                    for (dst, bytes) in dest
                        .iter_mut()
                        .zip(input.pcm_bytes(local_slot).chunks_exact(4))
                    {
                        let sample = f32::from_le_bytes(bytes.try_into().unwrap());
                        *dst = if self.apply_gain {
                            sample * prop.gain
                        } else {
                            sample
                        };
                        if !dst.is_finite() {
                            return err("Nonfinite PCM");
                        }
                    }
                }
                if lane_discontinuity && !seq_discontinuity {
                    let fade = self.n.min(64);
                    for (i, sample) in dest[..fade].iter_mut().enumerate() {
                        *sample *= i as f32 / fade as f32;
                    }
                }
            }
        }
        self.decode_ns = begin.elapsed().as_nanos() as u64;
        let meta_begin = Instant::now();
        let mut seen_bed = [false; MAX_BED_CHANNELS];
        let mut summed_bed = [false; MAX_BED_CHANNELS];
        let mut lane_bed = [[false; BED_CHANNELS]; crate::unified_input::LANES];
        if let Some((storage, _, _)) = &mut self.compact {
            storage.bed_mix_mut().fill(0.);
        } else {
            self.bed.fill(0.);
        }
        for &slot in occupied.iter() {
            let prop = props[slot];
            let Property { typ, .. } = prop;
            let state = &mut self.states[slot];
            let (created, retired, updated) = state.observe(prop);
            self.mapping.creates += u64::from(created);
            self.mapping.retires += u64::from(retired);
            self.mapping.updates += u64::from(updated);
            if typ == 1 {
                if state.position.is_some() {
                    dynamic.push(slot);
                    desired[slot] = true;
                } else {
                    self.mapping.unknown += 1;
                    if !unified
                        && self.pcm[slot * self.n..(slot + 1) * self.n]
                            .iter()
                            .any(|&v| v != 0.)
                    {
                        return err("Unknown position with nonzero PCM");
                    }
                }
            } else {
                let lane = if self.compact.is_some() {
                    (slot - COMPACT_OBJECTS) / BED_CHANNELS
                } else {
                    slot_source(slot).0
                };
                if lane == crate::unified_input::PCM && upmixed_bed.is_some() {
                    continue;
                }
                let Some(channel) = source_channel(typ) else {
                    continue;
                };
                if lane_bed[lane][channel] {
                    return err("Duplicate static type");
                }
                lane_bed[lane][channel] = true;
                // The two trailing source slots are the stereo aliases.
                let index = channel % MAX_BED_CHANNELS;
                let range = index * self.n..(index + 1) * self.n;
                let (src, dst) = if let Some((storage, _, _)) = &mut self.compact {
                    let (kind, lane) = compact_lane(lane);
                    let (source, mix) = storage
                        .lane_and_mix_mut(kind, lane)
                        .ok_or("Compact lane is not prepared")?;
                    (
                        &source[channel * self.n..(channel + 1) * self.n],
                        &mut mix[range],
                    )
                } else {
                    (
                        &self.pcm[slot * self.n..(slot + 1) * self.n],
                        &mut self.bed[range],
                    )
                };
                if seen_bed[index] {
                    for (a, b) in dst.iter_mut().zip(src) {
                        *a += b;
                    }
                    summed_bed[index] = true;
                } else {
                    dst.copy_from_slice(src);
                    seen_bed[index] = true;
                }
            }
        }
        if let Some(bed) = upmixed_bed {
            // The native joint output is already planar in Layout714 order.
            // Validate all samples before mutating the shared bed buffer so
            // non-finite values from an external upmix DLL never propagate.
            for channel in bed.chunks_exact(self.n).take(BedChannel::BED_714.len()) {
                if channel.iter().any(|value| !value.is_finite()) {
                    return err("Nonfinite upmixed PCM");
                }
            }
            // Sum it directly into the shared bed buffer, without making a packet.
            let fade = self.n.min(64);
            for (index, channel) in bed
                .chunks_exact(self.n)
                .enumerate()
                .take(BedChannel::BED_714.len())
            {
                let bed = if let Some((storage, _, _)) = &mut self.compact {
                    storage.bed_mix_mut()
                } else {
                    &mut self.bed
                };
                let dest = &mut bed[index * self.n..(index + 1) * self.n];
                for (i, (sample, value)) in dest.iter_mut().zip(channel).enumerate() {
                    let gain = if pcm_lane_discontinuity && !seq_discontinuity && i < fade {
                        i as f32 / fade as f32
                    } else {
                        1.0
                    };
                    *sample += value * gain;
                }
                seen_bed[index] = true;
                summed_bed[index] = true;
            }
        }
        if upmixed_bed.is_some() {
            accepted_lanes |= 1u16 << crate::unified_input::PCM;
        }
        if !self.extended_bed && seen_bed[BedChannel::BED_714.len()..].iter().any(|&v| v) {
            let mix = if let Some((storage, _, _)) = &mut self.compact {
                storage.bed_mix_mut()
            } else {
                &mut self.bed
            };
            fold_legacy_bed(mix, &mut seen_bed, &mut summed_bed, self.n);
        }
        if skip_pcm_scan {
            const MAX_PCM: f32 = 1e10;
            let mix = self.bed_samples();
            for (index, &summed) in summed_bed.iter().enumerate() {
                if summed && seen_bed[index] {
                    let plane = &mix[index * self.n..(index + 1) * self.n];
                    if !plane.iter().fold(true, |valid, x| {
                        valid & (x.abs().to_bits() <= MAX_PCM.to_bits())
                    }) {
                        return err("Binaural render: NonFiniteInput");
                    }
                }
            }
        }
        self.last_block_discontinuity = BlockDiscontinuity {
            seq_gap: seq_discontinuity,
            accepted_lanes,
            discontinuous_lanes,
        };

        self.metadata_ns = meta_begin.elapsed().as_nanos() as u64;
        let dsp_begin = Instant::now();
        let output = render(
            self,
            DecodedBlock {
                dynamic: &self.scratch.dynamic,
                desired: &self.scratch.desired,
                lane_counts: &lane_counts,
                seen_bed,
                discontinuity: self.last_block_discontinuity,
                pcm_validated: skip_pcm_scan,
            },
        )?;
        self.dsp_ns = dsp_begin.elapsed().as_nanos() as u64;
        if !output.iter().all(|v| v.is_finite()) {
            return err("Nonfinite rendered output");
        }
        if seq_discontinuity {
            self.discontinuities.fetch_add(1, Ordering::Relaxed);
            let fade = self.n.min(64);
            let channels = output.len() / self.n;
            for ch in 0..channels {
                let plane = &mut output[ch * self.n..(ch + 1) * self.n];
                for (i, sample) in plane[..fade].iter_mut().enumerate() {
                    *sample *= i as f32 / fade as f32;
                }
            }
            self.resync_count.fetch_add(1, Ordering::Relaxed);
        } else if any_lane_discontinuity {
            self.discontinuities.fetch_add(1, Ordering::Relaxed);
            self.resync_count.fetch_add(1, Ordering::Relaxed);
        }
        let props = &self.scratch.props;
        let occupied = &self.scratch.occupied;
        let count = occupied.len();
        if let Some(tap) = object_tap.filter(|tap| tap.active() && count != 0 && self.n == 480) {
            if count > SLOTS {
                self.object_tap_truncated_blocks += 1;
                self.object_tap_truncated_records += (count - SLOTS) as u64;
            }
            let count = count.min(SLOTS);
            if let Some(ids) = &mut self.unified_tap_ids {
                ids.assign(&occupied[..count], &self.states);
            }
            tap.publish_custom(|epoch, wire| {
                telemetry::header(wire, b"NSPO", count as u16, epoch, seq);
                for (wire_slot, &slot) in occupied[..count].iter().enumerate() {
                    let s = self.states[slot];
                    let at = 32 + wire_slot * (48 + 480 * 4);
                    let meta = &mut wire[at..at + 48];
                    let (id, generation) =
                        self.unified_tap_ids
                            .as_ref()
                            .map_or((slot, s.generation), |ids| {
                                let id = ids.lookup[slot].unwrap();
                                (id, ids.slots[id].generation)
                            });
                    for (index, value) in [id as u32, s.ident, s.typ, props[slot].flags]
                        .iter()
                        .enumerate()
                    {
                        meta[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
                    }
                    meta[16..24].copy_from_slice(&generation.to_le_bytes());
                    for (i, value) in s.position.unwrap_or([0.; 3]).iter().enumerate() {
                        meta[24 + i * 4..28 + i * 4]
                            .copy_from_slice(&(*value as f32).to_le_bytes());
                    }
                    meta[36..40].copy_from_slice(&(s.position.is_some() as u32).to_le_bytes());
                    meta[40..44].copy_from_slice(&props[slot].gain.to_le_bytes());
                    meta[44..48].copy_from_slice(&(self.apply_gain as u32).to_le_bytes());
                    let pcm = Self::block(
                        self.compact.as_ref().map(|(storage, _, _)| storage),
                        &self.pcm,
                        self.n,
                        slot,
                    );
                    let bytes =
                        unsafe { slice::from_raw_parts(pcm.as_ptr() as *const u8, 480 * 4) };
                    wire[at + 48..at + 48 + 480 * 4].copy_from_slice(bytes);
                }
                32 + count * (48 + 480 * 4)
            });
        }
        for (slot, s) in self.states.iter_mut().enumerate() {
            let missing = if self.compact.is_some() {
                slot >= COMPACT_OBJECTS
                    && lane_counts[(slot - COMPACT_OBJECTS) / BED_CHANNELS].is_some()
                    && props[slot].typ == 0
            } else {
                let (lane, _) = slot_source(slot);
                lane_counts[lane].is_some() && props[slot].typ == 0
            };
            if s.present && (missing || props[slot].flags & 8 != 0) {
                s.present = false;
                s.position = None;
                self.mapping.retires += 1;
            }
        }
        self.last = Some(seq);
        self.mapping.packets += 1;
        self.mapping.frames += self.n as u64;
        self.mapping.max_dynamic = self.mapping.max_dynamic.max(self.scratch.dynamic.len());
        self.mapping.max_static = self
            .mapping
            .max_static
            .max(seen_bed.iter().filter(|v| **v).count());
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(types: &[u32]) -> Vec<u8> {
        let mut data = Vec::new();
        for (slot, &typ) in types.iter().enumerate() {
            for field in [slot as u32 + 1, 480, typ, 5] {
                data.extend(field.to_le_bytes());
            }
            for field in [0.125f32, -0.25, -0.5, 1.] {
                data.extend(field.to_le_bytes());
            }
        }
        for i in 0..types.len() {
            for _ in 0..480 {
                data.extend(((i + 1) as f32 / 128.).to_le_bytes());
            }
        }
        data
    }

    #[test]
    fn binaural_preflight_preserves_wire_limits_and_position_flags() {
        let mut unaligned = vec![0u8];
        unaligned.extend(packet(&[1; MAX_OBJECTS]));
        let data = &mut unaligned[1..];
        let valid = |data: &[u8]| valid_binaural_packet(data, MAX_OBJECTS, 480, false);
        data[16..20].copy_from_slice(&(-1e6_f32).to_le_bytes());
        let at = data.len() - 4;
        for sample in [0., -0., f32::from_bits(1), -1e10, 1e10] {
            data[at..].copy_from_slice(&sample.to_le_bytes());
            assert!(valid(data));
        }
        for sample in [
            1e10_f32.next_up(),
            -1e10_f32.next_up(),
            f32::NAN,
            f32::NEG_INFINITY,
        ] {
            data[at..].copy_from_slice(&sample.to_le_bytes());
            assert!(!valid(data));
        }
        data[at..].fill(0);
        data[20..24].copy_from_slice(&1e6_f32.next_up().to_le_bytes());
        assert!(!valid(data));
        data[12..16].fill(0); // No position update, large unused values are legal.
        assert!(valid(data));
        data[28..32].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(!valid(data));

        let mut fresh = packet(&[1]);
        fresh[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert!(!valid_binaural_packet(&fresh, 1, 480, false));
        assert!(valid_binaural_packet(&fresh, 1, 480, true));
        fresh[32..].fill(0);
        assert!(valid_binaural_packet(&fresh, 1, 480, false));
    }

    fn unified(compact: bool) -> SceneIngest {
        let mut ingest = SceneIngest::new(480, false, !compact);
        ingest.extended_bed = true;
        if compact {
            let (_, prepared) = mpsc::channel();
            ingest.enable_compact(prepared, Arc::new(AtomicU64::new(0)));
        } else {
            ingest.enable_unified();
        }
        ingest
    }

    #[test]
    fn spatial_and_pcm_keep_distinct_planes_and_aliases_on_the_raw_tap() {
        let mut native = (1..=19).map(|i| 1u32 << i).collect::<Vec<_>>();
        native.extend([0, 3, 1 << 20, 1 << 31]); // reserved and composite values
        let pcm = [
            0x4d50_0001,
            0x4d50_0002,
            0x4d50_0003,
            0x4d50_0004,
            0x4d50_0005,
        ];
        let mut a = packet(&native);
        // Unknown types may not use the current XYZ/gain fields. Ignore the
        // entire record without interpreting those fields or its PCM.
        a[19 * 32 + 16..19 * 32 + 20].copy_from_slice(&f32::NAN.to_le_bytes());
        let unknown_pcm = native.len() * 32 + 19 * 480 * 4;
        a[unknown_pcm..unknown_pcm + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        let b = packet(&pcm);
        assert!(valid_binaural_packet(&a, native.len(), 480, true));
        assert!(valid_binaural_packet(&b, pcm.len(), 480, true));
        let mut output = vec![0.; 960];
        for compact in [false, true] {
            let mut ingest = unified(compact);
            let control = telemetry::Control::objects(true);
            assert!(control.enable(true));
            let mut tap = control.producer();
            ingest
                .decode_sources(
                    0,
                    &[
                        (0, native.len(), &a, 1),
                        (crate::unified_input::PCM, pcm.len(), &b, 1),
                    ],
                    Some(&mut tap),
                    true,
                    None,
                    false,
                    |input, block| {
                        assert_eq!(block.seen_bed, [true; 22]);
                        assert!(block.dynamic.is_empty());
                        for (i, plane) in input.bed_samples().chunks_exact(480).enumerate() {
                            let amplitude = match i {
                                0 => 1 + 18,
                                1 => 2 + 19,
                                2..=16 => i + 1,
                                _ => i - 16,
                            } as f32
                                / 128.;
                            assert!(plane.iter().all(|&x| x == amplitude), "channel {i}");
                        }
                        Ok(&mut output)
                    },
                )
                .unwrap();
            assert_eq!(ingest.mapping.unknown, 4);
            assert_eq!(ingest.mapping.max_static, 22);
            let mut wire = vec![0; telemetry::OBJECT_SIZE];
            assert_eq!(control.read(&mut wire), 32 + 24 * (48 + 480 * 4));
            assert_eq!(u16::from_le_bytes(wire[6..8].try_into().unwrap()), 24);
            for (i, &typ) in native[..19].iter().chain(&pcm).enumerate() {
                let offset = 32 + i * (48 + 480 * 4);
                assert_eq!(
                    u32::from_le_bytes(wire[offset + 8..offset + 12].try_into().unwrap()),
                    typ
                );
                let sample = f32::from_le_bytes(wire[offset + 48..offset + 52].try_into().unwrap());
                assert_eq!(sample, (i % 19 + 1) as f32 / 128.);
            }
            let unknown = packet(&[0x8000_0000]);
            ingest
                .decode_sources(
                    1,
                    &[(0, 1, &unknown, 1)],
                    None,
                    true,
                    None,
                    false,
                    |input, block| {
                        assert!(!block.seen_bed.iter().any(|&v| v));
                        assert!(input.bed_samples().iter().all(|&v| v == 0.));
                        Ok(&mut output)
                    },
                )
                .unwrap();
            let next = packet(&[131072]);
            ingest
                .decode_sources(
                    2,
                    &[(0, 1, &next, 1)],
                    None,
                    true,
                    None,
                    false,
                    |input, block| {
                        assert!(block.seen_bed[16]);
                        assert_eq!(input.bed_samples()[16 * 480], 1. / 128.);
                        Ok(&mut output)
                    },
                )
                .unwrap();
        }
    }

    #[test]
    fn unknown_replacement_retires_dynamic_identity_without_reusing_its_position() {
        for compact in [false, true] {
            let mut ingest = unified(compact);
            let active = packet(&[1]);
            let unknown = packet(&[0x8000_0000]);
            let mut no_position = active.clone();
            no_position[12..16].fill(0);
            let mut output = vec![0.; 960];
            for (seq, bytes) in [&active, &unknown, &no_position, &active]
                .into_iter()
                .enumerate()
            {
                ingest
                    .decode_sources(
                        seq as u64,
                        &[(0, 1, bytes, 1)],
                        None,
                        true,
                        None,
                        false,
                        |input, block| {
                            if seq == 0 || seq == 3 {
                                assert_eq!(block.dynamic, &[0]);
                                assert_eq!(input.states[0].position, Some([0.125, -0.25, -0.5]));
                            } else {
                                assert!(block.dynamic.is_empty());
                            }
                            Ok(&mut output)
                        },
                    )
                    .unwrap();
            }
            assert_eq!(ingest.mapping.packets, 4);
            assert_eq!(ingest.mapping.retires, 2);
        }
    }

    #[test]
    fn copy_and_validate_matches_preflight_and_clears_dst_on_failure() {
        let mut unaligned = vec![0u8];
        unaligned.extend(packet(&[1; MAX_OBJECTS]));
        let data = &mut unaligned[1..];
        let mut dst = Vec::with_capacity(data.len());

        // Valid 160-object packet copies verbatim.
        data[16..20].copy_from_slice(&(-1e6_f32).to_le_bytes());
        let at = data.len() - 4;
        for sample in [0., -0., f32::from_bits(1), -1e10, 1e10] {
            data[at..].copy_from_slice(&sample.to_le_bytes());
            dst.extend_from_slice(&[0xaa; 16]);
            assert!(copy_and_validate_binaural_packet(
                data,
                &mut dst,
                MAX_OBJECTS,
                480,
                false
            ));
            assert_eq!(dst.as_slice(), data);
        }

        // Invalid PCM samples fail and leave dst empty.
        for sample in [
            1e10_f32.next_up(),
            -1e10_f32.next_up(),
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            data[at..].copy_from_slice(&sample.to_le_bytes());
            dst.extend_from_slice(&[0xbb; 32]);
            assert!(!copy_and_validate_binaural_packet(
                data,
                &mut dst,
                MAX_OBJECTS,
                480,
                false
            ));
            assert!(dst.is_empty());
        }

        // Invalid coordinate (> MAX_COORD_M) and NaN gain fail and clear dst.
        data[at..].fill(0);
        data[20..24].copy_from_slice(&1e6_f32.next_up().to_le_bytes());
        assert!(!copy_and_validate_binaural_packet(
            data,
            &mut dst,
            MAX_OBJECTS,
            480,
            false
        ));
        assert!(dst.is_empty());
        data[12..16].fill(0);
        assert!(copy_and_validate_binaural_packet(
            data,
            &mut dst,
            MAX_OBJECTS,
            480,
            false
        ));
        assert_eq!(dst.as_slice(), data);
        data[28..32].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(!copy_and_validate_binaural_packet(
            data,
            &mut dst,
            MAX_OBJECTS,
            480,
            false
        ));
        assert!(dst.is_empty());

        // Duplicate bed channel is rejected.
        let dup_bed = packet(&[2, 2]);
        assert!(!copy_and_validate_binaural_packet(
            &dup_bed, &mut dst, 2, 480, true
        ));
        assert!(dst.is_empty());

        // Fresh non-unified dynamic object with nonzero PCM is rejected.
        let mut fresh = packet(&[1]);
        fresh[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert!(!copy_and_validate_binaural_packet(
            &fresh, &mut dst, 1, 480, false
        ));
        assert!(dst.is_empty());
        assert!(copy_and_validate_binaural_packet(
            &fresh, &mut dst, 1, 480, true
        ));
        assert_eq!(dst, fresh);

        // Aliased FrontLeft (2) + StereoLeft (262_144) sum overflow is rejected.
        let mut aliased = packet(&[2, 262_144]);
        let pcm0 = 2 * 32;
        let pcm1 = 2 * 32 + 480 * 4;
        aliased[pcm0..pcm0 + 4].copy_from_slice(&6e9_f32.to_le_bytes());
        aliased[pcm1..pcm1 + 4].copy_from_slice(&6e9_f32.to_le_bytes());
        assert!(!copy_and_validate_binaural_packet(
            &aliased, &mut dst, 2, 480, true
        ));
        assert!(dst.is_empty());
        aliased[pcm1..pcm1 + 4].copy_from_slice(&4e9_f32.to_le_bytes());
        assert!(copy_and_validate_binaural_packet(
            &aliased, &mut dst, 2, 480, true
        ));
        assert_eq!(dst, aliased);

        // Opaque/unknown object type bytes are copied verbatim without checking PCM.
        let mut opaque = packet(&[0x8000_0000]);
        opaque[16..20].copy_from_slice(&f32::NAN.to_le_bytes());
        opaque[32..36].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(copy_and_validate_binaural_packet(
            &opaque, &mut dst, 1, 480, true
        ));
        assert_eq!(dst, opaque);
    }

    #[test]
    fn pre_validated_decode_rejects_summed_bed_and_upmix_overflow_only() {
        let mut lane0 = packet(&[2]);
        let mut lane1 = packet(&[2]);
        lane0[32..36].copy_from_slice(&6e9_f32.to_le_bytes());
        lane1[32..36].copy_from_slice(&6e9_f32.to_le_bytes());
        let mut dst = Vec::new();
        assert!(copy_and_validate_binaural_packet(
            &lane0, &mut dst, 1, 480, true
        ));
        assert!(copy_and_validate_binaural_packet(
            &lane1, &mut dst, 1, 480, true
        ));

        // Multi-lane bed sum (6e9 + 6e9 = 1.2e10 > MAX_PCM) must be rejected.
        let mut output = vec![0.0_f32; 960];
        for compact in [false, true] {
            let mut ingest = unified(compact);
            let err = ingest
                .decode_sources(
                    0,
                    &[(0, 1, &lane0, 1), (1, 1, &lane1, 1)],
                    None,
                    true,
                    None,
                    true,
                    |_, _| Ok(&mut output),
                )
                .unwrap_err();
            assert!(err.contains("NonFiniteInput"), "unexpected error: {err}");
        }

        // Upmixed bed exceeding MAX_PCM must be rejected when pre_validated=true,
        // and non-finite upmixed bed must still fail before mutating the bed mix.
        let mut ingest = unified(false);
        let mut upmix_overflow = vec![0.0_f32; BedChannel::BED_714.len() * 480];
        upmix_overflow[0] = 1e10_f32.next_up();
        let err = ingest
            .decode_sources(
                0,
                &[(0, 1, &lane0, 1)],
                None,
                true,
                Some(&upmix_overflow),
                true,
                |_, _| Ok(&mut output),
            )
            .unwrap_err();
        assert!(err.contains("NonFiniteInput"), "unexpected error: {err}");

        let mut upmix_nan = vec![0.0_f32; BedChannel::BED_714.len() * 480];
        upmix_nan[0] = f32::NAN;
        let err = ingest
            .decode_sources(
                1,
                &[(0, 1, &lane0, 1)],
                None,
                true,
                Some(&upmix_nan),
                true,
                |_, _| Ok(&mut output),
            )
            .unwrap_err();
        assert!(
            err.contains("Nonfinite upmixed PCM"),
            "unexpected error: {err}"
        );

        // Single-source bed channel with pre_validated=true skips per-sample scan.
        let mut single_over = packet(&[2]);
        single_over[32..36].copy_from_slice(&1e10_f32.next_up().to_le_bytes());
        let mut ingest = unified(false);
        ingest
            .decode_sources(
                2,
                &[(0, 1, &single_over, 1)],
                None,
                true,
                None,
                true,
                |_, block| {
                    assert!(block.pcm_validated);
                    assert!(block.seen_bed[0]);
                    Ok(&mut output)
                },
            )
            .unwrap();
    }
}
