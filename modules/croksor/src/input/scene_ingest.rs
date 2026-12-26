//! One decoder and slot lifecycle for OLR and the headphone renderer.
use super::*;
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
}
pub(super) struct DecodedBlock<'a> {
    pub(super) dynamic: &'a [usize],
    pub(super) desired: &'a [bool],
    pub(super) lane_counts: &'a [Option<usize>],
    pub(super) seen_bed: [bool; 12],
    pub(super) discontinuity: BlockDiscontinuity,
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
                vec![0.; 12 * n as usize]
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
        }
    }
    pub(super) fn enable_unified(&mut self) {
        self.states.resize(RENDER_SLOTS, State::default());
        self.pcm.resize(RENDER_SLOTS * self.n, 0.);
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
            let (lane, channel) = ((slot - COMPACT_OBJECTS) / 12, (slot - COMPACT_OBJECTS) % 12);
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
    pub(super) fn decode_sources<'a, const SLOT_CAPACITY: usize>(
        &mut self,
        seq: u64,
        sources: &[(usize, usize, &[u8], u64)],
        object_tap: Option<&mut telemetry::Producer>,
        unified: bool,
        upmixed_bed: Option<&[f32]>,
        render: impl FnOnce(&Self, DecodedBlock<'_>) -> Result<&'a mut [f32], String>,
    ) -> Result<&'a mut [f32], String> {
        let begin = Instant::now();
        let seq_discontinuity = self
            .last
            .is_some_and(|last| last.checked_add(1) != Some(seq));
        let mut any_lane_discontinuity = false;
        let mut pcm_lane_discontinuity = false;
        let mut accepted_lanes = 0u16;
        let mut discontinuous_lanes = 0u16;
        let mut compact_source = [[0u8; SLOTS]; crate::unified_input::PCM];
        if let Some((storage, prepared, budget_drops)) = &mut self.compact {
            for buffer in prepared.try_iter() {
                storage
                    .install_lane(buffer)
                    .map_err(|_| "Invalid prepared slot")?;
            }
            const EMPTY: ObjectKey = ObjectKey {
                lane: 0,
                source_slot: 0,
                generation: 0,
            };
            let mut keys = [EMPTY; COMPACT_OBJECTS];
            let mut newcomers = [EMPTY; COMPACT_OBJECTS];
            let mut surviving = 0;
            let mut new_count = 0;
            let mut seen_lanes = 0u32;
            let mut assignments = [0; COMPACT_OBJECTS];
            for &(lane, objects, data, raw_lease) in sources {
                let (source_lease, _) = unpack_source_lease(raw_lease);
                if lane >= crate::unified_input::PCM || source_lease < self.source_leases[lane] {
                    continue;
                }
                seen_lanes |= 1 << lane;
                let input = CaptureInput::new(data, objects, self.n).map_err(str::to_string)?;
                for local_slot in 0..objects {
                    let prop = input.property(local_slot).map_err(str::to_string)?;
                    if prop.typ != 1 {
                        continue;
                    }
                    let key = ObjectKey {
                        lane,
                        source_slot: local_slot,
                        generation: source_lease,
                    };
                    if storage.slot(key).is_some() {
                        keys[surviving] = key;
                        surviving += 1;
                    } else {
                        if new_count < COMPACT_OBJECTS {
                            newcomers[new_count] = key;
                        }
                        new_count += 1;
                    }
                }
            }
            let accepted = new_count.min(COMPACT_OBJECTS - surviving);
            if accepted != new_count {
                budget_drops.fetch_add((new_count - accepted) as u64, Ordering::Relaxed);
            }
            keys[surviving..surviving + accepted].copy_from_slice(&newcomers[..accepted]);
            let supplied = surviving + accepted;
            let mut count = supplied;
            let previous: [_; COMPACT_OBJECTS] = std::array::from_fn(|slot| storage.object(slot));
            // Preserve metadata for a lane missing this block when space permits.
            for key in previous.iter().flatten() {
                let slot = storage.slot(*key).unwrap();
                if seen_lanes & (1 << key.lane) == 0
                    && self.states[slot].present
                    && count < COMPACT_OBJECTS
                {
                    keys[count] = *key;
                    count += 1;
                }
            }
            storage
                .reconcile_objects(&keys[..count], &mut assignments)
                .map_err(|e| format!("{e:?}"))?;
            for (key, slot) in keys[..supplied].iter().zip(assignments) {
                compact_source[key.lane][key.source_slot] = (slot + 1) as u8;
            }
            for (slot, old) in previous.into_iter().enumerate() {
                if storage.object(slot) != old {
                    let state = &mut self.states[slot];
                    self.mapping.retires += u64::from(state.present);
                    state.present = false;
                    state.position = None;
                }
            }
        }
        let mut props = [Property::default(); SLOT_CAPACITY];
        let mut occupied = [0usize; SLOT_CAPACITY];
        let mut lane_counts = [None; crate::unified_input::LANES];
        let mut count = 0;
        let tap_active = object_tap.as_ref().is_some_and(|tap| tap.active());
        for &(lane, objects, data, raw_lease) in sources {
            let (source_lease, source_discontinuity) = unpack_source_lease(raw_lease);
            if source_lease < self.source_leases[lane] {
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
                    (COMPACT_OBJECTS + 12 * lane, 12)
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
            if lane >= crate::unified_input::PCM && objects > PCM_CHANNELS {
                return err("PCM input exceeds its 12-channel budget");
            }
            lane_counts[lane] = Some(objects);
            for local_slot in 0..objects {
                let prop = input.property(local_slot).map_err(str::to_string)?;
                if prop.typ != 1 && !BED_TYPES.contains(&prop.typ) {
                    return err("Unsupported static type");
                }
                let slot = if self.compact.is_some() {
                    if prop.typ == 1 {
                        if lane >= crate::unified_input::PCM {
                            continue;
                        }
                        let Some(slot) = compact_source[lane]
                            .get(local_slot)
                            .copied()
                            .and_then(|slot| slot.checked_sub(1))
                        else {
                            continue;
                        };
                        usize::from(slot)
                    } else {
                        let channel = BED_TYPES.iter().position(|&t| t == prop.typ).unwrap();
                        COMPACT_OBJECTS + 12 * lane + channel
                    }
                } else {
                    source_slot(lane, local_slot)
                };
                if props[slot].typ != 0 {
                    return err("Duplicate input slot");
                }
                props[slot] = prop;
                occupied[count] = slot;
                count += 1;
                let dest = if let Some((storage, _, _)) = &mut self.compact {
                    if slot < COMPACT_OBJECTS {
                        storage.dynamic_pcm_mut(slot)
                    } else {
                        let channel = (slot - COMPACT_OBJECTS) % 12;
                        let (kind, index) = compact_lane(lane);
                        let buffer = storage
                            .lane_mut(kind, index)
                            .ok_or("Compact lane is not prepared")?;
                        &mut buffer[channel * self.n..(channel + 1) * self.n]
                    }
                } else {
                    &mut self.pcm[slot * self.n..(slot + 1) * self.n]
                };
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
        let mut dynamic = [0usize; SLOT_CAPACITY];
        let mut desired = [false; SLOT_CAPACITY];
        let mut num_dynamic = 0;
        let mut seen_bed = [false; 12];
        let mut lane_bed = [[false; 12]; crate::unified_input::LANES];
        if let Some((storage, _, _)) = &mut self.compact {
            storage.bed_mix_mut().fill(0.);
        } else {
            self.bed.fill(0.);
        }
        for &slot in &occupied[..count] {
            let prop = props[slot];
            let Property { typ, .. } = prop;
            let state = &mut self.states[slot];
            let (created, retired, updated) = state.observe(prop);
            self.mapping.creates += u64::from(created);
            self.mapping.retires += u64::from(retired);
            self.mapping.updates += u64::from(updated);
            if typ == 1 {
                if state.position.is_some() {
                    dynamic[num_dynamic] = slot;
                    desired[slot] = true;
                    num_dynamic += 1;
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
                    (slot - COMPACT_OBJECTS) / 12
                } else {
                    slot_source(slot).0
                };
                if lane == crate::unified_input::PCM && upmixed_bed.is_some() {
                    continue;
                }
                let index = BED_TYPES.iter().position(|&t| t == typ).unwrap();
                if lane_bed[lane][index] {
                    return err("Duplicate static type");
                }
                lane_bed[lane][index] = true;
                let range = index * self.n..(index + 1) * self.n;
                let (src, dst) = if let Some((storage, _, _)) = &mut self.compact {
                    let (kind, lane) = compact_lane(lane);
                    let (source, mix) = storage
                        .lane_and_mix_mut(kind, lane)
                        .ok_or("Compact lane is not prepared")?;
                    (&source[range.clone()], &mut mix[range])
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
                } else {
                    dst.copy_from_slice(src);
                    seen_bed[index] = true;
                }
            }
        }
        if let Some(bed) = upmixed_bed {
            // The native joint output is already planar in BED_TYPES order.
            // Validate all samples before mutating the shared bed buffer so
            // non-finite values from an external upmix DLL never propagate.
            for channel in bed.chunks_exact(self.n).take(BED_TYPES.len()) {
                if channel.iter().any(|value| !value.is_finite()) {
                    return err("Nonfinite upmixed PCM");
                }
            }
            // Sum it directly into the shared bed buffer, without making a packet.
            let fade = self.n.min(64);
            for (index, channel) in bed.chunks_exact(self.n).enumerate().take(BED_TYPES.len()) {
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
            }
        }
        if upmixed_bed.is_some() {
            accepted_lanes |= 1u16 << crate::unified_input::PCM;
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
                dynamic: &dynamic[..num_dynamic],
                desired: &desired,
                lane_counts: &lane_counts,
                seen_bed,
                discontinuity: self.last_block_discontinuity,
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
                    && lane_counts[(slot - COMPACT_OBJECTS) / 12].is_some()
                    && props[slot].typ == 0
            } else {
                let (lane, local_slot) = slot_source(slot);
                lane_counts[lane].is_some_and(|n| local_slot >= n)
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
        self.mapping.max_dynamic = self.mapping.max_dynamic.max(num_dynamic);
        self.mapping.max_static = self
            .mapping
            .max_static
            .max(seen_bed.iter().filter(|v| **v).count());
        Ok(output)
    }
}
